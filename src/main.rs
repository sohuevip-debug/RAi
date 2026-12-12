#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

pub mod ai;
pub mod cad;
use cad::modeling::{NativeModelingSession, RectExtrudeParameters};
use cad::feature::TopologyReference;
use cad::AxisReference;
use cadrum::{DVec3, Mesh, Solid};
use eframe::egui::{self, Color32, PaintCallbackInfo, Pos2, Rect, Sense, Vec2};
use egui_wgpu::{Callback, CallbackResources, CallbackTrait};
use std::f64::consts::{FRAC_PI_2, PI};
use std::fs::File;
use std::io::{Cursor, Write};
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use cad_ir::{Document, PropertyValue, UnitSystem};
use cad_ir_consumer::{
    consume as consume_ir_document, ConsumedExactGeometry, ConsumedModelRef, ConsumedScene,
};

const MODEL_FILE_FILTER_EXTENSIONS: &[&str] = &[
    "step", "stp", "rvt", "rvm", "nwd", "nwc", "vue", "glb", "gltf", "sldprt", "sldasm",
];

const INTERCHANGE_EXTENSIONS: &[&str] = &[
    "rvt", "rvm", "nwd", "nwc", "vue", "glb", "gltf", "sldprt", "sldasm",
];

fn is_interchange_extension(extension: &str) -> bool {
    INTERCHANGE_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str())
}

/// Apply an IR placed-instance transform to a local OCCT solid for STEP export.
/// STEP output is millimetre-based here; unsupported affine transforms are rejected
/// instead of silently exporting local-space or distorted geometry.
fn place_ir_solid_for_step(solid: &Solid, exact: &ConsumedExactGeometry) -> Result<Solid, String> {
    let unit_scale = exact.unit_scale_to_mm
        .filter(|value| value.is_finite() && *value > 0.0)
        .ok_or_else(|| format!("Geometry {:?} has unknown/invalid units; STEP export would require guessing.", exact.geometry_id))?;
    let matrix = cadrum::DMat4::from_scale(cadrum::DVec3::splat(unit_scale))
        * cadrum::DMat4::from_cols_array(&exact.world_transform.matrix);
    if !matrix.is_finite() {
        return Err(format!("Geometry {:?} has a non-finite placement matrix.", exact.geometry_id));
    }
    let (scale, rotation, translation) = matrix.to_scale_rotation_translation();
    if !scale.is_finite() || !rotation.is_finite() || !translation.is_finite() || scale.min_element() <= 0.0 {
        return Err(format!("Geometry {:?} has a reflected or invalid affine placement; STEP export was stopped.", exact.geometry_id));
    }
    let tolerance = scale.abs().max_element().max(1.0) * 1.0e-9;
    if (scale.x - scale.y).abs() > tolerance || (scale.x - scale.z).abs() > tolerance {
        return Err(format!("Geometry {:?} uses non-uniform scale; cadrum Solid cannot safely represent it for STEP export.", exact.geometry_id));
    }
    let recomposed = cadrum::DMat4::from_scale_rotation_translation(scale, rotation, translation);
    let original = matrix.to_cols_array();
    let rebuilt = recomposed.to_cols_array();
    // Check the linear block independently of translation: a very distant
    // instance must not make a sheared basis look numerically acceptable.
    let linear_error = [0usize, 1, 2, 4, 5, 6, 8, 9, 10].iter()
        .map(|index| (original[*index] - rebuilt[*index]).abs())
        .fold(0.0_f64, f64::max);
    let linear_magnitude = [0usize, 1, 2, 4, 5, 6, 8, 9, 10].iter()
        .map(|index| original[*index].abs())
        .fold(1.0_f64, f64::max);
    let affine_error = (original[3].abs()).max(original[7].abs())
        .max(original[11].abs()).max((original[15] - 1.0).abs());
    if linear_error > 1.0e-9 * linear_magnitude || affine_error > 1.0e-10 {
        return Err(format!("Geometry {:?} has shear or a non-decomposable affine placement; STEP export was stopped.", exact.geometry_id));
    }
    let mut placed = if (scale.x - 1.0).abs() > 1.0e-12 {
        solid.scale(DVec3::ZERO, scale.x)
    } else { solid.clone() };
    let (axis, angle) = rotation.to_axis_angle();
    if angle.abs() > 1.0e-12 { placed = placed.rotate(DVec3::ZERO, axis, angle); }
    if translation.length_squared() > 1.0e-24 { placed = placed.translate(translation); }
    Ok(placed)
}

fn startup_log(message: &str) {
    use std::io::Write;
    let path = std::env::temp_dir().join("RAi-startup.log");
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "[{}] {}", chrono_free_timestamp(), message);
    }
}

fn chrono_free_timestamp() -> String {
    // Wall-clock timestamps make startup logs easier to correlate with Windows events.
    format!("{:?}", std::time::SystemTime::now())
}

#[cfg(target_os = "windows")]
fn show_startup_error(message: &str) {
    let title: Vec<u16> = "RAi 启动失败".encode_utf16().chain(std::iter::once(0)).collect();
    let body: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(
            hwnd: *mut std::ffi::c_void,
            text: *const u16,
            caption: *const u16,
            kind: u32,
        ) -> i32;
    }
    unsafe {
        MessageBoxW(std::ptr::null_mut(), body.as_ptr(), title.as_ptr(), 0x10);
    }
}

fn main() -> eframe::Result<()> {
    std::panic::set_hook(Box::new(|panic| {
        let location = panic.location()
            .map(|value| format!("{}:{}:{}", value.file(), value.line(), value.column()))
            .unwrap_or_else(|| "unknown".into());
        let thread = std::thread::current();
        let backtrace = std::backtrace::Backtrace::force_capture();
        let details = format!("程序发生 panic：{panic}\n位置：{location}\n线程：{thread:#?}\n\n回溯：\n{backtrace}");
        // Persist the full report next to the executable and in the temp dir;
        // startup_log may itself fail when the working directory is unwritable.
        let log_text = format!("{}\n==== RAi panic report ====\n{}\n", chrono_free_timestamp(), details);
        for path in [
            std::env::current_exe().ok().and_then(|exe| exe.parent().map(|dir| dir.join("rai-panic.log"))),
            Some(std::env::temp_dir().join("rai-panic.log")),
        ].into_iter().flatten() {
            let _ = std::fs::write(&path, &log_text);
        }
        startup_log(&details);
        #[cfg(target_os = "windows")]
        show_startup_error(&format!("程序发生内部错误，详情已写入日志 rai-panic.log\n\n{panic}"));
    }));
    startup_log("RAi process started; initializing eframe/wgpu window.");

    let viewport = egui::ViewportBuilder::default()
        .with_title("RAi — Navifuse AI Assistant")
        .with_inner_size([1500.0, 920.0])
        .with_min_inner_size([1100.0, 700.0])
        .with_visible(true);
    // Use the transparent N mark as the window icon (title-bar / taskbar glyph).
    let viewport = match eframe::icon_data::from_png_bytes(include_bytes!("../assets/navifuse_icon.png")) {
        Ok(icon) => viewport.with_icon(std::sync::Arc::new(icon)),
        Err(_) => viewport,
    };
    let options = eframe::NativeOptions {
        viewport,
        depth_buffer: 32,
        multisampling: 4,
        ..Default::default()
    };

    match eframe::run_native(
        "RAi",
        options,
        Box::new(|cc| {
            startup_log("Native window created; initializing RAi application and GPU resources.");
            Ok(Box::new(RaiApp::new(cc)))
        }),
    ) {
        Ok(()) => {
            startup_log("RAi closed normally.");
            Ok(())
        }
        Err(error) => {
            let details = format!("eframe/wgpu 启动失败：{error}");
            startup_log(&details);
            #[cfg(target_os = "windows")]
            show_startup_error(&details);
            Err(error)
        }
    }
}

struct ModelItem {
    hierarchy: Vec<String>,
    hierarchy_keys: Vec<String>,
    name: String,
    solid: Option<Solid>,
    visible: bool,
    suppressed: bool,
    bounds: [DVec3; 2],
    volume: f64,
    area: f64,
}


#[derive(Default)]
struct ModelTreeNode {
    name: String,
    identity_path: Vec<String>,
    children: Vec<ModelTreeNode>,
    child_lookup: std::collections::HashMap<String, usize>,
    direct_model_indices: Vec<usize>,
    model_indices: Vec<usize>,
}

enum ModelTreeAction {
    SetVisibility(Vec<usize>, bool),
    Select(usize),
    Focus(usize),
}

fn build_model_tree(models: &[ModelItem]) -> ModelTreeNode {
    let mut root = ModelTreeNode { name: "文档".into(), ..Default::default() };
    for (model_index, model) in models.iter().enumerate() {
        let mut node = &mut root;
        for (segment_index, part) in model.hierarchy.iter().enumerate().filter(|(_, part)| !part.is_empty()) {
            let key = model.hierarchy_keys.get(segment_index).map(String::as_str).unwrap_or(part);
            let index = if let Some(&index) = node.child_lookup.get(key) {
                index
            } else {
                let mut identity_path = node.identity_path.clone();
                identity_path.push(key.to_string());
                node.children.push(ModelTreeNode {
                    name: part.clone(),
                    identity_path,
                    ..Default::default()
                });
                let index = node.children.len() - 1;
                node.child_lookup.insert(key.to_string(), index);
                index
            };
            node = &mut node.children[index];
        }
        node.direct_model_indices.push(model_index);
    }
    fn collect_indices(node: &mut ModelTreeNode) {
        node.model_indices.clone_from(&node.direct_model_indices);
        for child in &mut node.children {
            collect_indices(child);
            node.model_indices.extend(child.model_indices.iter().copied());
        }
    }
    collect_indices(&mut root);
    root
}

fn tree_node_matches(node: &ModelTreeNode, models: &[ModelItem], needle: &str) -> bool {
    let needle = needle.to_lowercase();
    node.name.to_lowercase().contains(&needle)
        || node.direct_model_indices.iter().any(|&index| {
            models.get(index).is_some_and(|model| {
                model.name.to_lowercase().contains(&needle)
                    || model.hierarchy.iter().any(|part| part.to_lowercase().contains(&needle))
            })
        })
        || node.children.iter().any(|child| tree_node_matches(child, models, &needle))
}

fn draw_model_tree_node(
    ui: &mut egui::Ui,
    node: &ModelTreeNode,
    models: &[ModelItem],
    selected_model: Option<usize>,
    filter: &str,
    actions: &mut Vec<ModelTreeAction>,
) {
    for child in &node.children {
        if !filter.is_empty() && !tree_node_matches(child, models, filter) {
            continue;
        }
        let controllable_indices: Vec<usize> = child.model_indices.iter().copied()
            .filter(|&index| models.get(index).is_some_and(|model| !model.suppressed))
            .collect();
        let all_visible = !controllable_indices.is_empty()
            && controllable_indices.iter().all(|&index| models.get(index).is_some_and(|model| model.visible));
        let mut visible = all_visible;
        // A scope constrains horizontal sizing without fixing row height. This is
        // important: expanded CollapsingHeaders must still reserve their full
        // vertical content, while long RVM names cannot widen the tree.
        let row_width = ui.available_width().max(1.0);
        ui.scope(|row_ui| {
            row_ui.set_width(row_width);
            row_ui.set_max_width(row_width);
            row_ui.set_min_width(0.0);
            row_ui.spacing_mut().item_spacing = Vec2::new(3.0, 1.0);
            row_ui.spacing_mut().indent = 10.0;
            row_ui.horizontal(|row_ui| {
                row_ui.set_max_width(row_width);
                let visibility = row_ui.add_enabled(
                    !controllable_indices.is_empty(),
                    egui::Checkbox::new(&mut visible, ""),
                ).on_hover_text("显示/隐藏此组及其全部可控制子零件；源文件中已抑制的实例保持隐藏");
                if visibility.changed() {
                    actions.push(ModelTreeAction::SetVisibility(controllable_indices.clone(), visible));
                }
                let available = row_ui.available_width().max(1.0);
                let max_chars = ((available - 28.0) / 8.0).floor().clamp(4.0, 24.0) as usize;
                let display_name: String = child.name.chars().take(max_chars).collect();
                let display_name = if child.name.chars().count() > max_chars {
                    format!("{display_name}…")
                } else {
                    display_name
                };
                let header = egui::CollapsingHeader::new(display_name)
                    .id_salt(child.identity_path.clone())
                    .default_open(child.identity_path.len() <= 1)
                    .show(row_ui, |ui| {
                        ui.set_max_width(row_width);
                        ui.set_min_width(0.0);
                        draw_model_tree_node(ui, child, models, selected_model, filter, actions)
                    });
                header.header_response.on_hover_text(&child.name);
            });
        });
    }
    for &index in &node.direct_model_indices {
        let Some(model) = models.get(index) else { continue };
        let mut visible = model.visible;
        if !filter.is_empty()
            && !model.name.to_lowercase().contains(&filter.to_lowercase())
            && !model.hierarchy.iter().any(|part| part.to_lowercase().contains(&filter.to_lowercase()))
        {
            continue;
        }
        let row_width = ui.available_width().max(1.0);
        ui.scope(|row_ui| {
            row_ui.set_width(row_width);
            row_ui.set_max_width(row_width);
            row_ui.set_min_width(0.0);
            row_ui.horizontal(|row_ui| {
                row_ui.set_max_width(row_width);
                let visibility = row_ui.add_enabled(
                    !model.suppressed,
                    egui::Checkbox::new(&mut visible, ""),
                ).on_hover_text(if model.suppressed { "源文件中已抑制的实例" } else { "显示/隐藏此构件" });
                if visibility.changed() {
                    actions.push(ModelTreeAction::SetVisibility(vec![index], visible));
                }
                let label_width = row_ui.available_width().max(1.0);
                let label = egui::RichText::new(format!("◇ {}", model.name))
                    .size(11.0)
                    .color(if selected_model == Some(index) {
                        Color32::from_rgb(120, 190, 245)
                    } else {
                        row_ui.visuals().text_color()
                    });
                let response = row_ui.add_sized(
                    [label_width, 18.0],
                    egui::Label::new(label).truncate().sense(egui::Sense::click()),
                ).on_hover_text(format!("{}\n单击选择；双击定位到此构件", model.name));
                if response.clicked() {
                    actions.push(ModelTreeAction::Select(index));
                }
                if response.double_clicked() {
                    actions.push(ModelTreeAction::Focus(index));
                }
            });
        });
    }
}

struct ModelMetrics {
    hierarchy: Vec<String>,
    hierarchy_keys: Vec<String>,
    name: String,
    bounds: [DVec3; 2],
    volume: f64,
    area: f64,
}

#[derive(Clone, Copy)]
struct FaceInfo {
    area: f64,
    center: DVec3,
    /// Face IDs are only unique within one OCCT Solid; duplicate IDs across
    /// solids must not be presented as an unambiguous topology hit.
    ambiguous: bool,
}

enum StepLoadMessage {
    Metadata {
        metrics: Vec<ModelMetrics>,
        step_parse: Duration,
    },
    MeshBatch {
        meshes: Vec<Mesh>,
        model_vertices: Vec<(Vec<GpuVertex>, Vec<GpuVertex>)>,
    },
    FaceDetails {
        details: Vec<std::collections::HashMap<u64, FaceInfo>>,
        volume_area: Vec<(f64, f64)>,
    },
    Completed {
        brep: Vec<u8>,
        brep_serialize: Duration,
        mesh_and_staging: Duration,
        elapsed: Duration,
    },
    Imported {
        document: Document,
        scene: ConsumedScene,
        elapsed: Duration,
    },
    Failed(String),
}

#[derive(Clone, Copy)]
struct Camera {
    target: DVec3,
    distance: f64,
    yaw: f64,
    pitch: f64,
    orthographic: bool,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            target: DVec3::ZERO,
            distance: 260.0,
            yaw: 0.78,
            pitch: 0.55,
            orthographic: true,
        }
    }
}

impl Camera {
    fn direction(self) -> DVec3 {
        DVec3::new(
            self.pitch.cos() * self.yaw.cos(),
            self.pitch.cos() * self.yaw.sin(),
            self.pitch.sin(),
        )
        .normalize()
    }

    fn matrices(self, aspect: f64, model_radius: f64) -> (cadrum::DMat4, cadrum::DMat4) {
        let direction = self.direction();
        let eye = self.target + direction * self.distance;
        let up = if direction.dot(DVec3::Z).abs() > 0.985 {
            DVec3::Y
        } else {
            DVec3::Z
        };
        let forward = (self.target - eye).normalize();
        let right = forward.cross(up).normalize();
        let camera_up = right.cross(forward);
        let view = cadrum::DMat4::from_cols_array(&[
            right.x, camera_up.x, -forward.x, 0.0,
            right.y, camera_up.y, -forward.y, 0.0,
            right.z, camera_up.z, -forward.z, 0.0,
            -right.dot(eye), -camera_up.dot(eye), forward.dot(eye), 1.0,
        ]);
        let near = (model_radius * 0.0005).max(0.001);
        let far = (self.distance + model_radius * 20.0).max(near * 100.0);
        let f = 1.0 / (45.0_f64.to_radians() * 0.5).tan();
        let projection = if self.orthographic {
            // CAD-friendly orthographic projection: zoom is controlled by camera distance.
            let half_height = (self.distance * 0.38).max(model_radius * 0.015).max(0.001);
            cadrum::DMat4::from_cols_array(&[
                1.0 / (half_height * aspect.max(0.01)), 0.0, 0.0, 0.0,
                0.0, 1.0 / half_height, 0.0, 0.0,
                0.0, 0.0, 1.0 / (near - far), 0.0,
                0.0, 0.0, near / (near - far), 1.0,
            ])
        } else {
            cadrum::DMat4::from_cols_array(&[
                f / aspect.max(0.01), 0.0, 0.0, 0.0,
                0.0, f, 0.0, 0.0,
                0.0, 0.0, far / (near - far), -1.0,
                0.0, 0.0, (near * far) / (near - far), 0.0,
            ])
        };
        (projection * view, view)
    }
}

const VERTEX_ATTRIBUTES: [wgpu::VertexAttribute; 3] =
    wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4];
const VERTEX_BUFFER_LAYOUT: [Option<wgpu::VertexBufferLayout<'static>>; 1] =
    [Some(wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<GpuVertex>() as u64,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &VERTEX_ATTRIBUTES,
    })];

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuVertex {
    world_position: [f32; 4],
    color: [f32; 4],
    normal: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct CameraUniform {
    view_projection: [[f32; 4]; 4],
    camera_position: [f32; 4],
}

struct ModelRenderBuffer {
    triangle_buffer: wgpu::Buffer,
    line_buffer: wgpu::Buffer,
    triangle_capacity: u64,
    line_capacity: u64,
    triangle_count: u32,
    line_count: u32,
}

impl ModelRenderBuffer {
    fn new(device: &wgpu::Device) -> Self {
        let empty_buffer = || device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("RAi per-solid vertex buffer"),
            size: 4,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            triangle_buffer: empty_buffer(),
            line_buffer: empty_buffer(),
            triangle_capacity: 4,
            line_capacity: 4,
            triangle_count: 0,
            line_count: 0,
        }
    }

    fn update(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, triangles: &[GpuVertex], lines: &[GpuVertex]) {
        RenderBuffers::upload(device, queue, &mut self.triangle_buffer, &mut self.triangle_capacity, triangles, "RAi solid vertices");
        RenderBuffers::upload(device, queue, &mut self.line_buffer, &mut self.line_capacity, lines, "RAi solid edge vertices");
        self.triangle_count = triangles.len() as u32;
        self.line_count = lines.len() as u32;
    }
}

struct RenderBuffers {
    triangle_pipeline: wgpu::RenderPipeline,
    line_pipeline: wgpu::RenderPipeline,
    camera_bind_group: wgpu::BindGroup,
    camera_buffer: wgpu::Buffer,
    batch_buffers: Vec<Option<ModelRenderBuffer>>,
    upload_cursor: usize,
    grid_buffer: wgpu::Buffer,
    grid_capacity: u64,
    grid_count: u32,
}

impl RenderBuffers {
    fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("RAi CAD viewport shader"),
            source: wgpu::ShaderSource::Wgsl(
                r#"
struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) world_position: vec3<f32>,
};

struct Camera {
    view_projection: mat4x4<f32>,
    camera_position: vec4<f32>,
};
@group(0) @binding(0) var<uniform> camera: Camera;

@vertex
fn vs_main(
    @location(0) world_position: vec4<f32>,
    @location(1) color: vec4<f32>,
    @location(2) normal: vec4<f32>
) -> VertexOut {
    var out: VertexOut;
    out.position = camera.view_projection * world_position;
    out.color = color;
    out.normal = normal.xyz;
    out.world_position = world_position.xyz;
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    // Lines and grid vertices carry a zero normal and keep their authored color.
    let normal_length = length(in.normal);
    if normal_length < 0.001 {
        return in.color;
    }

    let n = normalize(in.normal);
    let light_dir = normalize(vec3<f32>(-0.45, -0.55, 0.72));
    let fill_dir = normalize(vec3<f32>(0.60, 0.35, 0.55));
    let view_dir = normalize(camera.camera_position.xyz - in.world_position);
    let diffuse = max(dot(n, light_dir), 0.0);
    let fill = max(dot(n, fill_dir), 0.0);

    // Blinn-Phong highlight adds a controlled CAD-style polished-metal sheen.
    let half_vector = normalize(light_dir + view_dir);
    let specular = pow(max(dot(n, half_vector), 0.0), 48.0) * 0.32;
    let rim = pow(1.0 - max(dot(n, view_dir), 0.0), 3.0) * 0.06;
    // Lift the ambient floor for CAD assets whose source materials are dark
    // or whose normals are sparse; diffuse/fill still preserve shape definition.
    let illumination = 0.58 + 0.38 * diffuse + 0.20 * fill;
    // Preserve visibility for source-black CAD materials against the dark viewport.
    let base = mix(vec3<f32>(0.08), in.color.rgb, vec3<f32>(0.92)) * illumination;
    let highlight = vec3<f32>(1.0, 0.96, 0.88) * (specular + rim);
    let lit = min(base + highlight, vec3<f32>(1.0));
    return vec4<f32>(lit, in.color.a);
}
"#.into(),
            ),
        });

        let camera_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("RAi camera uniform layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let camera_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("RAi camera uniform buffer"),
            size: std::mem::size_of::<CameraUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let camera_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("RAi camera uniform bind group"),
            layout: &camera_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: camera_buffer.as_entire_binding(),
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("RAi viewport pipeline layout"),
            bind_group_layouts: &[Some(&camera_layout)],
            immediate_size: 0,
        });

        let make_vertex_state = || wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            compilation_options: Default::default(),
            buffers: &VERTEX_BUFFER_LAYOUT,
        };
        let depth = Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(wgpu::CompareFunction::LessEqual),
            stencil: Default::default(),
            bias: Default::default(),
        });
        let triangle_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("RAi shaded solid pipeline"),
            layout: Some(&layout),
            vertex: make_vertex_state(),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: depth,
            multisample: wgpu::MultisampleState { count: 4, ..Default::default() },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let line_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("RAi topology edge pipeline"),
            layout: Some(&layout),
            vertex: make_vertex_state(),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::LineList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: Default::default(),
                // wgpu forbids depth bias for LineList topology.
                // Keep depth testing enabled; use zero bias for topology edges.
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState { count: 4, ..Default::default() },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target_format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let grid_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("RAi grid and axis vertices"),
            size: 4,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            triangle_pipeline,
            line_pipeline,
            camera_bind_group,
            camera_buffer,
            batch_buffers: Vec::new(),
            upload_cursor: 0,
            grid_buffer,
            grid_capacity: 4,
            grid_count: 0,
        }
    }

    fn upload(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        buffer: &mut wgpu::Buffer,
        capacity: &mut u64,
        vertices: &[GpuVertex],
        label: &'static str,
    ) {
        if vertices.is_empty() {
            return;
        }
        let bytes = bytemuck::cast_slice(vertices);
        let required = bytes.len() as u64;
        if required > *capacity {
            *capacity = required.next_power_of_two();
            *buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: *capacity,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        queue.write_buffer(buffer, 0, bytes);
    }

    fn update(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        models: &[(Vec<GpuVertex>, Vec<GpuVertex>)],
        dirty_models: &mut [bool],
        grid: Option<&[GpuVertex]>,
    ) -> bool {
        const UPLOAD_BUDGET_BYTES: usize = 16 * 1024 * 1024;
        const MAX_BATCHES_PER_FRAME: usize = 128;
        const MODELS_PER_DRAW_BATCH: usize = 32;
        let model_count = models.len();
        let batch_count = (model_count + MODELS_PER_DRAW_BATCH - 1) / MODELS_PER_DRAW_BATCH;
        self.batch_buffers.truncate(batch_count);
        self.batch_buffers.resize_with(batch_count, || None);

        // Merge adjacent solids into a shared GPU buffer. Visibility and selection
        // remain per-solid in the CPU cache; only the affected 32-solid batch is
        // rebuilt. This cuts draw calls from O(solids) to O(solids / 32).
        if batch_count == 0 {
            self.upload_cursor = 0;
        } else {
            let start = self.upload_cursor % batch_count;
            let mut uploaded_bytes = 0usize;
            let mut uploaded_batches = 0usize;
            for offset in 0..batch_count {
                let batch_index = (start + offset) % batch_count;
                let first = batch_index * MODELS_PER_DRAW_BATCH;
                let end = (first + MODELS_PER_DRAW_BATCH).min(model_count);
                if !dirty_models[first..end].iter().any(|dirty| *dirty) {
                    continue;
                }

                let triangle_count: usize = models[first..end].iter().map(|m| m.0.len()).sum();
                let line_count: usize = models[first..end].iter().map(|m| m.1.len()).sum();
                let bytes = (triangle_count + line_count)
                    .saturating_mul(std::mem::size_of::<GpuVertex>());
                if uploaded_batches > 0
                    && (uploaded_batches >= MAX_BATCHES_PER_FRAME
                        || uploaded_bytes.saturating_add(bytes) > UPLOAD_BUDGET_BYTES)
                {
                    self.upload_cursor = batch_index;
                    break;
                }

                let mut triangles = Vec::with_capacity(triangle_count);
                let mut lines = Vec::with_capacity(line_count);
                for (model_triangles, model_lines) in &models[first..end] {
                    triangles.extend_from_slice(model_triangles);
                    lines.extend_from_slice(model_lines);
                }
                let buffer = self.batch_buffers[batch_index]
                    .get_or_insert_with(|| ModelRenderBuffer::new(device));
                buffer.update(device, queue, &triangles, &lines);
                dirty_models[first..end].fill(false);
                uploaded_bytes = uploaded_bytes.saturating_add(bytes);
                uploaded_batches += 1;
                self.upload_cursor = (batch_index + 1) % batch_count;
            }
        }
        if let Some(grid) = grid {
            if grid.is_empty() {
                // An empty upload means the user disabled the grid. Clear the draw
                // count explicitly; retaining the previous count leaves stale lines.
                self.grid_count = 0;
            } else {
                Self::upload(device, queue, &mut self.grid_buffer, &mut self.grid_capacity, grid, "RAi grid vertices");
                self.grid_count = grid.len() as u32;
            }
        }
        dirty_models.iter().any(|dirty| *dirty)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DisplayMode {
    Shaded,
    ShadedWithEdges,
    Wireframe,
}

struct ViewportCallback {
    buffers: Arc<Mutex<RenderBuffers>>,
    display_mode: DisplayMode,
}

impl CallbackTrait for ViewportCallback {
    fn paint(
        &self,
        _info: PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        _resources: &CallbackResources,
    ) {
        let Ok(buffers) = self.buffers.lock() else { return };
        render_pass.set_bind_group(0, &buffers.camera_bind_group, &[]);
        if self.display_mode != DisplayMode::Wireframe {
            render_pass.set_pipeline(&buffers.triangle_pipeline);
            for batch in buffers.batch_buffers.iter().flatten() {
                if batch.triangle_count > 0 {
                    render_pass.set_vertex_buffer(0, batch.triangle_buffer.slice(..));
                    render_pass.draw(0..batch.triangle_count, 0..1);
                }
            }
        }
        if self.display_mode != DisplayMode::Shaded {
            render_pass.set_pipeline(&buffers.line_pipeline);
            for batch in buffers.batch_buffers.iter().flatten() {
                if batch.line_count > 0 {
                    render_pass.set_vertex_buffer(0, batch.line_buffer.slice(..));
                    render_pass.draw(0..batch.line_count, 0..1);
                }
            }
        }
        if buffers.grid_count > 0 {
            render_pass.set_vertex_buffer(0, buffers.grid_buffer.slice(..));
            render_pass.draw(0..buffers.grid_count, 0..1);
        }
    }
}

struct RaiApp {
    models: Vec<ModelItem>,
    model_tree_cache: Option<ModelTreeNode>,
    tree_filter: String,
    meshes: Vec<Mesh>,
    total_triangles: usize,
    visible_triangles: usize,
    visible_model_count: usize,
    model_vertex_cache: Vec<(Vec<GpuVertex>, Vec<GpuVertex>)>,
    face_details_by_model: Vec<std::collections::HashMap<u64, FaceInfo>>,
    source_brep: Option<Arc<Vec<u8>>>,
    /// Retain the validated source-neutral document for properties, topology and future OCCT consumers.
    ir_document: Option<Arc<Document>>,
    ir_model_refs: Vec<ConsumedModelRef>,
    /// All exact OCCT solids bound to each placed viewport model, in geometry-local coordinates.
    /// ModelItem::solid remains the primary-solid compatibility handle; this collection prevents
    /// additional solids in a multi-solid GeometryId from being discarded by the frontend.
    ir_model_solids: Vec<Vec<Solid>>,
    /// Canonical geometry-local solids; export resolves by GeometryId so a viewport
    /// model containing several geometries never exports the combined set repeatedly.
    ir_solids_by_geometry: std::collections::HashMap<cad_ir::GeometryId, Vec<Solid>>,
    /// Placed B-Rep/Hybrid references emitted by the single IR consumer.
    /// Exact topology itself remains in ir_document and is resolved by GeometryId.
    ir_exact_geometries: Vec<ConsumedExactGeometry>,
    dirty_models: Vec<bool>,
    gpu_dirty_models: Vec<bool>,
    grid_dirty: bool,
    selected_model: Option<usize>,
    selected_face: Option<u64>,
    selected_edge: Option<usize>,
    /// Captured persistent reference for the currently selected native B-Rep edge.
    /// The explorer index is transient and is never persisted into the .rai document.
    native_selected_edge_indices: Vec<usize>,
    native_selected_edge_references: Vec<TopologyReference>,
    native_selected_face_indices: Vec<usize>,
    native_selected_face_references: Vec<TopologyReference>,
    edge_selection_mode: bool,
    face_selection_mode: bool,
    native_shell_thickness: f64,
    native_shell_edit_feature_id: Option<String>,
    native_shell_edit_thickness: f64,
    current_file: Option<PathBuf>,
    log: Vec<String>,
    status: String,
    camera: Camera,
    show_grid: bool,
    display_mode: DisplayMode,
    render_dirty: bool,
    geometry_dirty: bool,
    last_aspect: f32,
    gpu_device: wgpu::Device,
    gpu_queue: wgpu::Queue,
    gpu_buffers: Arc<Mutex<RenderBuffers>>,
    pending_load: Option<mpsc::Receiver<StepLoadMessage>>,
    loading_path: Option<PathBuf>,
    loading_started: Option<Instant>,
    show_console: bool,
    /// 帮助弹窗（帮助页 → 帮助）.
    show_help_dialog: bool,
    /// 关于弹窗（帮助页 → 关于）.
    show_about_dialog: bool,
    saved_view_name: String,
    saved_views: Vec<(String, Camera)>,
    ribbon_tab: usize,
    theme: usize,
    walk_mode: bool,
    walk_speed: f32,
    show_ai_workspace: bool,
    ai_prompt: String,
    ai_plan: Option<ai::FeaturePlan>,
    ai_plan_error: Option<String>,
    ai_preview: Option<cad::command::CadPlanPreview>,
    design_session: Option<ai::DesignSession>,
    design_session_store: ai::DesignSessionStore,
    design_session_error: Option<String>,
    agent_provider_rx: Option<mpsc::Receiver<Result<ai::ProviderTurn, String>>>,
    agent_provider_busy: bool,
    agent_messages: Vec<serde_json::Value>,
    agent_response: String,
    agent_status: Option<String>,
    agent_error: Option<String>,
    agent_proposal: Option<ai::NativeFeatureEditBatch>,
    agent_sketch_proposal: Option<ai::NativeSketchConstraintProposal>,
    agent_sketch_geometry_proposal: Option<ai::NativeSketchGeometryProposal>,
    agent_sketch_creation_proposal: Option<ai::NativeSketchCreationProposal>,
    agent_sketch_solid_proposal: Option<ai::NativeSketchSolidProposal>,
    agent_topology_modifier_proposal: Option<ai::NativeTopologyModifierProposal>,
    agent_plan_active: bool,
    agent_rounds: usize,
    show_native_modeler: bool,
    native_modeling: NativeModelingSession,
    native_parameters: RectExtrudeParameters,
    native_boolean_tool_body_id: Option<String>,
    native_boolean_operation: usize,
    native_profile_text: String,
    native_pocket_profile_text: String,
    native_pocket_depth: f64,
    native_pocket_through_all: bool,
    native_pocket_up_to_face: bool,
    native_pocket_edit_feature_id: Option<String>,
    native_pattern_edit_feature_id: Option<String>,
    native_pattern_profile_text: String,
    native_pattern_depth: f64,
    native_pattern_count: u32,
    native_pattern_spacing: f64,
    native_pattern_direction_x: f64,
    native_pattern_direction_y: f64,
    native_pattern_center_x: f64,
    native_pattern_center_y: f64,
    native_revolve_profile_text: String,
    native_sweep_profile_text: String,
    native_sweep_path_text: String,
    native_loft_section_a_text: String,
    native_loft_section_b_text: String,
    native_loft_offset_z: f64,
    native_revolve_axis_x: f64,
    native_revolve_axis_y: f64,
    native_revolve_direction_x: f64,
    native_revolve_direction_y: f64,
    native_revolve_angle: f64,
    native_fillet_radius: f64,
    native_chamfer_distance: f64,
    native_modifier_edit_value: f64,
    native_modifier_edit_feature_id: Option<String>,
    native_selected_feature_id: Option<String>,
    native_selected_datum_plane_id: Option<String>,
    native_datum_offset_text: String,
    native_datum_rotation_text: String,
    native_datum_name_text: String,
    native_datum_origin_text: [String; 3],
    native_feature_rename_id: Option<String>,
    native_feature_rename_text: String,
    native_parameter_name_text: String,
    native_parameter_expression_text: String,
    native_parameter_edit_text: std::collections::BTreeMap<String, String>,
    native_feature_parameter_edit_text: std::collections::BTreeMap<String, String>,
    native_cascade_delete_preview: Option<String>,
}

impl RaiApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        startup_log("RaiApp::new entered.");
        apply_cad_theme(&cc.egui_ctx, 0);
        // PNG 解码加载器：帮助/关于弹窗内嵌图片所需。
        egui_extras::install_image_loaders(&cc.egui_ctx);
        let render_state = cc.wgpu_render_state.as_ref().unwrap_or_else(|| {
            panic!("RAi 未获得 eframe wgpu 渲染设备；请检查显卡驱动和图形后端。")
        });
        startup_log("eframe wgpu render state acquired; creating CAD render pipelines.");
        let gpu_buffers = Arc::new(Mutex::new(RenderBuffers::new(
            &render_state.device,
            render_state.target_format,
        )));

        let mut app = Self {
            models: Vec::new(),
            model_tree_cache: None,
            tree_filter: String::new(),
            meshes: Vec::new(),
            total_triangles: 0,
            visible_triangles: 0,
            visible_model_count: 0,
            model_vertex_cache: Vec::new(),
            face_details_by_model: Vec::new(),
            source_brep: None,
            ir_document: None,
            ir_model_refs: Vec::new(),
            ir_model_solids: Vec::new(),
            ir_solids_by_geometry: std::collections::HashMap::new(),
            ir_exact_geometries: Vec::new(),
            dirty_models: Vec::new(),
            gpu_dirty_models: Vec::new(),
            grid_dirty: true,
            selected_model: None,
            selected_face: None,
            selected_edge: None,
            native_selected_edge_indices: Vec::new(),
            native_selected_edge_references: Vec::new(),
            native_selected_face_indices: Vec::new(),
            native_selected_face_references: Vec::new(),
            edge_selection_mode: false,
            face_selection_mode: false,
            native_shell_thickness: 2.0,
            native_shell_edit_feature_id: None,
            native_shell_edit_thickness: 2.0,
            current_file: None,
            log: vec!["RAi Rust CAD application started.".into()],
            status: "就绪".into(),
            camera: Camera::default(),
            show_grid: true,
            display_mode: DisplayMode::ShadedWithEdges,
            render_dirty: true,
            geometry_dirty: true,
            last_aspect: 0.0,
            gpu_device: render_state.device.clone(),
            gpu_queue: render_state.queue.clone(),
            gpu_buffers,
            pending_load: None,
            loading_path: None,
            loading_started: None,
            show_console: false,
            show_help_dialog: false,
            show_about_dialog: false,
            saved_view_name: String::new(),
            saved_views: Vec::new(),
            ribbon_tab: 0,
            theme: 0,
            walk_mode: false,
            walk_speed: 1800.0,
            show_ai_workspace: false,
            ai_prompt: String::new(),
            ai_plan: None,
            ai_plan_error: None,
            ai_preview: None,
            design_session: None,
            design_session_store: ai::DesignSessionStore::new(
                std::env::var_os("APPDATA")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| std::env::var_os("HOME").map(PathBuf::from)
                        .unwrap_or_else(std::env::temp_dir))
                    .join("RAi").join("design-sessions"),
            ),
            design_session_error: None,
            agent_provider_rx: None,
            agent_provider_busy: false,
            agent_messages: Vec::new(),
            agent_response: String::new(),
            agent_status: None,
            agent_error: None,
            agent_proposal: None,
            agent_sketch_proposal: None,
            agent_sketch_geometry_proposal: None,
            agent_sketch_creation_proposal: None,
            agent_sketch_solid_proposal: None,
            agent_topology_modifier_proposal: None,
            agent_plan_active: false,
            agent_rounds: 0,
            show_native_modeler: false,
            native_modeling: NativeModelingSession::new(),
            native_parameters: RectExtrudeParameters::default(),
            native_boolean_tool_body_id: None,
            native_boolean_operation: 1,
            native_profile_text: "0,0\n80,0\n80,55\n0,55".into(),
            native_pocket_profile_text: "L,-10,-10,10,-10\nL,10,-10,10,10\nL,10,10,-10,10\nL,-10,10,-10,-10".into(),
            native_pocket_depth: 10.0,
            native_pocket_through_all: false,
            native_pocket_up_to_face: false,
            native_pocket_edit_feature_id: None,
            native_pattern_edit_feature_id: None,
            native_pattern_profile_text: String::new(),
            native_pattern_depth: 10.0,
            native_pattern_count: 4,
            native_pattern_spacing: 20.0,
            native_pattern_direction_x: 1.0,
            native_pattern_direction_y: 0.0,
            native_pattern_center_x: 0.0,
            native_pattern_center_y: 0.0,
            native_revolve_profile_text: "L,10,0,30,0\nL,30,0,30,20\nL,30,20,10,20\nL,10,20,10,0".into(),
            native_sweep_profile_text: "L,-5,-5,5,-5\nL,5,-5,5,5\nL,5,5,-5,5\nL,-5,5,-5,-5".into(),
            native_sweep_path_text: "L,0,0,0,40\nL,0,40,30,40".into(),
            native_loft_section_a_text: "L,-20,-15,20,-15\nL,20,-15,20,15\nL,20,15,-20,15\nL,-20,15,-20,-15".into(),
            native_loft_section_b_text: "L,-10,-8,10,-8\nL,10,-8,10,8\nL,10,8,-10,8\nL,-10,8,-10,-8".into(),
            native_loft_offset_z: 40.0,
            native_revolve_axis_x: 0.0,
            native_revolve_axis_y: 0.0,
            native_revolve_direction_x: 0.0,
            native_revolve_direction_y: 1.0,
            native_revolve_angle: 360.0,
            native_fillet_radius: 2.0,
            native_chamfer_distance: 1.0,
            native_modifier_edit_value: 1.0,
            native_modifier_edit_feature_id: None,
            native_selected_feature_id: None,
            native_selected_datum_plane_id: None,
            native_datum_offset_text: String::new(),
            native_datum_rotation_text: String::new(),
            native_datum_name_text: String::new(),
            native_datum_origin_text: std::array::from_fn(|_| String::new()),
            native_feature_rename_id: None,
            native_feature_rename_text: String::new(),
            native_parameter_name_text: String::new(),
            native_parameter_expression_text: String::new(),
            native_parameter_edit_text: std::collections::BTreeMap::new(),
            native_feature_parameter_edit_text: std::collections::BTreeMap::new(),
            native_cascade_delete_preview: None,
        };
        startup_log("GPU pipelines initialized; empty CAD workspace is ready.");
        app.status = "就绪：请打开模型文件".into();
        app
    }

    fn mark_model_dirty(&mut self, index: usize) {
        if index < self.dirty_models.len() {
            self.dirty_models[index] = true;
        }
        if index < self.gpu_dirty_models.len() {
            self.gpu_dirty_models[index] = true;
        }
    }

    fn mark_all_models_dirty(&mut self) {
        self.dirty_models.resize(self.meshes.len(), true);
        self.dirty_models.fill(true);
        self.gpu_dirty_models.resize(self.meshes.len(), true);
        self.gpu_dirty_models.fill(true);
    }

    fn log(&mut self, message: impl Into<String>) {
        self.log.push(message.into());
        if self.log.len() > 500 {
            self.log.remove(0);
        }
    }


    fn require_known_ir_units(&mut self, operation: &str) -> bool {
        if self.ir_document.as_ref().is_some_and(|document| document.units == UnitSystem::Unknown) {
            self.status = format!(
                "{operation}已暂停：当前 cad-IR Document 的单位为 Unknown。请先由格式 Adapter 提供真实单位；RAi 不会自动假设毫米。"
            );
            self.log(self.status.clone());
            false
        } else {
            true
        }
    }

    fn add_demo_model(&mut self) {
        startup_log("Creating demo OCCT solid.");
        let solid = Solid::cube(
            DVec3::new(-40.0, -27.5, -17.5),
            DVec3::new(40.0, 27.5, 17.5),
        )
        .color("#8aa9c9");
        let metrics = ModelMetrics {
            hierarchy: vec!["示例文档".into()],
            hierarchy_keys: vec!["demo-document".into()],
            name: "示例零件（长方体）".into(),
            bounds: solid.bounding_box(),
            volume: solid.volume(),
            area: solid.area(),
        };
        self.face_details_by_model = vec![solid.iter_face().map(|face| (face.id(), FaceInfo {
            area: face.area(),
            center: face.center(),
            ambiguous: false,
        })).collect()];
        self.models.push(ModelItem {
            hierarchy: vec!["示例文档".into()],
            hierarchy_keys: vec!["demo-document".into()],
            name: "示例零件（长方体）".into(),
            solid: Some(solid),
            visible: true,
            suppressed: false,
            bounds: metrics.bounds,
            volume: metrics.volume,
            area: metrics.area,
        });
        self.model_tree_cache = None;
        self.selected_model = Some(0);
        startup_log("Demo OCCT solid created; tessellating initial viewport mesh.");
        self.rebuild_mesh();
        self.fit_all();
        self.log("已创建示例实体。打开 STEP 文件可载入实际模型。");
    }

    fn apply_native_solid(&mut self, solid: Solid) {
        self.native_modifier_edit_feature_id = None;
        let bounds = solid.bounding_box();
        let volume = solid.volume();
        let area = solid.area();
        self.models.clear();
        self.models.push(ModelItem {
            hierarchy: vec!["RAi 原生零件".into()],
            hierarchy_keys: vec!["rai-native-document".into()],
            name: "RAi 原生参数化实体".into(),
            solid: Some(solid.clone()),
            visible: true,
            suppressed: false,
            bounds,
            volume,
            area,
        });
        self.face_details_by_model = vec![solid.iter_face().map(|face| (face.id(), FaceInfo {
            area: face.area(), center: face.center(), ambiguous: false,
        })).collect()];
        self.source_brep = None;
        self.ir_document = None;
        self.ir_model_refs.clear();
        self.ir_model_solids.clear();
        self.ir_solids_by_geometry.clear();
        self.ir_exact_geometries.clear();
        self.model_tree_cache = None;
        self.selected_model = Some(0);
        self.selected_face = None;
        self.selected_edge = None;
        self.native_selected_edge_indices.clear();
        self.native_selected_edge_references.clear();
        self.native_selected_face_indices.clear();
        self.native_selected_face_references.clear();
        self.native_selected_feature_id = None;
        self.native_cascade_delete_preview = None;
        self.native_modifier_edit_feature_id = None;
        self.current_file = None;
        self.rebuild_mesh();
        self.fit_all();
    }

    fn apply_native_body_solids(&mut self, solids: std::collections::BTreeMap<cad::feature::BodyId, Solid>) {
        self.native_modifier_edit_feature_id = None;
        self.models.clear();
        self.face_details_by_model.clear();
        for (body_id, solid) in solids {
            let Some(body) = self.native_modeling.document.bodies.get(&body_id) else { continue; };
            self.models.push(ModelItem {
                hierarchy: vec!["RAi 原生零件".into(), body.name.clone()],
                hierarchy_keys: vec!["rai-native-document".into(), body_id.0.clone()],
                name: body.name.clone(),
                bounds: solid.bounding_box(),
                volume: solid.volume(),
                area: solid.area(),
                solid: Some(solid.clone()),
                visible: true,
                suppressed: false,
            });
            self.face_details_by_model.push(solid.iter_face().map(|face| (face.id(), FaceInfo {
                area: face.area(), center: face.center(), ambiguous: false,
            })).collect());
        }
        self.source_brep = None;
        self.ir_document = None;
        self.ir_model_refs.clear();
        self.ir_model_solids.clear();
        self.ir_solids_by_geometry.clear();
        self.ir_exact_geometries.clear();
        self.model_tree_cache = None;
        self.selected_model = (!self.models.is_empty()).then_some(0);
        self.selected_face = None;
        self.selected_edge = None;
        self.native_selected_edge_indices.clear();
        self.native_selected_edge_references.clear();
        self.native_selected_face_indices.clear();
        self.native_selected_face_references.clear();
        self.native_selected_feature_id = None;
        self.native_cascade_delete_preview = None;
        self.native_modifier_edit_feature_id = None;
        self.current_file = None;
        self.rebuild_mesh();
        self.fit_all();
    }

    fn commit_native_body_boolean(&mut self) {
        let Some(target_id) = self.native_modeling.active_body_id().cloned() else {
            self.status = "请先在 Body 树中激活 Boolean 目标 Body。".into();
            return;
        };
        let Some(tool_text) = self.native_boolean_tool_body_id.clone() else {
            self.status = "请先选择 Boolean 工具 Body。".into();
            return;
        };
        let tool_id = cad::feature::BodyId::new(tool_text);
        let operation = match self.native_boolean_operation {
            0 => cad::feature::BooleanOperation::Union,
            1 => cad::feature::BooleanOperation::Cut,
            _ => cad::feature::BooleanOperation::Common,
        };
        match self.native_modeling.boolean_bodies(&target_id, &tool_id, operation) {
            Ok(_solid) => match self.native_modeling.current_body_solids() {
                Ok(solids) => {
                    self.apply_native_body_solids(solids);
                    self.current_file = None;
                    self.status = format!("OCCT 多 Body Boolean 已提交：目标 {}，工具 {}，操作 {:?}。工具 Body 保留独立历史。", target_id.0, tool_id.0, operation);
                    self.log(self.status.clone());
                }
                Err(error) => self.status = format!("Boolean 已提交但视口重算失败：{error}"),
            },
            Err(error) => {
                self.status = format!("多 Body Boolean 失败，文档已回滚：{error}");
                self.log(self.status.clone());
            }
        }
    }

    fn commit_native_empty_body(&mut self) {
        let ordinal = self.native_modeling.document.bodies.len().saturating_add(1);
        let id = format!("body-empty-{ordinal}");
        let name = format!("空白 Body {ordinal}");
        match self.native_modeling.create_body(id, name) {
            Ok(body_id) => {
                match self.native_modeling.current_body_solids() {
                    Ok(solids) => {
                        self.apply_native_body_solids(solids);
                        self.status = format!("已创建并激活空白 Body {}；可直接创建 Revolve、Sweep 或 Loft。", body_id.0);
                    }
                    Err(error) => self.status = format!("空白 Body 已创建，但视图同步失败：{error}"),
                }
                self.log(self.status.clone());
            }
            Err(error) => { self.status = format!("创建空白 Body 失败：{error}"); self.log(self.status.clone()); }
        }
    }

    fn commit_native_new_body(&mut self) {
        let ordinal = self.native_modeling.document.bodies.len().saturating_add(1);
        let id = format!("body-part-{ordinal}");
        let name = format!("实体 Body {ordinal}");
        match self.native_modeling.create_body_rectangle_extrusion(id, name, self.native_parameters) {
            Ok(_) => match self.native_modeling.current_body_solids() {
                Ok(solids) => {
                    self.apply_native_body_solids(solids);
                    self.status = format!("已创建独立 Body；当前文档包含 {} 个 OCCT 实体。", self.models.len());
                    self.log(self.status.clone());
                }
                Err(error) => self.status = format!("Body 创建后重算失败：{error}"),
            },
            Err(error) => self.status = format!("新建 Body 失败：{error}"),
        }
    }

    fn commit_native_extrusion(&mut self) {
        let creating_first_feature = self.native_modeling.document.features.is_empty();
        let result = if creating_first_feature {
            self.native_modeling.create_rectangle_extrusion(self.native_parameters)
        } else {
            self.native_modeling.edit_dimensions(self.native_parameters)
        };
        match result {
            Ok(solid) => {
                self.apply_native_body_solids(self.native_modeling.current_body_solids().unwrap_or_default());
                if creating_first_feature {
                    self.current_file = None;
                }
                self.status = format!(
                    "原生建模已提交：矩形 {:.3} × {:.3} mm，拉伸 {:.3} mm；OCCT 体积 {:.3} mm³",
                    self.native_parameters.width, self.native_parameters.height,
                    self.native_parameters.depth,
                    self.models.first().map_or(0.0, |model| model.volume)
                );
                self.log(self.status.clone());
            }
            Err(error) => {
                self.status = format!("建模失败，文档未提交：{error}");
                self.log(self.status.clone());
            }
        }
    }

    fn commit_native_fillet(&mut self) {
        if self.native_selected_edge_references.is_empty() {
            self.status = "请先在原生实体上选择一条或多条边。".into();
            return;
        }
        let count = self.native_selected_edge_references.len();
        match self.native_modeling.active_body_id().cloned()
            .ok_or_else(|| "请先激活目标 Body。".to_string())
            .and_then(|body_id| self.native_modeling.create_fillet_on_body(&body_id, &self.native_selected_edge_references, self.native_fillet_radius)) {
            Ok(_solid) => {
                match self.native_modeling.current_body_solids() {
                    Ok(solids) => self.apply_native_body_solids(solids),
                    Err(error) => { self.status = format!("Fillet 已提交但视口重算失败：{error}"); return; }
                }
                self.current_file = None;
                self.status = format!("Fillet 已提交：{count} 条边，半径 {:.3} mm；实体体积 {:.3} mm³",
                    self.native_fillet_radius, self.models.first().map_or(0.0, |model| model.volume));
                self.log(self.status.clone());
            }
            Err(error) => {
                self.status = format!("Fillet 失败，原生文档已回滚：{error}");
                self.log(self.status.clone());
            }
        }
    }

    fn commit_native_shell(&mut self) {
        if self.native_selected_face_references.is_empty() { self.status = "请先选择一个或多个开口面。".into(); return; }
        let count = self.native_selected_face_references.len();
        match self.native_modeling.active_body_id().cloned()
            .ok_or_else(|| "请先激活目标 Body。".to_string())
            .and_then(|body_id| self.native_modeling.create_shell_on_body(&body_id, &self.native_selected_face_references, self.native_shell_thickness)) {
            Ok(_solid) => { self.apply_native_body_solids(self.native_modeling.current_body_solids().unwrap_or_default()); self.current_file = None; self.status = format!("OCCT 抽壳已提交：{count} 个开口面，壁厚 {:+.3} mm", self.native_shell_thickness); self.log(self.status.clone()); }
            Err(error) => { self.status = format!("抽壳失败，建模事务已回滚：{error}"); self.log(self.status.clone()); }
        }
    }

    fn commit_native_chamfer(&mut self) {
        if self.native_selected_edge_references.is_empty() {
            self.status = "请先在原生实体上选择一条或多条边。".into();
            return;
        }
        let count = self.native_selected_edge_references.len();
        match self.native_modeling.active_body_id().cloned()
            .ok_or_else(|| "请先激活目标 Body。".to_string())
            .and_then(|body_id| self.native_modeling.create_chamfer_on_body(&body_id, &self.native_selected_edge_references, self.native_chamfer_distance)) {
            Ok(_solid) => {
                match self.native_modeling.current_body_solids() {
                    Ok(solids) => self.apply_native_body_solids(solids),
                    Err(error) => { self.status = format!("Chamfer 已提交但视口重算失败：{error}"); return; }
                }
                self.current_file = None;
                self.status = format!("Chamfer 已提交：{count} 条边，距离 {:.3} mm；实体体积 {:.3} mm³",
                    self.native_chamfer_distance, self.models.first().map_or(0.0, |model| model.volume));
                self.log(self.status.clone());
            }
            Err(error) => {
                self.status = format!("Chamfer 失败，原生文档已回滚：{error}");
                self.log(self.status.clone());
            }
        }
    }

    fn edit_selected_native_modifier(&mut self) {
        let Some(feature_id) = self.native_modifier_edit_feature_id.clone() else {
            self.status = "请先从特征检查器载入一个 Fillet/Chamfer".into();
            self.log(self.status.clone());
            return;
        };
        match self.native_modeling.edit_modifier_parameter_all_bodies(
            &cad::FeatureId::new(feature_id.clone()),
            self.native_modifier_edit_value,
        ) {
            Ok(solids) => {
                self.apply_native_body_solids(solids);
                self.native_selected_edge_indices.clear();
                self.native_selected_edge_references.clear();
                self.native_selected_feature_id = Some(feature_id.clone());
                self.native_modifier_edit_feature_id = Some(feature_id.clone());
                self.current_file = None;
                self.status = format!("修饰特征 {feature_id} 参数已更新为 {:.3} mm；所有下游特征已重算并验证持久边引用。",
                    self.native_modifier_edit_value);
                self.log(self.status.clone());
            }
            Err(error) => {
                self.status = format!("修饰特征更新失败，原文档已回滚：{error}");
                self.log(self.status.clone());
            }
        }
    }

    fn delete_terminal_native_modifier(&mut self) {
        let Some(body_id) = self.native_modeling.active_body_id().cloned() else {
            self.status = "请先激活要删除修饰特征的 Body。".into();
            return;
        };
        let Some(feature_id) = self.native_modeling.document.bodies.get(&body_id).and_then(|body| body.tip.clone()) else {
            self.status = "当前 Body 没有末端特征。".into();
            return;
        };
        match self.native_modeling.delete_feature_cascade_all_bodies(&feature_id) {
            Ok(solids) => {
                self.apply_native_body_solids(solids);
                self.native_selected_edge_indices.clear();
                self.native_selected_edge_references.clear();
                self.current_file = None;
                self.status = format!("已删除 Body {} 的末端修饰特征；所有受影响 Body 均已重算。", body_id.0);
                self.log(self.status.clone());
            }
            Err(error) => {
                self.status = format!("删除末端修饰特征失败，文档已回滚：{error}");
                self.log(self.status.clone());
            }
        }
    }

    fn solve_native_profile_constraints(&mut self) {
        let sketch = match cad::parse_profile_text(&self.native_profile_text) {
            Ok(sketch) => sketch,
            Err(error) => {
                self.status = format!("草图约束输入解析失败：{error}");
                self.log(self.status.clone());
                return;
            }
        };
        match self.native_modeling.solve_and_update_sketch(sketch, self.native_parameters.depth) {
            Ok((solid, report)) => {
                self.apply_native_solid(solid);
                if let Ok(text) = self.native_modeling.current_profile_text() {
                    self.native_profile_text = text;
                }
                self.current_file = None;
                self.status = format!(
                    "草图约束求解完成（{}）：DOF {}，欠约束变量 {}，迭代 {} 次，冲突 {}，警告 {}，冗余诊断 {}；实体已重建",
                    report.backend,
                    report.degrees_of_freedom.map_or_else(|| "未提供".to_owned(), |value| value.to_string()),
                    report.underconstrained_variables.map_or_else(|| "不提供".to_owned(), |value| value.to_string()), report.iterations,
                    report.conflicting_constraints, report.warnings,
                    report.redundant_constraints.map_or_else(|| "不提供".to_owned(), |count| count.to_string())
                );
                self.log(self.status.clone());
            }
            Err(error) => {
                self.status = format!("草图约束求解/重建失败，原模型保持不变：{error}");
                self.log(self.status.clone());
            }
        }
    }

    fn commit_native_profile_extrusion(&mut self) {
        let sketch = match cad::parse_profile_text(&self.native_profile_text) {
            Ok(sketch) => sketch,
            Err(error) => {
                self.status = format!("草图轮廓解析失败：{error}");
                self.log(self.status.clone());
                return;
            }
        };
        let entity_count = sketch.entities.len();
        let constraint_count = sketch.constraints.len();
        let result = if constraint_count > 0 {
            self.native_modeling.solve_and_update_sketch(sketch, self.native_parameters.depth)
                .map(|(solid, report)| (solid, Some(report)))
        } else {
            let built = if self.native_modeling.document.features.is_empty() {
                self.native_modeling.create_sketch_extrusion(sketch, self.native_parameters.depth)
            } else {
                self.native_modeling.edit_sketch_extrusion(sketch, self.native_parameters.depth)
            };
            built.map(|solid| (solid, None))
        };
        match result {
            Ok((solid, solve_report)) => {
                self.apply_native_solid(solid);
                if solve_report.is_some() {
                    if let Ok(text) = self.native_modeling.current_profile_text() {
                        self.native_profile_text = text;
                    }
                }
                self.current_file = None;
                let solve_summary = solve_report.map(|report| format!(
                    "；求解器 {}，约束 {} 项，DOF {}，欠约束变量 {}，迭代 {} 次，冲突 {}，警告 {}，冗余诊断 {}",
                    report.backend, constraint_count,
                    report.degrees_of_freedom.map_or_else(|| "未提供".to_owned(), |value| value.to_string()),
                    report.underconstrained_variables.map_or_else(|| "不提供".to_owned(), |value| value.to_string()), report.iterations,
                    report.conflicting_constraints, report.warnings,
                    report.redundant_constraints.map_or_else(|| "不提供".to_owned(), |count| count.to_string())
                )).unwrap_or_default();
                self.status = format!(
                    "多曲线轮廓拉伸已提交：{} 个曲线实体，深度 {:.3} mm；OCCT 体积 {:.3} mm³{}",
                    entity_count, self.native_parameters.depth,
                    self.models.first().map_or(0.0, |model| model.volume),
                    solve_summary
                );
                self.log(self.status.clone());
            }
            Err(error) => {
                self.status = format!("轮廓建模失败，文档未提交：{error}");
                self.log(self.status.clone());
            }
        }
    }

    fn commit_native_revolve(&mut self) {
        let sketch = match cad::parse_profile_text(&self.native_revolve_profile_text) {
            Ok(sketch) => sketch,
            Err(error) => {
                self.status = format!("Revolve 草图解析失败：{error}");
                self.log(self.status.clone());
                return;
            }
        };
        let axis = AxisReference {
            origin: [self.native_revolve_axis_x, self.native_revolve_axis_y, 0.0],
            direction: [self.native_revolve_direction_x, self.native_revolve_direction_y, 0.0],
            sketch_local: None,
        };
        let result: Result<std::collections::BTreeMap<cad::feature::BodyId, Solid>, String> =
            if let Some(body_id) = self.native_modeling.active_body_id().cloned() {
                if self.native_modeling.document.bodies.get(&body_id).is_some_and(|body| body.tip.is_none()) {
                    self.native_modeling.create_revolve_on_body(&body_id, sketch, axis, self.native_revolve_angle)
                        .and_then(|_| self.native_modeling.current_body_solids())
                } else {
                    self.native_modeling.edit_revolve_on_body(&body_id, sketch, axis, self.native_revolve_angle)
                }
            } else if self.native_modeling.document.features.is_empty() {
                self.native_modeling.create_revolve(sketch, axis, self.native_revolve_angle)
                    .and_then(|_| self.native_modeling.current_body_solids())
            } else {
                self.native_modeling.edit_revolve(sketch, axis, self.native_revolve_angle)
                    .and_then(|_| self.native_modeling.current_body_solids())
            };
        match result {
            Ok(solids) => {
                self.apply_native_body_solids(solids);
                self.current_file = None;
                self.status = format!("OCCT Revolve 已提交：旋转角度 {:.3}°；当前文档 {} 个 Body。",
                    self.native_revolve_angle, self.models.len());
                self.log(self.status.clone());
            }
            Err(error) => {
                self.status = format!("Revolve 创建或编辑失败，原模型保持不变：{error}");
                self.log(self.status.clone());
            }
        }
    }

    fn commit_native_sweep(&mut self) {
        let Some(body_id) = self.native_modeling.active_body_id().cloned() else {
            self.status = "请先创建并激活一个空 Body，再创建 Sweep。".into(); return;
        };
        let profile = match cad::parse_profile_text(&self.native_sweep_profile_text) {
            Ok(value) => value, Err(error) => { self.status = format!("Sweep 截面解析失败：{error}"); return; }
        };
        let path = match cad::parse_profile_text(&self.native_sweep_path_text) {
            Ok(value) => value, Err(error) => { self.status = format!("Sweep 路径解析失败：{error}"); return; }
        };
        match self.native_modeling.create_sweep_on_body(&body_id, profile, path) {
            Ok(_) => match self.native_modeling.current_body_solids() {
                Ok(solids) => { self.apply_native_body_solids(solids); self.status = format!("OCCT Sweep 已提交到 Body {}。", body_id.0); self.log(self.status.clone()); }
                Err(error) => self.status = format!("Sweep 重建视图失败：{error}"),
            },
            Err(error) => { self.status = format!("Sweep 创建失败，文档未提交：{error}"); self.log(self.status.clone()); }
        }
    }

    fn commit_native_loft(&mut self) {
        let Some(body_id) = self.native_modeling.active_body_id().cloned() else {
            self.status = "请先创建并激活一个空 Body，再创建 Loft。".into(); return;
        };
        let first = match cad::parse_profile_text(&self.native_loft_section_a_text) {
            Ok(value) => value, Err(error) => { self.status = format!("Loft 截面 1 解析失败：{error}"); return; }
        };
        let second = match cad::parse_profile_text(&self.native_loft_section_b_text) {
            Ok(value) => value, Err(error) => { self.status = format!("Loft 截面 2 解析失败：{error}"); return; }
        };
        match self.native_modeling.create_loft_on_body(&body_id, vec![first, second],
            vec![[0.0, 0.0, 0.0], [0.0, 0.0, self.native_loft_offset_z]], false) {
            Ok(_) => match self.native_modeling.current_body_solids() {
                Ok(solids) => { self.apply_native_body_solids(solids); self.status = format!("OCCT Loft 已提交到 Body {}。", body_id.0); self.log(self.status.clone()); }
                Err(error) => self.status = format!("Loft 重建视图失败：{error}"),
            },
            Err(error) => { self.status = format!("Loft 创建失败，文档未提交：{error}"); self.log(self.status.clone()); }
        }
    }

    fn commit_native_pocket(&mut self) {
        let sketch = match cad::parse_profile_text(&self.native_pocket_profile_text) {
            Ok(sketch) => sketch,
            Err(error) => {
                self.status = format!("Pocket 草图解析失败：{error}");
                self.log(self.status.clone());
                return;
            }
        };
        let extent = if self.native_pocket_up_to_face {
            cad::PocketExtent::UpToFace
        } else if self.native_pocket_through_all {
            cad::PocketExtent::ThroughAll
        } else { cad::PocketExtent::Blind };
        let result = if let Some(feature_id) = self.native_pocket_edit_feature_id.clone() {
            self.native_modeling.edit_pocket_all_bodies(
                &cad::FeatureId::new(feature_id), sketch, self.native_pocket_depth, extent,
            )
        } else {
            match self.native_modeling.active_body_id().cloned() {
                Some(body_id) => {
                    let termination = if self.native_pocket_up_to_face {
                        match self.native_selected_face_references.as_slice() {
                            [face] => Some(Ok(face.clone())),
                            [] => Some(Err("Up To Face 需要先选择一个终止面。".to_string())),
                            _ => Some(Err("Up To Face 目前只允许一个终止面。".to_string())),
                        }
                    } else { None };
                    match termination {
                        Some(Ok(face)) => self.native_modeling.create_pocket_on_body(
                            &body_id, sketch, self.native_pocket_depth, extent, Some(face),
                        ).and_then(|_| self.native_modeling.current_body_solids()),
                        Some(Err(error)) => Err(error),
                        None => self.native_modeling.create_pocket_on_body(
                            &body_id, sketch, self.native_pocket_depth, extent, None,
                        ).and_then(|_| self.native_modeling.current_body_solids()),
                    }
                }
                None => Err("请先在 Body 树中激活要切除的零件。".into()),
            }
        };
        match result {
            Ok(solids) => {
                self.apply_native_body_solids(solids);
                self.native_pocket_edit_feature_id = None;
                self.current_file = None;
                let extent_label = if self.native_pocket_up_to_face {
                    "终止于指定面".to_string()
                } else if self.native_pocket_through_all {
                    "贯穿切除".to_string()
                } else {
                    format!("盲孔切除 {:.3} mm", self.native_pocket_depth)
                };
                self.native_pocket_up_to_face = false;
                self.native_selected_face_indices.clear();
                self.native_selected_face_references.clear();
                self.face_selection_mode = false;
                self.status = format!(
                    "Pocket 已提交：{}；当前实体体积 {:.3} mm³",
                    extent_label,
                    self.models.first().map_or(0.0, |model| model.volume)
                );
                self.log(self.status.clone());
            }
            Err(error) => {
                self.status = format!("Pocket 创建失败，原模型保持不变：{error}");
                self.log(self.status.clone());
            }
        }
    }

    fn commit_native_pattern_create(&mut self, circular: bool) {
        let Some(body_id) = self.native_modeling.active_body_id().cloned() else {
            self.status = "请先激活一个已有实体的 Body；阵列必须依附于实体 Tip。".into();
            self.log(self.status.clone());
            return;
        };
        let sketch = match cad::parse_profile_text(&self.native_pattern_profile_text) {
            Ok(sketch) => sketch,
            Err(error) => {
                self.status = format!("阵列种子草图解析失败：{error}");
                self.log(self.status.clone());
                return;
            }
        };
        let result = if circular {
            self.native_modeling.create_circular_pocket_pattern_on_body(
                &body_id, sketch, self.native_pattern_depth, self.native_pattern_count,
                [self.native_pattern_center_x, self.native_pattern_center_y],
            )
        } else {
            self.native_modeling.create_linear_pocket_pattern_on_body(
                &body_id, sketch, self.native_pattern_depth, self.native_pattern_count,
                self.native_pattern_spacing,
                [self.native_pattern_direction_x, self.native_pattern_direction_y],
            )
        };
        match result {
            Ok(_) => match self.native_modeling.current_body_solids() {
                Ok(solids) => {
                    self.apply_native_body_solids(solids);
                    self.current_file = None;
                    self.status = if circular {
                        "圆周 Pocket 阵列已创建：种子草图与阵列特征已写入当前 Body Feature Tree。".into()
                    } else {
                        "线性 Pocket 阵列已创建：种子草图与阵列特征已写入当前 Body Feature Tree。".into()
                    };
                }
                Err(error) => self.status = format!("阵列已提交，但刷新 Body 实体失败：{error}"),
            },
            Err(error) => self.status = format!("阵列创建失败，原模型保持不变：{error}"),
        }
        self.log(self.status.clone());
    }

    fn commit_native_pattern_edit(&mut self) {
        let Some(feature_id) = self.native_pattern_edit_feature_id.clone() else {
            self.status = "请先载入一个线性或圆周阵列特征".into();
            return;
        };
        let sketch = match cad::parse_profile_text(&self.native_pattern_profile_text) {
            Ok(sketch) => sketch,
            Err(error) => { self.status = format!("阵列种子草图解析失败：{error}"); self.log(self.status.clone()); return; }
        };
        let id = cad::FeatureId::new(feature_id.clone());
        let definition = self.native_modeling.document.features.get(&id).map(|node| node.definition.clone());
        let result = match definition {
            Some(cad::FeatureDefinition::LinearPocketPattern { .. }) => self.native_modeling.edit_linear_pocket_pattern_all_bodies(
                &id, sketch, self.native_pattern_depth, self.native_pattern_count,
                self.native_pattern_spacing, [self.native_pattern_direction_x, self.native_pattern_direction_y],
            ),
            Some(cad::FeatureDefinition::CircularPocketPattern { .. }) => self.native_modeling.edit_circular_pocket_pattern_all_bodies(
                &id, sketch, self.native_pattern_depth, self.native_pattern_count,
                [self.native_pattern_center_x, self.native_pattern_center_y],
            ),
            _ => { self.status = "所选特征已不再是阵列特征".into(); self.log(self.status.clone()); return; }
        };
        match result {
            Ok(solids) => {
                self.apply_native_body_solids(solids);
                self.current_file = None;
                self.native_selected_feature_id = Some(feature_id);
                self.status = "阵列特征已更新；跨 Body 下游依赖完成事务性重算，模型历史已记录可撤销状态".into();
            }
            Err(error) => self.status = format!("阵列编辑失败，原模型保持不变：{error}"),
        }
        self.log(self.status.clone());
    }

    /// Load the selected native feature's persisted parameters into its matching editor.
    /// This is an editor hand-off only; the document and current OCCT solid are unchanged.
    fn load_selected_native_feature_into_editor(&mut self) {
        let Some(feature_id) = self.native_selected_feature_id.clone() else {
            self.status = "请先在原生特征历史中选择一个特征".into();
            return;
        };
        self.native_modifier_edit_feature_id = None;
        self.native_pocket_edit_feature_id = None;
        self.native_pattern_edit_feature_id = None;
        self.native_shell_edit_feature_id = None;
        let selected_definition = self.native_modeling.document.features
            .get(&cad::FeatureId::new(feature_id.clone()))
            .map(|node| node.definition.clone());
        if let Some(definition) = selected_definition {
            match definition {
                cad::FeatureDefinition::LinearPocketPattern { .. } => {
                    match self.native_modeling.linear_pocket_pattern_parameters(&cad::FeatureId::new(feature_id.clone())) {
                        Ok((sketch, depth, count, spacing, direction)) => {
                            self.native_pattern_profile_text = match cad::profile_to_text(&sketch) {
                                Ok(text) => text,
                                Err(error) => { self.status = format!("序列化线性阵列草图失败：{error}"); self.log(self.status.clone()); return; }
                            };
                            self.native_pattern_depth = depth;
                            self.native_pattern_count = count;
                            self.native_pattern_spacing = spacing;
                            self.native_pattern_direction_x = direction[0];
                            self.native_pattern_direction_y = direction[1];
                            self.native_pattern_edit_feature_id = Some(feature_id.clone());
                            self.show_native_modeler = true;
                            self.status = "线性阵列参数已载入特征检查器；可编辑种子轮廓、数量、间距和方向".into();
                            self.log(self.status.clone());
                            return;
                        }
                        Err(error) => { self.status = format!("载入线性阵列失败：{error}"); self.log(self.status.clone()); return; }
                    }
                }
                cad::FeatureDefinition::Shell { .. } => {
                    match self.native_modeling.shell_parameters(&cad::FeatureId::new(feature_id.clone())) {
                        Ok((thickness, _faces)) => {
                            self.native_shell_edit_thickness = thickness;
                            self.native_shell_edit_feature_id = Some(feature_id.clone());
                            self.show_native_modeler = true;
                            self.status = "Shell 壁厚已载入；修改后将保留原始开口面引用并事务性重算下游特征".into();
                            self.log(self.status.clone());
                            return;
                        }
                        Err(error) => { self.status = format!("载入 Shell 参数失败：{error}"); self.log(self.status.clone()); return; }
                    }
                }
                cad::FeatureDefinition::CircularPocketPattern { .. } => {
                    match self.native_modeling.circular_pocket_pattern_parameters(&cad::FeatureId::new(feature_id.clone())) {
                        Ok((sketch, depth, count, center)) => {
                            self.native_pattern_profile_text = match cad::profile_to_text(&sketch) {
                                Ok(text) => text,
                                Err(error) => { self.status = format!("序列化圆周阵列草图失败：{error}"); self.log(self.status.clone()); return; }
                            };
                            self.native_pattern_depth = depth;
                            self.native_pattern_count = count;
                            self.native_pattern_center_x = center[0];
                            self.native_pattern_center_y = center[1];
                            self.native_pattern_edit_feature_id = Some(feature_id.clone());
                            self.show_native_modeler = true;
                            self.status = "圆周阵列参数已载入特征检查器；可编辑种子轮廓、数量和阵列中心".into();
                            self.log(self.status.clone());
                            return;
                        }
                        Err(error) => { self.status = format!("载入圆周阵列失败：{error}"); self.log(self.status.clone()); return; }
                    }
                }
                _ => {}
            }
        }
        let result: Result<&'static str, String> = match feature_id.as_str() {
            "revolve-main" | "sketch-profile" if self.native_modeling.document.features.contains_key(&cad::feature::FeatureId::new("revolve-main")) => (|| {
                let profile = self.native_modeling.current_profile_text()?;
                let (axis, angle) = self.native_modeling.current_revolve_parameters()?;
                self.native_revolve_profile_text = profile;
                self.native_revolve_axis_x = axis.origin[0];
                self.native_revolve_axis_y = axis.origin[1];
                self.native_revolve_direction_x = axis.direction[0];
                self.native_revolve_direction_y = axis.direction[1];
                self.native_revolve_angle = angle;
                Ok("Revolve 参数已载入旋转编辑器")
            })(),
            "extrude-main" | "sketch-profile" => (|| {
                self.native_profile_text = self.native_modeling.current_profile_text()?;
                self.native_parameters.depth = self.native_modeling.current_extrusion_depth()?;
                Ok("基础草图与拉伸深度已载入轮廓编辑器")
            })(),
            _ => match self.native_modeling.pocket_feature_for_editor(&cad::FeatureId::new(feature_id.clone())) {
                Ok(Some(pocket_id)) => (|| {
                    self.native_pocket_profile_text = self.native_modeling.pocket_profile_text(&pocket_id)?;
                    let (_, depth) = self.native_modeling.pocket_parameters(&pocket_id)?;
                    self.native_pocket_depth = depth;
                    let extent = self.native_modeling.pocket_extent(&pocket_id)?;
                    self.native_pocket_through_all = extent == cad::PocketExtent::ThroughAll;
                    self.native_pocket_up_to_face = extent == cad::PocketExtent::UpToFace;
                    self.native_selected_face_references = self.native_modeling
                        .pocket_termination_face(&pocket_id)?.into_iter().collect();
                    self.native_selected_face_indices.clear();
                    self.native_pocket_edit_feature_id = Some(pocket_id.0);
                    Ok("选中 Pocket 的草图与深度已载入编辑器")
                })(),
                Ok(None) => match self.native_modeling.modifier_parameter(&cad::FeatureId::new(feature_id.clone())) {
                    Ok(Some((is_fillet, value))) => {
                        self.native_modifier_edit_feature_id = Some(feature_id.clone());
                        self.native_modifier_edit_value = value;
                        Ok(if is_fillet { "圆角参数已载入；提交时将重算全部下游特征" } else { "倒角参数已载入；提交时将重算全部下游特征" })
                    }
                    Ok(None) => Err("该特征当前没有可编辑的参数入口".to_string()),
                    Err(error) => Err(error),
                },
                Err(error) => Err(error),
            },
        };
        match result {
            Ok(message) => {
                self.show_native_modeler = true;
                self.status = message.into();
            }
            Err(error) => self.status = format!("载入特征参数失败：{error}"),
        }
        self.log(self.status.clone());
    }

    fn set_selected_native_modifier_suppressed(&mut self, suppressed: bool) {
        let Some(selected_id) = self.native_selected_feature_id.clone() else {
            self.status = "请先在原生特征历史中选择特征".into();
            return;
        };
        let feature_id = cad::FeatureId::new(selected_id.clone());
        let result = self.native_modeling.set_feature_suppressed(&feature_id, suppressed);
        match result {
            Ok(solids) => {
                self.apply_native_body_solids(solids);
                self.native_selected_feature_id = Some(selected_id);
                self.current_file = None;
                self.status = if suppressed {
                    "末端特征已抑制；Feature Tree 历史保留，Body 回退到前序实体。".into()
                } else {
                    "末端特征已恢复；OCCT 实体已事务性重算。".into()
                };
            }
            Err(error) => {
                self.status = format!("{}失败，原模型保持不变：{error}",
                    if suppressed { "抑制特征" } else { "恢复特征" });
            }
        }
        self.log(self.status.clone());
    }

    fn delete_selected_native_terminal_feature(&mut self) {
        let Some(selected_id) = self.native_selected_feature_id.clone() else {
            self.status = "请先选择原生特征".into();
            return;
        };
        let Some(body_id) = self.native_modeling.active_body_id().cloned() else {
            self.status = "请先激活目标 Body。".into();
            return;
        };
        let current_tip = self.native_modeling.document.bodies.get(&body_id)
            .and_then(|body| body.tip.as_ref()).map(|id| id.0.as_str());
        if current_tip != Some(selected_id.as_str()) {
            self.status = "拒绝删除：只能删除激活 Body 的末端特征。".into();
            self.log(self.status.clone());
            return;
        }
        match self.native_modeling.delete_feature_cascade_all_bodies(&cad::FeatureId::new(selected_id.clone())) {
            Ok(solids) => {
                self.apply_native_body_solids(solids);
                self.native_selected_feature_id = None;
                self.current_file = None;
                self.status = format!("Body {} 的末端特征及其依赖已删除；剩余 Body 已重算。", body_id.0);
                self.log(self.status.clone());
            }
            Err(error) => {
                self.status = format!("删除末端特征失败，原文档保持不变：{error}");
                self.log(self.status.clone());
            }
        }
    }

    fn delete_selected_native_feature_cascade(&mut self, feature_id: &str) {
        match self.native_modeling.delete_feature_cascade_all_bodies(&cad::FeatureId::new(feature_id)) {
            Ok(solids) => {
                let count = solids.len();
                self.apply_native_body_solids(solids);
                self.status = format!("已级联删除特征 {feature_id} 及跨 Body 下游依赖；保留并重算 {count} 个 Body。");
            }
            Err(error) => {
                self.status = format!("级联删除失败，原模型保持不变：{error}");
            }
        }
        self.native_selected_feature_id = None;
        self.current_file = None;
        self.log(self.status.clone());
    }

    fn sync_native_editors_from_document(&mut self) {
        if self.native_modeling.document.features.is_empty() {
            self.native_parameters = RectExtrudeParameters::default();
        }
        if let Ok(parameters) = self.native_modeling.current_parameters() {
            self.native_parameters = parameters;
        }
        if let Ok(depth) = self.native_modeling.current_extrusion_depth() {
            self.native_parameters.depth = depth;
        }
        match self.native_modeling.current_profile_text() {
            Ok(text) => {
                self.native_profile_text = text.clone();
                self.native_revolve_profile_text = text;
            }
            Err(_) => {
                self.native_profile_text.clear();
                self.native_revolve_profile_text.clear();
            }
        }
        self.native_pocket_edit_feature_id = None;
        match self.native_modeling.current_pocket_profile_text() {
            Ok(text) => self.native_pocket_profile_text = text,
            Err(_) => self.native_pocket_profile_text.clear(),
        }
        self.native_pocket_depth = self.native_modeling.current_pocket_depth().unwrap_or(10.0);
        if let Ok((axis, angle)) = self.native_modeling.current_revolve_parameters() {
            self.native_revolve_axis_x = axis.origin[0];
            self.native_revolve_axis_y = axis.origin[1];
            self.native_revolve_direction_x = axis.direction[0];
            self.native_revolve_direction_y = axis.direction[1];
            self.native_revolve_angle = angle;
        } else {
            self.native_revolve_axis_x = 0.0;
            self.native_revolve_axis_y = 0.0;
            self.native_revolve_direction_x = 0.0;
            self.native_revolve_direction_y = 1.0;
            self.native_revolve_angle = 360.0;
        }
        match self.native_modeling.current_terminal_modifier() {
            Ok(Some((feature_id, is_fillet, value))) => {
                self.native_modifier_edit_feature_id = Some(feature_id.0);
                self.native_modifier_edit_value = value;
                if is_fillet {
                    self.native_fillet_radius = value;
                } else {
                    self.native_chamfer_distance = value;
                }
            }
            _ => self.native_modifier_edit_feature_id = None,
        }
    }

    fn undo_native_modeling(&mut self) {
        match self.native_modeling.undo_bodies() {
            Ok(Some(solids)) => {
                self.apply_native_body_solids(solids);
                self.sync_native_editors_from_document();
                self.status = "已撤销上一步原生建模操作".into();
            }
            Ok(None) => {
                self.models.clear();
                self.face_details_by_model.clear();
                self.source_brep = None;
                self.ir_document = None;
                self.ir_model_refs.clear();
                self.ir_model_solids.clear();
                self.ir_solids_by_geometry.clear();
                self.ir_exact_geometries.clear();
                self.model_tree_cache = None;
                self.selected_model = None;
                self.selected_face = None;
                self.selected_edge = None;
                self.native_selected_edge_indices.clear();
                self.native_selected_edge_references.clear();
                self.native_selected_feature_id = None;
                self.native_cascade_delete_preview = None;
                self.native_modifier_edit_feature_id = None;
                self.current_file = None;
                self.sync_native_editors_from_document();
                self.rebuild_mesh();
                self.status = "已撤销首次建模，原生文档恢复为空".into();
            }
            Err(error) => self.status = error,
        }
    }

    fn redo_native_modeling(&mut self) {
        match self.native_modeling.redo_bodies() {
            Ok(Some(solids)) => {
                self.apply_native_body_solids(solids);
                self.sync_native_editors_from_document();
                self.status = "已重做原生建模操作".into();
            }
            Ok(None) => {
                self.models.clear();
                self.face_details_by_model.clear();
                self.source_brep = None;
                self.ir_document = None;
                self.ir_model_refs.clear();
                self.ir_model_solids.clear();
                self.ir_solids_by_geometry.clear();
                self.ir_exact_geometries.clear();
                self.model_tree_cache = None;
                self.selected_model = None;
                self.selected_face = None;
                self.selected_edge = None;
                self.native_selected_edge_indices.clear();
                self.native_selected_edge_references.clear();
                self.native_selected_feature_id = None;
                self.native_cascade_delete_preview = None;
                self.native_modifier_edit_feature_id = None;
                self.current_file = None;
                self.sync_native_editors_from_document();
                self.rebuild_mesh();
                self.status = "重做后原生文档为空".into();
            }
            Err(error) => self.status = error,
        }
    }

    fn save_native_modeling(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("RAi 原生模型", &["rai"])
            .set_file_name("part.rai")
            .save_file()
        else { return; };
        match self.native_modeling.save_document(&path) {
            Ok(()) => {
                self.current_file = Some(path.clone());
                self.status = format!("原生参数化文档已保存：{}", path.display());
                self.log(self.status.clone());
            }
            Err(error) => self.status = error,
        }
    }

    fn export_native_step(&mut self) {
        if self.native_modeling.document.features.is_empty() {
            self.status = "请先创建原生实体，再导出 STEP".into();
            return;
        }
        let Some(path) = rfd::FileDialog::new()
            .add_filter("STEP 实体模型", &["step", "stp"])
            .set_file_name("part.step")
            .save_file()
        else { return; };
        match self.native_modeling.export_step_all_bodies(&path) {
            Ok(()) => {
                self.status = format!("OCCT 精确 B-Rep 已导出：{}", path.display());
                self.log(self.status.clone());
            }
            Err(error) => {
                self.status = format!("STEP 导出失败：{error}");
                self.log(self.status.clone());
            }
        }
    }

    fn open_native_modeling(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("RAi 原生模型", &["rai"])
            .pick_file()
        else { return; };
        match NativeModelingSession::open_document(&path) {
            Ok((session, solids)) => {
                self.native_modeling = session;
                self.apply_native_body_solids(solids);
                self.sync_native_editors_from_document();
                self.current_file = Some(path.clone());
                self.status = format!("原生多 Body 参数化文档已重建：{} 个实体，{}", self.models.len(), path.display());
                self.log(self.status.clone());
            }
            Err(error) => {
                self.status = format!("打开原生文档失败：{error}");
                self.log(self.status.clone());
            }
        }
    }

    fn rebuild_mesh(&mut self) {
        let mut meshes = Vec::with_capacity(self.models.len());
        for (index, item) in self.models.iter().enumerate() {
            let Some(solid) = item.solid.as_ref() else {
                self.status = format!("实体 {} 尚未恢复内核几何", index + 1);
                return;
            };
            match Solid::mesh(std::iter::once(solid), cadrum::Tessellation { deflection_linear: 0.0008, deflection_angular: 0.15, relative_linear: true }) {
                Ok(mesh) => meshes.push(mesh),
                Err(error) => {
                    self.meshes.clear();
                    self.status = format!("实体 {} 三角网格生成失败：{error:?}", index + 1);
                    self.log(self.status.clone());
                    self.render_dirty = true;
                    return;
                }
            }
        }
        self.meshes = meshes;
        self.total_triangles = self.meshes.iter().map(|mesh| mesh.indices.len() / 3).sum();
        self.visible_triangles = self.total_triangles;
        self.visible_model_count = self.models.iter().filter(|model| model.visible).count();
        self.model_vertex_cache = vec![(Vec::new(), Vec::new()); self.meshes.len()];
        self.dirty_models = vec![true; self.meshes.len()];
        self.gpu_dirty_models = vec![true; self.meshes.len()];
        self.grid_dirty = true;
        self.geometry_dirty = true;
        self.status = format!("网格更新完成：{} 个独立实体网格", self.meshes.len());
        self.render_dirty = true;
    }

    fn open_step(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("三维模型", MODEL_FILE_FILTER_EXTENSIONS)
            .pick_file()
        else { return; };
        self.open_model_path(path);
    }

    fn open_model_path(&mut self, path: PathBuf) {
        if self.pending_load.is_some() {
            self.status = "正在加载模型，请稍候".into();
            return;
        }
        // Release the previous import's exact IR/OCCT ownership before starting
        // another loader. Keep the old display meshes visible while the new file
        // is parsed, but do not retain two full source documents or stale solids.
        self.ir_document = None;
        self.ir_model_refs.clear();
        self.ir_model_solids.clear();
        self.ir_solids_by_geometry.clear();
        self.ir_exact_geometries.clear();
        self.source_brep = None;
        for model in &mut self.models {
            model.solid = None;
        }
        self.current_file = Some(path.clone());
        let extension = path.extension().and_then(|value| value.to_str()).unwrap_or("").to_ascii_lowercase();
        if is_interchange_extension(&extension) {
            self.open_interchange(path);
            return;
        }

        let worker_path = path.clone();
        let (sender, receiver) = mpsc::channel();
        thread::Builder::new()
            .name("rai-step-loader".into())
            .spawn(move || {
                const BATCH_SIZE: usize = 12;
                let started = Instant::now();
                let result = (|| -> Result<(), String> {
                    let mut file = File::open(&worker_path)
                        .map_err(|e| format!("文件打开失败：{e}"))?;
                    let phase_started = Instant::now();
                    let assembly = Solid::read_step_assembly(&mut file)
                        .map_err(|e| format!("STEP/XDE 解析失败：{e:?}"))?;
                    let step_parse = phase_started.elapsed();
                    if assembly.solids.is_empty() {
                        return Err("STEP 文件中没有可用实体".to_string());
                    }

                    // Convert XDE parent indices into stable display paths. Geometry
                    // stays per-solid, while repeated instances keep separate source nodes.
                    let document_name = worker_path.file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("STEP 文档")
                        .to_string();
                    let mut solids = Vec::with_capacity(assembly.solids.len());
                    let mut metrics = Vec::with_capacity(assembly.solids.len());
                    for (solid_index, (node_index, solid)) in assembly.solids.into_iter().enumerate() {
                        let mut path_indices = Vec::new();
                        let mut current = Some(node_index);
                        while let Some(index) = current {
                            let node = assembly.nodes.get(index)
                                .ok_or_else(|| format!("STEP 装配树节点索引越界：{index}"))?;
                            path_indices.push(index);
                            current = node.parent;
                        }
                        path_indices.reverse();
                        let mut hierarchy = vec![document_name.clone()];
                        let mut hierarchy_keys = vec!["step-document".to_string()];
                        for index in path_indices {
                            let node = &assembly.nodes[index];
                            hierarchy.push(node.name.clone());
                            hierarchy_keys.push(format!("step-node:{index}"));
                        }
                        metrics.push(ModelMetrics {
                            hierarchy,
                            hierarchy_keys,
                            name: format!("几何 {:03}", solid_index + 1),
                            bounds: solid.bounding_box(),
                            volume: 0.0,
                            area: 0.0,
                        });
                        solids.push(solid);
                    }
                    sender.send(StepLoadMessage::Metadata {
                        metrics,
                        step_parse,
                    }).map_err(|_| "模型窗口已关闭，停止加载".to_string())?;

                    // Tessellate in small batches. The UI can render each completed
                    // batch while the worker continues processing the rest.
                    let mesh_started = Instant::now();
                    let mut batch_meshes = Vec::with_capacity(BATCH_SIZE);
                    let mut batch_vertices = Vec::with_capacity(BATCH_SIZE);
                    for (index, solid) in solids.iter().enumerate() {
                        let mesh = Solid::mesh(std::iter::once(solid), cadrum::Tessellation { deflection_linear: 0.0008, deflection_angular: 0.15, relative_linear: true })
                            .map_err(|e| format!("实体 {} 网格生成失败：{e:?}", index + 1))?;
                        let vertices = Self::build_model_vertices(&mesh, index, Some(0), &[], None);
                        batch_meshes.push(mesh);
                        batch_vertices.push(vertices);
                        if batch_meshes.len() >= BATCH_SIZE {
                            sender.send(StepLoadMessage::MeshBatch {
                                meshes: std::mem::take(&mut batch_meshes),
                                model_vertices: std::mem::replace(
                                    &mut batch_vertices,
                                    Vec::with_capacity(BATCH_SIZE),
                                ),
                            }).map_err(|_| "模型窗口已关闭，停止加载".to_string())?;
                        }
                    }
                    if !batch_meshes.is_empty() {
                        sender.send(StepLoadMessage::MeshBatch {
                            meshes: batch_meshes,
                            model_vertices: batch_vertices,
                        }).map_err(|_| "模型窗口已关闭，停止加载".to_string())?;
                    }
                    let mesh_and_staging = mesh_started.elapsed();

                    // Face area/center queries are deferred until after the first
                    // geometry batches have been sent, so expensive topology detail
                    // extraction no longer blocks the first visible model.
                    let mut face_details_by_model = Vec::with_capacity(solids.len());
                    let mut volume_area = Vec::with_capacity(solids.len());
                    for solid in &solids {
                        face_details_by_model.push(solid.iter_face().map(|face| (face.id(), FaceInfo {
                            area: face.area(),
                            center: face.center(),
                            ambiguous: false,
                        })).collect());
                        volume_area.push((solid.volume(), solid.area()));
                    }
                    sender.send(StepLoadMessage::FaceDetails {
                        details: face_details_by_model,
                        volume_area,
                    }).map_err(|_| "模型窗口已关闭，停止加载".to_string())?;

                    // BREP serialization is intentionally after the first visible
                    // geometry batches; it no longer delays first paint.
                    let phase_started = Instant::now();
                    let mut brep = Vec::new();
                    Solid::write_brep(solids.iter(), &mut brep)
                        .map_err(|e| format!("中间 BREP 生成失败：{e:?}"))?;
                    let brep_serialize = phase_started.elapsed();
                    sender.send(StepLoadMessage::Completed {
                        brep,
                        brep_serialize,
                        mesh_and_staging,
                        elapsed: started.elapsed(),
                    }).map_err(|_| "模型窗口已关闭，停止加载".to_string())?;
                    Ok(())
                })();
                if let Err(error) = result {
                    let _ = sender.send(StepLoadMessage::Failed(error));
                }
            })
            .expect("failed to start STEP loading thread");

        self.pending_load = Some(receiver);
        self.loading_path = Some(path.clone());
        self.loading_started = Some(Instant::now());
        self.status = format!("正在后台读取 STEP 并生成网格：{}", path.display());
        self.log(self.status.clone());
    }

    fn open_interchange(&mut self, path: PathBuf) {
        let worker_path = path.clone();
        let (sender, receiver) = mpsc::channel();
        thread::Builder::new()
            .name("rai-interchange-loader".into())
            .spawn(move || {
                let started = Instant::now();
                let result = (|| -> Result<(Document, ConsumedScene), String> {
                    let extension = worker_path.extension()
                        .and_then(|value| value.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();

                    if extension == "ipt" || extension == "iam" {
                        return Err("当前版本未启用 Inventor（IPT/IAM）导入接口；该接口已从主工作区编译中独立，暂不支持打开此格式。".into());
                    }

                    // Format parsing and all parser-to-IR mapping are centralized in cad-IR.
                    // RAi receives only the canonical Document; one consumer hands it to OCCT.
                    let document = if extension == "nwd" || extension == "nwc" {
                        cad_ir::adapters::nwd::read_file_document(&worker_path)
                            .map_err(|error| format!("NWD/NWC 导入失败：{error}"))?
                    } else if extension == "vue" {
                        cad_ir::adapters::vue::read_path_document(&worker_path)
                            .map_err(|error| format!("VUE 导入失败：{error}"))?
                    } else if extension == "rvm" {
                        cad_ir::adapters::rvm::import_file_document(&worker_path, 0.1, 1.0)
                            .map_err(|error| format!("RVM 导入失败：{error}"))?
                    } else if extension == "rvt" {
                        cad_ir::adapters::rvt::import_file_document(&worker_path)?
                    } else if extension == "glb" || extension == "gltf" {
                        cad_ir::adapters::gltf::import_gltf_file(&worker_path)
                            .map_err(|error| format!("glTF/GLB 导入失败：{error}"))?
                    } else if extension == "sldprt" || extension == "sldasm" {
                        cad_ir::adapters::solidworks::import_solidworks_file(&worker_path)
                            .map_err(|error| format!("SolidWorks 导入失败：{error}"))?
                    } else {
                        return Err(format!("暂不支持的交换格式：.{extension}"));
                    };

                    let scene = consume_ir_document(&document)
                        .map_err(|errors| format!("cad-IR Document 验证失败：{errors:#?}"))?;
                    Ok((document, scene))
                })();

                match result {
                    Ok((document, scene)) => {
                        let _ = sender.send(StepLoadMessage::Imported {
                            document,
                            scene,
                            elapsed: started.elapsed(),
                        });
                    }
                    Err(error) => {
                        let _ = sender.send(StepLoadMessage::Failed(error));
                    }
                }
            })
            .expect("failed to start interchange loading thread");

        self.pending_load = Some(receiver);
        self.loading_path = Some(path.clone());
        self.loading_started = Some(Instant::now());
        self.status = format!("正在后台解析并统一为 cad-IR Document：{}", path.display());
        self.log(self.status.clone());
    }

    /// Applies one consumed IR scene to the app state (models, meshes, GPU staging).
    /// Split out of the message pump so it can run under catch_unwind.
    fn apply_interchange_import(
        &mut self,
        document: Document,
        scene: cad_ir_consumer::ConsumedScene,
        elapsed: Duration,
        ctx: &egui::Context,
    ) {
        let ConsumedScene {
            models: consumed_models,
            exact_geometries,
            diagnostics,
            source_format,
            units,
            viewport_units,
        } = scene;
        let mut imported_models = Vec::with_capacity(consumed_models.len());
        let mut meshes = Vec::with_capacity(consumed_models.len());
        let mut ir_model_refs = Vec::with_capacity(consumed_models.len());
        let mut vertex_cache = Vec::with_capacity(consumed_models.len());
        let mut total_triangles = 0usize;

        for imported in consumed_models.into_iter() {
            total_triangles += imported.mesh.indices.len() / 3;
            ir_model_refs.push(imported.identity);
            // Defer CPU vertex conversion to rebuild_gpu_scene's per-frame budget.
            // Large interchange files must not monopolize the UI thread at import completion.
            vertex_cache.push((Vec::new(), Vec::new()));
            imported_models.push(ModelItem {
                hierarchy: imported.hierarchy,
                hierarchy_keys: imported.hierarchy_keys,
                name: imported.name,
                solid: None,
                visible: imported.visible,
                suppressed: imported.suppressed,
                bounds: imported.bounds,
                volume: 0.0,
                area: 0.0,
            });
            meshes.push(imported.mesh);
        }

        self.models = imported_models;
        self.model_tree_cache = None;
        self.meshes = meshes;
        self.model_vertex_cache = vertex_cache;
        self.face_details_by_model.clear();
        self.source_brep = None;
        self.ir_document = Some(Arc::new(document));
        self.ir_model_refs = ir_model_refs;
        let exact_brep_count = exact_geometries.iter()
            .filter(|item| item.kind == cad_ir_consumer::ExactGeometryKind::BRep)
            .count();
        let exact_hybrid_count = exact_geometries.iter()
            .filter(|item| item.kind == cad_ir_consumer::ExactGeometryKind::Hybrid)
            .count();
        let exact_parametric_count = exact_geometries.iter()
            .filter(|item| item.kind == cad_ir_consumer::ExactGeometryKind::Parametric)
            .count();
        let exact_occt_payload_count = exact_geometries.iter()
            .filter(|item| item.kind == cad_ir_consumer::ExactGeometryKind::OcctPayload)
            .count();
        let restored_occt_solids = exact_geometries.iter()
            .map(|item| item.occt_solids.len())
            .sum::<usize>();
        self.ir_exact_geometries = exact_geometries;

        // Bind restored OCCT solids to their placed viewport models.
        // A shared GeometryId stores its local-space solids only once
        // in the consumer output; resolve that canonical set for every
        // placed occurrence without duplicating ownership in the IR.
        let mut solids_by_geometry = std::collections::HashMap::new();
        for exact in &self.ir_exact_geometries {
            if !exact.occt_solids.is_empty() {
                solids_by_geometry
                    .entry(exact.geometry_id)
                    .or_insert_with(|| exact.occt_solids.clone());
            }
        }
        self.face_details_by_model = vec![std::collections::HashMap::new(); self.models.len()];
        self.ir_model_solids = vec![Vec::new(); self.models.len()];
        self.ir_solids_by_geometry = solids_by_geometry.clone();
        let mut bound_geometry_ids = std::collections::HashMap::<usize, std::collections::HashSet<_>>::new();
        for exact in &self.ir_exact_geometries {
            let Some(model_index) = exact.viewport_model_index else { continue };
            let Some(solids) = solids_by_geometry.get(&exact.geometry_id) else { continue };
            if solids.is_empty() || self.models.get(model_index).is_none() {
                continue;
            }
            // A viewport model can reference more than one exact GeometryId.
            // Bind every distinct geometry's solids instead of replacing the
            // collection on each iteration; repeated references to the same
            // GeometryId do not duplicate its definition solids.
            let seen = bound_geometry_ids.entry(model_index).or_default();
            if !seen.insert(exact.geometry_id) {
                continue;
            }
            self.ir_model_solids[model_index].extend(solids.iter().cloned());
        }
        for model_index in 0..self.models.len() {
            let Some(primary_solid) = self.ir_model_solids[model_index].first().cloned() else {
                continue;
            };
            // Keep the legacy single-solid handle for existing tools while
            // making the complete, de-duplicated set authoritative.
            self.models[model_index].solid = Some(primary_solid);
            let mut face_details = std::collections::HashMap::new();
            for solid in &self.ir_model_solids[model_index] {
                for face in solid.iter_face() {
                    let info = FaceInfo {
                        area: face.area(),
                        center: face.center(),
                        ambiguous: false,
                    };
                    face_details.entry(face.id()).and_modify(|existing: &mut FaceInfo| {
                        existing.ambiguous = true;
                    }).or_insert(info);
                }
            }
            self.face_details_by_model[model_index] = face_details;
        }
        let exact_topology_faces = self.ir_exact_geometries.iter()
            .map(|item| item.topology.faces).sum::<usize>();
        let hybrid_mapped_triangles = self.ir_exact_geometries.iter()
            .filter_map(|item| item.hybrid_mapping)
            .map(|mapping| mapping.mapped_triangles).sum::<usize>();
        // Empty CPU caches are populated progressively by rebuild_gpu_scene.
        self.dirty_models = vec![true; self.meshes.len()];
        self.gpu_dirty_models = vec![true; self.meshes.len()];
        self.total_triangles = total_triangles;
        self.visible_triangles = self.models.iter().zip(self.meshes.iter())
            .filter(|(model, _)| model.visible)
            .map(|(_, mesh)| mesh.indices.len() / 3)
            .sum();
        self.visible_model_count = self.models.iter().filter(|model| model.visible).count();
        self.selected_model = (!self.models.is_empty()).then_some(0);
        self.selected_face = None;
        self.selected_edge = None;
        self.native_selected_edge_indices.clear();
        self.native_selected_edge_references.clear();
        self.current_file = self.loading_path.clone();
        self.fit_all();
        let path = self.loading_path.take();
        self.loading_started = None;
        self.pending_load = None;
        self.status = if self.models.is_empty() {
            "文件已解析，但没有生成可显示网格；请查看运行日志中的 Parser / IR Consumer 诊断".into()
        } else {
            format!(
                "cad-IR 消费完成：{} 个网格 / {} 个三角形",
                self.models.len(), self.total_triangles
            )
        };
        self.log(format!(
            "统一 IR 导入完成：格式 {:?}，源单位 {:?} → 场景单位 {:?}，{} 个网格、{} 个三角形、{} 个 B-Rep、{} 个 Hybrid 引用、{} 个 Parametric 定义、{} 个网格+OCCT 载荷引用、{} 个精确面、{} 个 Hybrid 已映射三角形、{} 个 OCCT B-Rep 实体已恢复，用时 {:.2}s | {}",
            source_format,
            units,
            viewport_units,
            self.models.len(),
            self.total_triangles,
            exact_brep_count,
            exact_hybrid_count,
            exact_parametric_count,
            exact_occt_payload_count,
            exact_topology_faces,
            hybrid_mapped_triangles,
            restored_occt_solids,
            elapsed.as_secs_f32(),
            path.as_ref().map_or_else(|| "未知文件".into(), |value| value.display().to_string())
        ));
        if !diagnostics.is_empty() {
            self.log(format!("IR Consumer / Parser 诊断：{} 条（未静默丢弃）", diagnostics.len()));
            for diagnostic in diagnostics.iter().take(24) {
                self.log(format!("  {diagnostic}"));
            }
            if diagnostics.len() > 24 {
                self.log(format!("  另有 {} 条诊断未展开", diagnostics.len() - 24));
            }
        }
        ctx.request_repaint();
    }

    fn poll_step_load(&mut self, ctx: &egui::Context) {
        let Some(receiver) = self.pending_load.as_ref() else { return };
        match receiver.try_recv() {
            Ok(message) => {
                match message {
                    StepLoadMessage::Metadata { metrics, step_parse } => {
                        let count = metrics.len();
                        self.models = metrics.into_iter().map(|metrics| ModelItem {
                            hierarchy: metrics.hierarchy,
                            hierarchy_keys: metrics.hierarchy_keys,
                            name: metrics.name,
                            solid: None,
                            visible: true,
                            suppressed: false,
                            bounds: metrics.bounds,
                            volume: metrics.volume,
                            area: metrics.area,
                        }).collect();
                        self.model_tree_cache = None;
                        self.meshes.clear();
                        self.model_vertex_cache.clear();
                        self.face_details_by_model = Vec::new();
                        self.source_brep = None;
                        self.ir_document = None;
                        self.ir_model_refs.clear();
                        self.ir_model_solids.clear();
                        self.ir_solids_by_geometry.clear();
                        self.ir_exact_geometries.clear();
                        self.dirty_models.clear();
                        self.gpu_dirty_models.clear();
                        self.total_triangles = 0;
                        self.visible_triangles = 0;
                        self.visible_model_count = count;
                        self.selected_model = Some(0);
                        self.selected_face = None;
                        self.selected_edge = None;
                        self.native_selected_edge_indices.clear();
                        self.native_selected_edge_references.clear();
                        self.current_file = self.loading_path.clone();
                        self.fit_all();
                        self.status = format!("STEP 已解析，正在逐批生成网格：0 / {count}");
                        self.log(format!("STEP 解析完成：{count} 个实体，用时 {:.2}s；开始渐进式显示", step_parse.as_secs_f32()));
                    }
                    StepLoadMessage::MeshBatch { meshes, model_vertices } => {
                        let first_batch = self.meshes.is_empty();
                        let first_batch_elapsed = first_batch.then(|| {
                            self.loading_started.map(|started| started.elapsed())
                                .unwrap_or_default()
                        });
                        let batch_count = meshes.len();
                        let triangles: usize = meshes.iter().map(|mesh| mesh.indices.len() / 3).sum();
                        self.meshes.extend(meshes);
                        self.model_vertex_cache.extend(model_vertices);
                        self.dirty_models.extend(std::iter::repeat_n(false, batch_count));
                        self.gpu_dirty_models.extend(std::iter::repeat_n(true, batch_count));
                        self.total_triangles += triangles;
                        self.visible_triangles += triangles;
                        self.geometry_dirty = true;
                        self.render_dirty = true;
                        self.status = format!(
                            "渐进式加载：已显示 {} / {} 个实体（{} 个三角形）",
                            self.meshes.len(), self.models.len(), self.total_triangles
                        );
                        if let Some(elapsed) = first_batch_elapsed {
                            self.log(format!(
                                "首批几何已就绪：{} 个实体、{} 个三角形，等待 {:.2}s",
                                batch_count, triangles, elapsed.as_secs_f32()
                            ));
                        }
                        ctx.request_repaint();
                    }
                    StepLoadMessage::FaceDetails { details, volume_area } => {
                        self.face_details_by_model = details;
                        for (model, (volume, area)) in self.models.iter_mut().zip(volume_area) {
                            model.volume = volume;
                            model.area = area;
                        }
                    }
                    StepLoadMessage::Completed { brep, brep_serialize, mesh_and_staging, elapsed } => {
                        self.source_brep = Some(Arc::new(brep));
                        let path = self.loading_path.take();
                        self.loading_started = None;
                        self.pending_load = None;
                        self.status = format!("模型载入完成：{} 个实体", self.models.len());
                        self.log(format!(
                            "STEP 渐进加载完成：{} 个实体 | 网格+顶点 {:.2}s | BREP 序列化 {:.2}s（首屏后执行） | 后台总计 {:.2}s | {}",
                            self.models.len(),
                            mesh_and_staging.as_secs_f32(),
                            brep_serialize.as_secs_f32(),
                            elapsed.as_secs_f32(),
                            path.as_ref().map_or_else(|| "未知文件".into(), |p| p.display().to_string())
                        ));
                    }
                    StepLoadMessage::Imported { document, scene, elapsed } => {
                        // One malformed payload must not take the whole window
                        // down: run the scene application under catch_unwind,
                        // report the failure and keep the previous model state.
                        let applied = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            self.apply_interchange_import(document, scene, elapsed, ctx);
                        }));
                        if applied.is_err() {
                            self.pending_load = None;
                            self.loading_path = None;
                            self.loading_started = None;
                            self.status = "导入处理时发生内部错误（panic），已保留当前模型；详情见运行日志与 rai-panic.log".into();
                            self.log(self.status.clone());
                            ctx.request_repaint();
                        }
                    }
                    StepLoadMessage::Failed(error) => {
                        self.loading_path = None;
                        self.loading_started = None;
                        self.pending_load = None;
                        self.status = error.clone();
                        self.log(error);
                    }
                }
                if self.pending_load.is_some() {
                    ctx.request_repaint_after(Duration::from_millis(16));
                }
            }
            Err(mpsc::TryRecvError::Empty) => {
                if let Some(started) = self.loading_started {
                    let elapsed = started.elapsed();
                    // A parser/OCCT call that produces no message for three minutes
                    // must not leave pending_load latched forever. Dropping the
                    // receiver lets a late worker exit harmlessly on its next send.
                    if elapsed > Duration::from_secs(180) {
                        self.pending_load = None;
                        self.loading_path = None;
                        self.loading_started = None;
                        self.status = "后台加载超过 180 秒无任何消息，已释放加载状态；可以重新打开模型".into();
                        self.log(self.status.clone());
                    } else {
                        self.status = format!("后台渐进加载中… {:.1}s", elapsed.as_secs_f32());
                    }
                }
                ctx.request_repaint_after(Duration::from_millis(50));
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.pending_load = None;
                self.loading_path = None;
                self.loading_started = None;
                self.status = "模型加载线程异常退出".into();
                self.log(self.status.clone());
            }
        }
    }

    fn save_project(&mut self) {
        let Some(source) = self.current_file.as_ref() else {
            self.status = "请先打开模型，再保存工程".into();
            return;
        };
        let Some(path) = rfd::FileDialog::new()
            .add_filter("RAi 工程", &["rai"])
            .set_file_name("工程.rai")
            .save_file() else { return; };
        let project = serde_json::json!({
            "format": "RAiProject",
            "version": 1,
            "source_file": source.to_string_lossy(),
            "display_mode": match self.display_mode {
                DisplayMode::Shaded => "shaded",
                DisplayMode::ShadedWithEdges => "shaded_with_edges",
                DisplayMode::Wireframe => "wireframe",
            },
            "show_grid": self.show_grid,
            "theme": self.theme,
            "walk_speed": self.walk_speed,
        });
        match std::fs::write(&path, serde_json::to_vec_pretty(&project).unwrap_or_default()) {
            Ok(()) => {
                self.status = format!("工程保存成功：{}", path.display());
                self.log(self.status.clone());
            }
            Err(error) => {
                self.status = format!("工程保存失败：{error}");
                self.log(self.status.clone());
            }
        }
    }

    fn open_project(&mut self) {
        let Some(project_path) = rfd::FileDialog::new()
            .add_filter("RAi 工程", &["rai"])
            .pick_file() else { return; };
        let loaded = std::fs::read(&project_path)
            .map_err(|error| format!("读取工程失败：{error}"))
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes)
                .map_err(|error| format!("工程文件格式错误：{error}")));
        let project = match loaded {
            Ok(value) if value["format"] == "RAiProject" && value["version"] == 1 => value,
            Ok(_) => {
                self.status = "不支持的 RAi 工程版本".into();
                return;
            }
            Err(error) => {
                self.status = error;
                return;
            }
        };
        let Some(source) = project["source_file"].as_str() else {
            self.status = "工程缺少源模型路径".into();
            return;
        };
        let mut source_path = PathBuf::from(source);
        if source_path.is_relative() {
            if let Some(parent) = project_path.parent() {
                source_path = parent.join(source_path);
            }
        }
        if !source_path.is_file() {
            self.status = format!("工程引用的模型文件不存在：{}", source_path.display());
            return;
        }
        self.theme = project["theme"].as_u64().unwrap_or(0).min(2) as usize;
        self.show_grid = project["show_grid"].as_bool().unwrap_or(true);
        self.walk_speed = project["walk_speed"].as_f64().unwrap_or(1800.0) as f32;
        self.display_mode = match project["display_mode"].as_str().unwrap_or("shaded_with_edges") {
            "shaded" => DisplayMode::Shaded,
            "wireframe" => DisplayMode::Wireframe,
            _ => DisplayMode::ShadedWithEdges,
        };
        self.render_dirty = true;
        self.grid_dirty = true;
        self.open_model_path(source_path);
        self.log(format!("正在恢复工程：{}", project_path.display()));
    }

    fn save_step(&mut self) {
        if let Some(path) = self.current_file.clone() {
            self.write_step(path);
        } else {
            self.save_step_as();
        }
    }

    fn save_step_as(&mut self) {
        if self.models.is_empty() {
            self.status = "没有可保存的模型".into();
            return;
        }
        let Some(path) = rfd::FileDialog::new()
            .add_filter("STEP 模型", &["step", "stp"])
            .set_file_name("model.step")
            .save_file()
        else {
            return;
        };
        self.write_step(path);
    }

    fn write_step(&mut self, path: PathBuf) {
        if self.pending_load.is_some() {
            self.status = "模型仍在加载，请等待加载完成后再保存".into();
            return;
        }
        if self.source_brep.is_none()
            && !self.models.is_empty()
            && self.models.iter().all(|model| model.solid.is_none())
        {
            self.status = "当前模型未完成内核几何恢复，不能保存；请重新打开原始 STEP 文件".into();
            return;
        }
        let source_brep = self.source_brep.clone();
        let ir_export = self.ir_document.is_some();
        let exact_geometries = self.ir_exact_geometries.iter()
            .filter_map(|exact| exact.viewport_model_index.map(|index| (index, exact)))
            .collect::<Vec<_>>();
        let geometry_solids = self.ir_solids_by_geometry.clone();
        let fallback_solids: Vec<Solid> = self.models.iter()
            .filter_map(|item| item.solid.as_ref().cloned())
            .collect();
        let result = File::create(&path)
            .map_err(|e| format!("无法创建文件：{e}"))
            .and_then(|mut file| {
                let restored = if let Some(brep) = source_brep {
                    let mut cursor = Cursor::new(brep.as_slice());
                    Solid::read_brep(&mut cursor)
                        .map_err(|e| format!("保存前恢复 BREP 失败：{e:?}"))?
                } else if ir_export {
                    let mut placed_solids = Vec::new();
                    for (_model_index, exact) in exact_geometries {
                        let Some(solids) = geometry_solids.get(&exact.geometry_id) else { continue };
                        for solid in solids {
                            placed_solids.push(place_ir_solid_for_step(solid, exact)?);
                        }
                    }
                    if placed_solids.is_empty() {
                        return Err("当前 IR 文档没有可导出的 OCCT 精确实体；不会用显示网格冒充 B-Rep。".into());
                    }
                    placed_solids
                } else {
                    fallback_solids
                };
                Solid::write_step(restored.iter(), &mut file, cadrum::Step::default())
                    .map_err(|e| format!("STEP 写入失败：{e:?}"))
            });
        match result {
            Ok(()) => {
                self.current_file = Some(path.clone());
                self.status = format!("保存成功：{}", path.display());
                self.log(self.status.clone());
            }
            Err(error) => {
                self.status = error.clone();
                self.log(error);
            }
        }
    }

    fn model_bounds(&self) -> Option<(DVec3, DVec3)> {
        let mut min = DVec3::splat(f64::INFINITY);
        let mut max = DVec3::splat(f64::NEG_INFINITY);
        for model in self.models.iter().filter(|model| model.visible) {
            min = min.min(model.bounds[0]);
            max = max.max(model.bounds[1]);
        }
        if min.is_finite() && max.is_finite() {
            Some((min, max))
        } else {
            None
        }
    }

    fn set_walk_mode(&mut self, enabled: bool) {
        if enabled && !self.require_known_ir_units("模型漫游速度控制") { return; }
        if enabled == self.walk_mode { return; }
        if enabled {
            let direction = self.camera.direction();
            let eye = self.camera.target + direction * self.camera.distance;
            self.camera.distance = 1700.0;
            self.camera.target = eye - direction * self.camera.distance;
            self.edge_selection_mode = false;
            self.face_selection_mode = false;
            self.native_selected_face_indices.clear();
            self.native_selected_face_references.clear();
            self.selected_face = None;
            self.selected_edge = None;
            self.native_selected_edge_indices.clear();
            self.native_selected_edge_references.clear();
            self.status = "模型漫游：W/S 前进后退，A/D 左右移动，Q/E 升降，鼠标左键转头".into();
            self.log("进入模型漫游模式（单位：mm）");
        } else {
            self.status = "已退出模型漫游".into();
            self.log("退出模型漫游模式");
        }
        self.walk_mode = enabled;
        self.render_dirty = true;
    }

    fn fit_all(&mut self) {
        if let Some((min, max)) = self.model_bounds() {
            self.camera.target = (min + max) * 0.5;
            self.camera.distance = (max - min).length().max(1.0) * 2.6;
        } else {
            self.camera = Camera::default();
        }
        self.grid_dirty = true;
        self.geometry_dirty = true;
        self.render_dirty = true;
    }

    fn fit_selected(&mut self) {
        let Some(index) = self.selected_model else { return; };
        let Some(item) = self.models.get(index).filter(|item| item.visible) else { return; };
        let [min, max] = item.bounds;
        self.camera.target = (min + max) * 0.5;
        self.camera.distance = (max - min).length().max(1.0) * 2.6;
        self.grid_dirty = true;
        self.geometry_dirty = true;
        self.render_dirty = true;
    }

    fn set_standard_view(&mut self, view: &str) {
        match view {
            "Top" => {
                self.camera.yaw = 0.0;
                self.camera.pitch = FRAC_PI_2 - 0.001;
            }
            "Bottom" => {
                self.camera.yaw = 0.0;
                self.camera.pitch = -FRAC_PI_2 + 0.001;
            }
            "Front" => {
                self.camera.yaw = FRAC_PI_2;
                self.camera.pitch = 0.0;
            }
            "Back" => {
                self.camera.yaw = -FRAC_PI_2;
                self.camera.pitch = 0.0;
            }
            "Left" => {
                self.camera.yaw = PI;
                self.camera.pitch = 0.0;
            }
            "Right" => {
                self.camera.yaw = 0.0;
                self.camera.pitch = 0.0;
            }
            _ => {
                self.camera.yaw = 0.78;
                self.camera.pitch = 0.55;
            }
        }
        self.render_dirty = true;
    }

    fn make_vertex(point: DVec3, color: [f32; 4]) -> GpuVertex {
        GpuVertex {
            world_position: [point.x as f32, point.y as f32, point.z as f32, 1.0],
            color,
            normal: [0.0; 4],
        }
    }

    fn make_surface_vertex(point: DVec3, color: [f32; 4], normal: DVec3) -> GpuVertex {
        GpuVertex {
            world_position: [point.x as f32, point.y as f32, point.z as f32, 1.0],
            color,
            normal: [normal.x as f32, normal.y as f32, normal.z as f32, 0.0],
        }
    }

    fn build_model_vertices(
        mesh: &Mesh,
        model_index: usize,
        selected_model: Option<usize>,
        selected_faces: &[u64],
        selected_edge: Option<usize>,
    ) -> (Vec<GpuVertex>, Vec<GpuVertex>) {
        let mut triangles = Vec::<GpuVertex>::with_capacity(mesh.indices.len());
        let mut lines = Vec::<GpuVertex>::with_capacity(mesh.edges.len().saturating_mul(2));
        // Area-weighted fallback normals keep imported curved surfaces smooth
        // when the source mesh does not provide a complete vertex-normal array.
        let mut accumulated_normals = vec![DVec3::ZERO; mesh.vertices.len()];
        for triangle in 0..(mesh.indices.len() / 3) {
            let base = triangle * 3;
            let i0 = mesh.indices[base];
            let i1 = mesh.indices[base + 1];
            let i2 = mesh.indices[base + 2];
            let weighted = (mesh.vertices[i1] - mesh.vertices[i0]).cross(mesh.vertices[i2] - mesh.vertices[i0]);
            if weighted.is_finite() && weighted.length_squared() > 1.0e-18 {
                accumulated_normals[i0] += weighted;
                accumulated_normals[i1] += weighted;
                accumulated_normals[i2] += weighted;
            }
        }
        for triangle in 0..(mesh.indices.len() / 3) {
            let i0 = mesh.indices[triangle * 3];
            let i1 = mesh.indices[triangle * 3 + 1];
            let i2 = mesh.indices[triangle * 3 + 2];
            let face_id = mesh.face_ids.get(triangle).copied().unwrap_or(0);
            let fallback_normal = (mesh.vertices[i1] - mesh.vertices[i0])
                .cross(mesh.vertices[i2] - mesh.vertices[i0])
                .normalize_or_zero();
            let mut color = mesh.colormap.get(&face_id)
                .map(|c| c.to_linear()).unwrap_or([0.78, 0.81, 0.86]);
            if selected_model == Some(model_index) && selected_faces.contains(&face_id) {
                color = [1.0, 0.58, 0.12];
            }
            let normal_at = |index: usize| {
                let supplied = (mesh.normals.len() == mesh.vertices.len())
                    .then(|| mesh.normals.get(index).copied()).flatten()
                    .filter(|normal| normal.is_finite() && normal.length_squared() > 1.0e-12);
                supplied.or_else(|| accumulated_normals.get(index).copied()
                    .filter(|normal| normal.is_finite() && normal.length_squared() > 1.0e-12))
                    .unwrap_or(fallback_normal).normalize_or_zero()
            };
            triangles.extend_from_slice(&[
                Self::make_surface_vertex(mesh.vertices[i0], [color[0], color[1], color[2], 1.0], normal_at(i0)),
                Self::make_surface_vertex(mesh.vertices[i1], [color[0], color[1], color[2], 1.0], normal_at(i1)),
                Self::make_surface_vertex(mesh.vertices[i2], [color[0], color[1], color[2], 1.0], normal_at(i2)),
            ]);
        }
        let mut previous: Option<DVec3> = None;
        let mut edge_index = 0usize;
        for point in &mesh.edges {
            if !point.is_finite() {
                previous = None;
                continue;
            }
            if let Some(last) = previous {
                let edge_color = if selected_model == Some(model_index) && selected_edge == Some(edge_index) {
                    [1.0, 0.48, 0.08, 1.0]
                } else {
                    [0.12, 0.14, 0.18, 1.0]
                };
                lines.push(Self::make_vertex(last, edge_color));
                lines.push(Self::make_vertex(*point, edge_color));
                edge_index += 1;
            }
            previous = Some(*point);
        }
        (triangles, lines)
    }

    fn update_camera_uniform(&self, aspect: f32) {
        let radius = self.model_bounds()
            .map(|(min, max)| (max - min).length() * 0.5)
            .unwrap_or(100.0)
            .max(1.0);
        let (view_projection, _) = self.camera.matrices(aspect as f64, radius);
        let columns = view_projection.to_cols_array();
        let camera_position = self.camera.target + self.camera.direction() * self.camera.distance;
        let uniform = CameraUniform {
            view_projection: std::array::from_fn(|column| {
                std::array::from_fn(|row| columns[column * 4 + row] as f32)
            }),
            camera_position: [camera_position.x as f32, camera_position.y as f32, camera_position.z as f32, 1.0],
        };
        self.gpu_queue.write_buffer(
            &self.gpu_buffers.lock().expect("GPU buffers poisoned").camera_buffer,
            0,
            bytemuck::bytes_of(&uniform),
        );
    }

    fn rebuild_gpu_scene(&mut self, rect: Rect) {
        let aspect = (rect.width() / rect.height().max(1.0)).max(0.01);
        self.update_camera_uniform(aspect);

        if !self.geometry_dirty {
            self.render_dirty = false;
            self.last_aspect = aspect;
            return;
        }

        if self.model_vertex_cache.len() != self.meshes.len() {
            self.model_vertex_cache = vec![(Vec::new(), Vec::new()); self.meshes.len()];
            self.dirty_models = vec![true; self.meshes.len()];
            self.gpu_dirty_models = vec![true; self.meshes.len()];
        }
        if self.dirty_models.len() != self.meshes.len() {
            self.dirty_models = vec![true; self.meshes.len()];
        }
        if self.gpu_dirty_models.len() != self.meshes.len() {
            self.gpu_dirty_models = vec![true; self.meshes.len()];
        }

        // Bound CPU vertex conversion per frame. Importing thousands of placed
        // meshes must not freeze the viewport while every cache is rebuilt at once.
        const VERTEX_BUILD_MODELS_PER_FRAME: usize = 256;
        const VERTEX_BUILD_TRIANGLE_BUDGET: usize = 1_000_000;
        let mut built_models = 0usize;
        let mut built_triangles = 0usize;
        let mut build_budget_exhausted = false;
        for model_index in 0..self.meshes.len() {
            if !self.dirty_models[model_index] {
                continue;
            }
            if built_models >= VERTEX_BUILD_MODELS_PER_FRAME
                || built_triangles >= VERTEX_BUILD_TRIANGLE_BUDGET
            {
                build_budget_exhausted = true;
                break;
            }
            let mesh = &self.meshes[model_index];
            let selected_face_ids = if self.is_native_model_active() {
                self.selected_model.and_then(|selected| self.models.get(selected)).and_then(|model| model.solid.as_ref())
                    .map(|solid| self.native_selected_face_indices.iter().filter_map(|index| solid.iter_face().nth(*index).map(|face| face.id())).collect::<Vec<_>>())
                    .unwrap_or_default()
            } else { self.selected_face.into_iter().collect() };
            self.model_vertex_cache[model_index] = if self.models.get(model_index).is_some_and(|model| model.visible) {
                Self::build_model_vertices(mesh, model_index, self.selected_model, &selected_face_ids, self.selected_edge)
            } else {
                (Vec::new(), Vec::new())
            };
            built_models += 1;
            built_triangles = built_triangles.saturating_add(mesh.indices.len() / 3);
            self.dirty_models[model_index] = false;
        }

        let mut grid_lines = Vec::<GpuVertex>::new();
        if self.grid_dirty && self.show_grid {
            if let Some((min, max)) = self.model_bounds() {
                let span = (max - min).length().max(10.0);
                let step = nice_grid_step(span / 12.0);
                let half = span.max(100.0);
                let z = min.z - span * 0.002;
                let start_x = (self.camera.target.x - half / 2.0) / step;
                let start_y = (self.camera.target.y - half / 2.0) / step;
                let end_x = (self.camera.target.x + half / 2.0) / step;
                let end_y = (self.camera.target.y + half / 2.0) / step;
                let x0 = start_x.floor() as i64;
                let x1 = end_x.ceil() as i64;
                let y0 = start_y.floor() as i64;
                let y1 = end_y.ceil() as i64;
                let grid_color = [0.16, 0.19, 0.23, 0.8];
                for i in x0..=x1 {
                    let x = i as f64 * step;
                    for (a, b) in [
                        (DVec3::new(x, self.camera.target.y - half, z), DVec3::new(x, self.camera.target.y + half, z)),
                    ] {
                        if let (Some(a), Some(b)) = (
                            Some(Self::make_vertex(a, grid_color)),
                            Some(Self::make_vertex(b, grid_color)),
                        ) {
                            grid_lines.push(a);
                            grid_lines.push(b);
                        }
                    }
                }
                for i in y0..=y1 {
                    let y = i as f64 * step;
                    let a = DVec3::new(self.camera.target.x - half, y, z);
                    let b = DVec3::new(self.camera.target.x + half, y, z);
                    if let (Some(a), Some(b)) = (
                        Some(Self::make_vertex(a, grid_color)),
                        Some(Self::make_vertex(b, grid_color)),
                    ) {
                        grid_lines.push(a);
                        grid_lines.push(b);
                    }
                }
                let axis_len = half;
                for (axis, color) in [
                    (DVec3::X, [0.75, 0.22, 0.20, 1.0]),
                    (DVec3::Y, [0.20, 0.72, 0.35, 1.0]),
                ] {
                    let a = self.camera.target - axis * axis_len;
                    let b = self.camera.target + axis * axis_len;
                    if let (Some(a), Some(b)) = (
                        Some(Self::make_vertex(a, color)),
                        Some(Self::make_vertex(b, color)),
                    ) {
                        grid_lines.push(a);
                        grid_lines.push(b);
                    }
                }
            }
        }

        let Ok(mut buffers) = self.gpu_buffers.lock() else {
            self.status = "GPU 缓冲区锁定失败，等待下一帧重试".into();
            self.render_dirty = true;
            return;
        };
        let grid_update = self.grid_dirty.then_some(grid_lines.as_slice());
        let uploads_remaining = buffers.update(
            &self.gpu_device,
            &self.gpu_queue,
            &self.model_vertex_cache,
            &mut self.gpu_dirty_models,
            grid_update,
        );
        // CPU dirty flags are cleared individually as each model is built.
        // Models skipped by the budget remain dirty and continue next frame.
        self.grid_dirty = false;
        self.geometry_dirty = uploads_remaining || build_budget_exhausted;
        self.render_dirty = uploads_remaining || build_budget_exhausted;
        self.last_aspect = aspect;
    }

    /// Raycasts a screen position into the scene and returns the hit point.

    fn pick_face(&self, rect: Rect, screen_pos: Pos2) -> Option<u64> {
        let model_index = self.selected_model?;
        let model = self.models.get(model_index)?;
        if !model.visible { return None; }
        let mesh = self.meshes.get(model_index)?;
        let aspect = (rect.width() / rect.height().max(1.0)).max(0.01);
        let radius = self
            .model_bounds()
            .map(|(min, max)| (max - min).length() * 0.5)
            .unwrap_or(100.0)
            .max(1.0);
        let (view_projection, _) = self.camera.matrices(aspect as f64, radius);
        let inverse = view_projection.inverse();
        let x = ((screen_pos.x - rect.left()) / rect.width()) * 2.0 - 1.0;
        let y = 1.0 - ((screen_pos.y - rect.top()) / rect.height()) * 2.0;
        let near = inverse * cadrum::glam::DVec4::new(x as f64, y as f64, 0.0, 1.0);
        let far = inverse * cadrum::glam::DVec4::new(x as f64, y as f64, 1.0, 1.0);
        let origin = near.truncate() / near.w;
        let direction = (far.truncate() / far.w - origin).normalize();
        // Reject clicks outside the selected solid's bounds before testing every
        // triangle. This makes miss-clicks on dense STEP meshes much cheaper.
        if !ray_intersects_aabb(origin, direction, model.bounds[0], model.bounds[1]) {
            return None;
        }
        let mut nearest = f64::INFINITY;
        let mut selected = None;
        for tri in 0..mesh.indices.len() / 3 {
            let a = mesh.vertices[mesh.indices[tri * 3]];
            let b = mesh.vertices[mesh.indices[tri * 3 + 1]];
            let c = mesh.vertices[mesh.indices[tri * 3 + 2]];
            if let Some(distance) = ray_triangle(origin, direction, a, b, c) {
                if distance < nearest {
                    nearest = distance;
                    selected = mesh.face_ids.get(tri).copied();
                }
            }
        }
        selected
    }

    fn pick_edge(&self, rect: Rect, screen_pos: Pos2) -> Option<usize> {
        let model_index = self.selected_model?;
        let model = self.models.get(model_index)?;
        if !model.visible { return None; }
        // Pick against the actual OCCT edge explorer, not Mesh.edges. The latter
        // is a flattened display polyline stream and cannot reliably preserve an
        // edge index when a degenerate edge has no tessellation points.
        let solid = model.solid.as_ref()?;
        let mesh = self.meshes.get(model_index)?;
        let aspect = (rect.width() / rect.height().max(1.0)).max(0.01);
        let radius = self.model_bounds()
            .map(|(min, max)| (max - min).length() * 0.5)
            .unwrap_or(100.0).max(1.0);
        let (matrix, _) = self.camera.matrices(aspect as f64, radius);
        // Compute the nearest visible surface hit at the cursor. Edges behind
        // that surface are excluded so a click cannot accidentally select the
        // back side of a solid through its front face.
        let inverse = matrix.inverse();
        let x = ((screen_pos.x - rect.left()) / rect.width()) * 2.0 - 1.0;
        let y = 1.0 - ((screen_pos.y - rect.top()) / rect.height()) * 2.0;
        let near = inverse * cadrum::glam::DVec4::new(x as f64, y as f64, 0.0, 1.0);
        let far = inverse * cadrum::glam::DVec4::new(x as f64, y as f64, 1.0, 1.0);
        let origin = near.truncate() / near.w;
        let direction = (far.truncate() / far.w - origin).normalize();
        if !ray_intersects_aabb(origin, direction, model.bounds[0], model.bounds[1]) {
            return None;
        }
        let mut nearest_surface = f64::INFINITY;
        for tri in 0..mesh.indices.len() / 3 {
            let a = mesh.vertices[mesh.indices[tri * 3]];
            let b = mesh.vertices[mesh.indices[tri * 3 + 1]];
            let c = mesh.vertices[mesh.indices[tri * 3 + 2]];
            if let Some(distance) = ray_triangle(origin, direction, a, b, c) {
                nearest_surface = nearest_surface.min(distance);
            }
        }
        let bounds_diagonal = (model.bounds[1] - model.bounds[0]).length();
        let occlusion_tolerance = (bounds_diagonal * 0.005).max(1.0e-4);
        let project = |p: DVec3| -> Option<Pos2> {
            let clip = matrix * p.extend(1.0);
            if clip.w <= 1.0e-6 { return None; }
            let ndc = clip / clip.w;
            if ndc.z < 0.0 || ndc.z > 1.0 { return None; }
            Some(Pos2::new(
                rect.left() + ((ndc.x as f32 + 1.0) * 0.5) * rect.width(),
                rect.top() + ((1.0 - ndc.y as f32) * 0.5) * rect.height(),
            ))
        };
        let tessellation = cadrum::Tessellation {
            deflection_linear: 0.0008,
            deflection_angular: 0.15,
            relative_linear: true,
        };
        let mut nearest = 9.0f32;
        let mut selected = None;
        for (edge_index, edge) in solid.iter_edge().enumerate() {
            let points = edge.approximation_segments(tessellation);
            for pair in points.windows(2) {
                let (Some(a), Some(b)) = (project(pair[0]), project(pair[1])) else { continue };
                let segment = b - a;
                let length_sq = segment.length_sq();
                let t = if length_sq > 1.0e-6 {
                    ((screen_pos - a).dot(segment) / length_sq).clamp(0.0, 1.0)
                } else { 0.0 };
                let distance = screen_pos.distance(a + segment * t);
                if distance < nearest {
                    let world_point = pair[0].lerp(pair[1], t as f64);
                    let edge_depth = (world_point - origin).dot(direction);
                    if edge_depth <= 0.0
                        || (nearest_surface.is_finite()
                            && edge_depth > nearest_surface + occlusion_tolerance)
                    {
                        continue;
                    }
                    nearest = distance;
                    selected = Some(edge_index);
                }
            }
        }
        selected
    }

    fn paint_native_edge_selection(&self, painter: &egui::Painter, rect: Rect) {
        if !self.is_native_model_active() || self.native_selected_edge_indices.is_empty() {
            return;
        }
        let Some(model_index) = self.selected_model else { return; };
        let Some(solid) = self.models.get(model_index).and_then(|model| model.solid.as_ref()) else { return; };
        let aspect = (rect.width() / rect.height().max(1.0)).max(0.01);
        let radius = self.model_bounds()
            .map(|(min, max)| (max - min).length() * 0.5)
            .unwrap_or(100.0).max(1.0);
        let (matrix, _) = self.camera.matrices(aspect as f64, radius);
        let project = |point: DVec3| -> Option<Pos2> {
            let clip = matrix * point.extend(1.0);
            if clip.w <= 1.0e-6 { return None; }
            let ndc = clip / clip.w;
            if ndc.z < 0.0 || ndc.z > 1.0 { return None; }
            Some(Pos2::new(
                rect.left() + ((ndc.x as f32 + 1.0) * 0.5) * rect.width(),
                rect.top() + ((1.0 - ndc.y as f32) * 0.5) * rect.height(),
            ))
        };
        let selected: std::collections::HashSet<usize> =
            self.native_selected_edge_indices.iter().copied().collect();
        let tessellation = cadrum::Tessellation {
            deflection_linear: 0.0008,
            deflection_angular: 0.15,
            relative_linear: true,
        };
        for (edge_index, edge) in solid.iter_edge().enumerate() {
            if !selected.contains(&edge_index) { continue; }
            let points = edge.approximation_segments(tessellation);
            for pair in points.windows(2) {
                if let (Some(a), Some(b)) = (project(pair[0]), project(pair[1])) {
                    painter.line_segment(
                        [a, b],
                        egui::Stroke::new(3.0, Color32::from_rgb(255, 151, 42)),
                    );
                }
            }
        }
    }

    fn is_native_model_active(&self) -> bool {
        let displayed_native_body = self.selected_model
            .and_then(|index| self.models.get(index))
            .is_some_and(|model| model.hierarchy_keys.iter().any(|key| key == "rai-native-document"));
        displayed_native_body
            && !self.native_modeling.document.features.is_empty()
            && self.ir_document.is_none()
            && self.source_brep.is_none()
    }

    fn draw_viewport(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.strong("三维视口");
            ui.separator();
            ui.label(format!("三角面 {} / {}", self.visible_triangles, self.total_triangles));
            if !self.native_selected_edge_references.is_empty() { ui.label(format!("原生边已选 {} 条（持久引用已捕获）", self.native_selected_edge_references.len())); }
            if !self.native_selected_face_references.is_empty() { ui.label(format!("原生开口面已选 {} 个", self.native_selected_face_references.len())); }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("清除选择").clicked() {
                    self.selected_face = None;
                    self.selected_edge = None;
                    self.native_selected_edge_indices.clear();
                    self.native_selected_edge_references.clear();
                    self.native_selected_face_indices.clear();
                    self.native_selected_face_references.clear();
                    if let Some(index) = self.selected_model { self.mark_model_dirty(index); }
                    self.geometry_dirty = true;
                    self.render_dirty = true;
                }
                if self.is_native_model_active() && ui.selectable_label(self.face_selection_mode, "面选择").clicked() {
                    self.face_selection_mode = !self.face_selection_mode; self.edge_selection_mode = false;
                    self.selected_face = None; self.selected_edge = None;
                    self.native_selected_edge_indices.clear(); self.native_selected_edge_references.clear();
                    self.native_selected_face_indices.clear(); self.native_selected_face_references.clear();
                    self.status = if self.face_selection_mode { "面选择：点击可见面添加/取消抽壳开口面".into() } else { "已退出面选择".into() };
                    if let Some(index) = self.selected_model { self.mark_model_dirty(index); }
                    self.geometry_dirty = true; self.render_dirty = true;
                }
                if ui.selectable_label(self.edge_selection_mode, "边选择").clicked() {
                    self.edge_selection_mode = !self.edge_selection_mode;
                    self.face_selection_mode = false;
                    self.native_selected_face_indices.clear(); self.native_selected_face_references.clear();
                    self.selected_face = None;
                    self.selected_edge = None;
                    self.native_selected_edge_indices.clear();
                    self.native_selected_edge_references.clear();
                    if let Some(index) = self.selected_model { self.mark_model_dirty(index); }
                    self.geometry_dirty = true;
                    self.render_dirty = true;
                }
                if self.is_native_model_active() && self.face_selection_mode {
                    ui.label("抽壳壁厚（正值外偏 / 负值内偏）");
                    ui.add(egui::DragValue::new(&mut self.native_shell_thickness).speed(0.1).range(-1.0e4..=1.0e4).suffix(" mm"));
                    if ui.add_enabled(!self.native_selected_face_references.is_empty(), egui::Button::new("执行抽壳")).clicked() { self.commit_native_shell(); }
                }
                if ui.checkbox(&mut self.show_grid, "网格").changed() {
                    self.grid_dirty = true;
                    self.geometry_dirty = true;
                    self.render_dirty = true;
                }
                if ui.small_button("定位所选").clicked() { self.fit_selected(); }
            });
        });
        ui.separator();

        let available = ui.available_size().max(Vec2::splat(80.0));
        let (rect, response) = ui.allocate_exact_size(available, Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        let viewport_fill = match self.theme {
            1 => Color32::from_rgb(15, 23, 36),
            2 => Color32::from_rgb(250, 252, 255),
            _ => Color32::from_rgb(23, 27, 33),
        };
        painter.rect_filled(rect, 2.0, viewport_fill);

        let aspect = rect.width() / rect.height().max(1.0);
        if self.render_dirty || (aspect - self.last_aspect).abs() > 0.002 {
            self.rebuild_gpu_scene(rect);
            if self.render_dirty {
                ui.ctx().request_repaint();
            }
        }

        painter.add(egui::Shape::Callback(Callback::new_paint_callback(
            rect,
            ViewportCallback {
                buffers: self.gpu_buffers.clone(),
                display_mode: self.display_mode,
            },
        )));

        // Draw the native B-Rep selection overlay after the GPU scene so the
        // highlight follows exact OCCT edge explorer identities, not mesh lines.
        self.paint_native_edge_selection(&painter, rect);

        if response.hovered() && !self.walk_mode {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y);
            if scroll.abs() > 0.0 {
                self.camera.distance = (self.camera.distance * (-scroll as f64 * 0.0015).exp())
                    .clamp(0.01, 1.0e12);
                self.render_dirty = true;
            }
        }

        if response.dragged_by(egui::PointerButton::Primary) {
            let delta = response.drag_delta();
            if self.walk_mode {
                // Keep the camera eye fixed while changing the look direction.
                let eye = self.camera.target + self.camera.direction() * self.camera.distance;
                self.camera.yaw -= delta.x as f64 * 0.004;
                self.camera.pitch = (self.camera.pitch + delta.y as f64 * 0.004).clamp(-1.48, 1.48);
                self.camera.target = eye - self.camera.direction() * self.camera.distance;
            } else {
                self.camera.yaw -= delta.x as f64 * 0.008;
                self.camera.pitch =
                    (self.camera.pitch + delta.y as f64 * 0.008).clamp(-1.565, 1.565);
            }
            self.render_dirty = true;
        }

        // First-person navigation is active only while the pointer is over the
        // viewport, preventing shortcuts from stealing input from dock panels.
        if self.walk_mode && response.hovered() {
            let (forward_key, back_key, left_key, right_key, down_key, up_key, sprint, exit_key, dt) = ui.ctx().input(|i| (
                i.key_down(egui::Key::W) || i.key_down(egui::Key::ArrowUp),
                i.key_down(egui::Key::S) || i.key_down(egui::Key::ArrowDown),
                i.key_down(egui::Key::A) || i.key_down(egui::Key::ArrowLeft),
                i.key_down(egui::Key::D) || i.key_down(egui::Key::ArrowRight),
                i.key_down(egui::Key::Q),
                i.key_down(egui::Key::E),
                i.modifiers.shift,
                i.key_pressed(egui::Key::Escape),
                i.stable_dt,
            ));
            if exit_key {
                self.set_walk_mode(false);
            }
            let direction = self.camera.direction();
            let forward = DVec3::new(-direction.x, -direction.y, 0.0).normalize_or_zero();
            let right = forward.cross(DVec3::Z).normalize_or_zero();
            let mut movement = DVec3::ZERO;
            if forward_key { movement += forward; }
            if back_key { movement -= forward; }
            if right_key { movement += right; }
            if left_key { movement -= right; }
            if up_key { movement += DVec3::Z; }
            if down_key { movement -= DVec3::Z; }
            if !exit_key && movement.length_squared() > 1.0e-12 {
                let eye = self.camera.target + direction * self.camera.distance;
                let sprint_factor = if sprint { 3.0 } else { 1.0 };
                let eye = eye + movement.normalize() * self.walk_speed as f64 * sprint_factor * (dt as f64).clamp(0.0, 0.05);
                self.camera.target = eye - direction * self.camera.distance;
                self.render_dirty = true;
            }
        }

        if !self.walk_mode && (response.dragged_by(egui::PointerButton::Secondary)
            || (response.dragged() && ui.input(|i| i.pointer.button_down(egui::PointerButton::Middle))))
        {
            let delta = response.drag_delta();
            let direction = self.camera.direction();
            let world_up = if direction.dot(DVec3::Z).abs() > 0.985 {
                DVec3::Y
            } else {
                DVec3::Z
            };
            let right = direction.cross(world_up).normalize_or_zero();
            let up = right.cross(direction).normalize_or_zero();
            let scale = self.camera.distance / rect.height().max(1.0) as f64 * 1.7;
            self.camera.target += right * (-delta.x as f64 * scale) + up * (delta.y as f64 * scale);
            self.grid_dirty = true;
            self.geometry_dirty = true;
            self.render_dirty = true;
        }

        if response.clicked_by(egui::PointerButton::Primary) && !self.walk_mode {
            if let Some(pos) = response.interact_pointer_pos() {
                if self.edge_selection_mode {
                    let hit = self.pick_edge(rect, pos);
                    self.selected_face = None;
                    if self.is_native_model_active() {
                        if let Some(edge_index) = hit {
                            if let Some(position) = self.native_selected_edge_indices.iter().position(|index| *index == edge_index) {
                                self.native_selected_edge_indices.remove(position);
                            } else {
                                self.native_selected_edge_indices.push(edge_index);
                                self.native_selected_edge_indices.sort_unstable();
                            }
                        } else {
                            self.native_selected_edge_indices.clear();
                        }
                        // Native edges are highlighted by the B-Rep overlay below;
                        // never feed their explorer index into the flattened mesh-edge renderer.
                        self.selected_edge = None;
                        self.status = if self.native_selected_edge_indices.is_empty() {
                            self.native_selected_edge_references.clear();
                            "原生边选择已清空".into()
                        } else {
                            match self.native_modeling.active_body_id().cloned()
                                .ok_or_else(|| "请先在 Body 树中激活要编辑的零件。".to_string())
                                .and_then(|body_id| self.native_modeling.capture_body_edge_references(&body_id, &self.native_selected_edge_indices)) {
                                Ok(references) => {
                                    let count = references.len();
                                    self.native_selected_edge_references = references;
                                    format!("已选择 {count} 条原生 B-Rep 边；持久拓扑引用已捕获")
                                }
                                Err(error) => {
                                    self.native_selected_edge_indices.clear();
                                    self.native_selected_edge_references.clear();
                                    format!("边选择无法建立持久引用，已清空选择：{error}")
                                }
                            }
                        };
                    } else {
                        self.selected_edge = hit;
                        self.native_selected_edge_indices.clear();
                        self.native_selected_edge_references.clear();
                        self.status = hit.map(|index| format!("已选择导入模型 B-Rep Edge #{index}"))
                            .unwrap_or_else(|| "未选中拓扑边".into());
                    }
                } else if self.face_selection_mode && self.is_native_model_active() {
                    // Solid::mesh triangle Face.id is mapped to the exact OCCT Face explorer index.
                    let hit_id = self.pick_face(rect, pos);
                    self.selected_face = hit_id; self.selected_edge = None;
                    self.native_selected_edge_indices.clear(); self.native_selected_edge_references.clear();
                    if let (Some(face_id), Some(model_index)) = (hit_id, self.selected_model) {
                        let face_index = self.models.get(model_index).and_then(|m| m.solid.as_ref())
                            .and_then(|solid| native_face_explorer_index(solid, face_id));
                        if let Some(face_index) = face_index {
                            if let Some(pos) = self.native_selected_face_indices.iter().position(|i| *i == face_index) { self.native_selected_face_indices.remove(pos); }
                            else { self.native_selected_face_indices.push(face_index); self.native_selected_face_indices.sort_unstable(); }
                            match self.native_modeling.active_body_id().cloned()
                                .ok_or_else(|| "请先在 Body 树中激活要编辑的零件。".to_string())
                                .and_then(|body_id| self.native_modeling.capture_body_face_references(&body_id, &self.native_selected_face_indices)) {
                                Ok(refs) => { self.native_selected_face_references = refs; self.status = format!("已选 {} 个 OCCT 面，持久引用已捕获", self.native_selected_face_references.len()); }
                                Err(error) => { self.native_selected_face_indices.clear(); self.native_selected_face_references.clear(); self.status = format!("面引用不唯一或已失效，已清空：{error}"); }
                            }
                        } else { self.native_selected_face_indices.clear(); self.native_selected_face_references.clear(); self.status = "网格 Face.id 无法映射到当前 OCCT Face，拒绝选择".into(); }
                    } else { self.native_selected_face_indices.clear(); self.native_selected_face_references.clear(); self.status = "未命中可见实体面".into(); }

                    self.selected_edge = None;
                    self.native_selected_edge_indices.clear();
                    self.native_selected_edge_references.clear();
                } else {
                    self.selected_face = self.pick_face(rect, pos);
                    self.selected_edge = None;
                    self.native_selected_edge_indices.clear();
                    self.native_selected_edge_references.clear();
                    self.native_selected_face_indices.clear();
                    self.native_selected_face_references.clear();
                    self.status = self.selected_face.map(|face| format!("已选择 Face #{face}"))
                        .unwrap_or_else(|| "未选中拓扑面".into());
                }
                if let Some(index) = self.selected_model { self.mark_model_dirty(index); }
                self.geometry_dirty = true;
                self.render_dirty = true;
            }
        }

        if self.models.is_empty() {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                "点击「打开模型」载入模型",
                egui::FontId::proportional(18.0),
                Color32::from_rgb(190, 198, 210),
            );
            painter.text(
                rect.center() + Vec2::new(0.0, 25.0),
                egui::Align2::CENTER_CENTER,
                "左键拖动旋转  ·  滚轮缩放  ·  右键平移",
                egui::FontId::proportional(13.0),
                Color32::from_rgb(125, 137, 154),
            );
        }
        // Full interactive CAD ViewCube: six faces, twelve edges and eight corners.
        // The cube is projected using the current camera basis so its orientation
        // always reflects the model view.
        egui::Area::new(egui::Id::unique("rai_view_cube"))
            .fixed_pos(rect.right_bottom() + Vec2::new(-132.0, -164.0))
            .order(egui::Order::Foreground)
            .show(ui.ctx(), |ui| {
                let cube_size = Vec2::new(116.0, 142.0);
                let (cube_rect, response) = ui.allocate_exact_size(cube_size, Sense::click_and_drag());
                let painter = ui.painter_at(cube_rect);
                let center = Pos2::new(cube_rect.center().x, cube_rect.top() + 58.0);
                let yaw = self.camera.yaw;
                let pitch = self.camera.pitch;
                let camera_dir = DVec3::new(pitch.cos() * yaw.cos(), pitch.cos() * yaw.sin(), pitch.sin()).normalize();
                let right = DVec3::new(-yaw.sin(), yaw.cos(), 0.0).normalize();
                let camera_up = right.cross(-camera_dir).normalize();
                let vertices = [
                    DVec3::new(-1.0,-1.0,-1.0), DVec3::new(1.0,-1.0,-1.0),
                    DVec3::new(1.0,1.0,-1.0), DVec3::new(-1.0,1.0,-1.0),
                    DVec3::new(-1.0,-1.0,1.0), DVec3::new(1.0,-1.0,1.0),
                    DVec3::new(1.0,1.0,1.0), DVec3::new(-1.0,1.0,1.0),
                ];
                let faces: [([usize; 4], DVec3, &str); 6] = [
                    ([1,2,6,5], DVec3::X, "+X"),
                    ([0,4,7,3], DVec3::NEG_X, "-X"),
                    ([3,7,6,2], DVec3::Y, "+Y"),
                    ([0,1,5,4], DVec3::NEG_Y, "-Y"),
                    ([4,5,6,7], DVec3::Z, "+Z"),
                    ([0,3,2,1], DVec3::NEG_Z, "-Z"),
                ];
                let project = |v: DVec3| -> Pos2 {
                    let scale = 31.0;
                    Pos2::new(
                        center.x + (v.dot(right) * scale) as f32,
                        center.y - (v.dot(camera_up) * scale) as f32,
                    )
                };
                let screen_vertices: Vec<Pos2> = vertices.iter().copied().map(project).collect();
                let mut visible_faces: Vec<(f64, usize, Vec<Pos2>)> = faces.iter().enumerate()
                    .filter_map(|(index, (ids, normal, _))| {
                        let facing = normal.dot(camera_dir);
                        (facing > 0.015).then(|| {
                            let depth = ids.iter().map(|i| vertices[*i].dot(camera_dir)).sum::<f64>() / 4.0;
                            (depth, index, ids.iter().map(|i| screen_vertices[*i]).collect())
                        })
                    }).collect();
                visible_faces.sort_by(|a,b| a.0.total_cmp(&b.0));
                for (_, face_index, polygon) in &visible_faces {
                    let (_, _, label) = faces[*face_index];
                    let fill = match label {
                        "+Z" => Color32::from_rgb(105, 139, 177),
                        "-Z" => Color32::from_rgb(62, 78, 96),
                        "+X" | "-X" => Color32::from_rgb(69, 105, 143),
                        _ => Color32::from_rgb(82, 119, 155),
                    };
                    painter.add(egui::Shape::convex_polygon(
                        polygon.clone(), fill,
                        egui::Stroke::new(1.4, Color32::from_rgb(205, 220, 235)),
                    ));
                    let label_center = polygon.iter().fold(Vec2::ZERO, |sum,p| sum + p.to_vec2()) / 4.0;
                    painter.text(
                        Pos2::new(label_center.x, label_center.y), egui::Align2::CENTER_CENTER,
                        label, egui::FontId::proportional(10.0), Color32::WHITE,
                    );
                }
                let edges: [(usize,usize);12] = [
                    (0,1),(1,2),(2,3),(3,0),(4,5),(5,6),(6,7),(7,4),
                    (0,4),(1,5),(2,6),(3,7),
                ];
                for (a,b) in edges {
                    let midpoint = (vertices[a] + vertices[b]) * 0.5;
                    let edge_axis = (vertices[b] - vertices[a]).normalize();
                    let adjacent_visible = faces.iter().any(|(ids, normal, _)| {
                        ids.contains(&a) && ids.contains(&b) && normal.dot(camera_dir) > 0.015
                    });
                    if adjacent_visible {
                        painter.line_segment(
                            [screen_vertices[a], screen_vertices[b]],
                            egui::Stroke::new(2.0, Color32::from_rgb(224, 233, 243)),
                        );
                    } else {
                        painter.line_segment(
                            [screen_vertices[a], screen_vertices[b]],
                            egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(140,155,172,90)),
                        );
                    }
                    let _ = (midpoint, edge_axis);
                }
                for (index, point) in screen_vertices.iter().enumerate() {
                    painter.circle_filled(*point, 3.0, Color32::from_rgb(224, 234, 245));
                    let _ = index;
                }

                // Home remains a separate icon button beneath the cube.
                let home_rect = Rect::from_min_size(
                    Pos2::new(cube_rect.center().x - 15.0, cube_rect.bottom() - 27.0),
                    Vec2::new(30.0, 25.0),
                );
                painter.rect_filled(home_rect, 5.0, Color32::from_rgb(38, 48, 62));
                painter.rect_stroke(home_rect, 5.0, egui::Stroke::new(1.0, Color32::from_rgb(111,135,161)), egui::StrokeKind::Inside);
                painter.text(home_rect.center(), egui::Align2::CENTER_CENTER, "⌂", egui::FontId::proportional(19.0), Color32::WHITE);
                let home_response = ui.interact(home_rect, egui::Id::unique("view_cube_home"), Sense::click());
                if home_response.clicked() { self.fit_all(); }

                if response.dragged() {
                    // egui's drag_motion is the per-frame delta; drag_delta is cumulative
                    // and would accelerate the camera on every frame of a long drag.
                    let delta = response.drag_motion();
                    self.camera.yaw = (self.camera.yaw - delta.x as f64 * 0.012).rem_euclid(2.0 * PI);
                    self.camera.pitch = (self.camera.pitch + delta.y as f64 * 0.012).clamp(-FRAC_PI_2 + 0.015, FRAC_PI_2 - 0.015);
                    self.render_dirty = true;
                } else if response.clicked() {
                    if let Some(pointer) = response.interact_pointer_pos() {
                        let distance = |a: Pos2, b: Pos2| (a - b).length();
                        let mut picked_direction: Option<DVec3> = None;
                        // Corner hit has priority over edge, then face.
                        if let Some((index, _)) = screen_vertices.iter().enumerate()
                            .map(|(i,p)| (i, distance(*p, pointer)))
                            .filter(|(_,d)| *d < 9.0)
                            .min_by(|a,b| a.1.total_cmp(&b.1)) {
                            picked_direction = Some(vertices[index].normalize());
                        }
                        if picked_direction.is_none() {
                            let mut nearest: Option<(f32,DVec3)> = None;
                            for (a,b) in edges {
                                let pa = screen_vertices[a];
                                let pb = screen_vertices[b];
                                let segment = pb - pa;
                                let t = ((pointer-pa).dot(segment) / segment.length_sq().max(0.001)).clamp(0.0,1.0);
                                let d = distance(pointer, pa + segment*t);
                                if d < 7.0 && nearest.as_ref().is_none_or(|(best,_)| d < *best) {
                                    let midpoint = (vertices[a] + vertices[b]) * 0.5;
                                    nearest = Some((d, midpoint.normalize()));
                                }
                            }
                            picked_direction = nearest.map(|(_,direction)| direction);
                        }
                        if picked_direction.is_none() {
                            for (face_index, (_, normal, _)) in faces.iter().enumerate() {
                                if let Some((_, _, polygon)) = visible_faces.iter().find(|(_,i,_)| *i == face_index) {
                                    let mut inside = false;
                                    let mut j = polygon.len()-1;
                                    for i in 0..polygon.len() {
                                        let pi = polygon[i];
                                        let pj = polygon[j];
                                        if ((pi.y > pointer.y) != (pj.y > pointer.y))
                                            && pointer.x < (pj.x-pi.x)*(pointer.y-pi.y)/(pj.y-pi.y) + pi.x {
                                            inside = !inside;
                                        }
                                        j = i;
                                    }
                                    if inside { picked_direction = Some(*normal); break; }
                                }
                            }
                        }
                        if let Some(direction) = picked_direction {
                            self.camera.yaw = direction.y.atan2(direction.x);
                            self.camera.pitch = direction.z.clamp(-1.0,1.0).asin();
                            self.render_dirty = true;
                        }
                    }
                }
            });
        if self.walk_mode {
            painter.rect_filled(
                Rect::from_min_size(rect.left_bottom() + Vec2::new(10.0, -54.0), Vec2::new(470.0, 42.0)),
                6.0,
                Color32::from_rgba_unmultiplied(18, 24, 32, 225),
            );
            painter.text(
                rect.left_bottom() + Vec2::new(20.0, -45.0),
                egui::Align2::LEFT_TOP,
                format!("漫游中  W/S 前后  A/D 平移  Q/E 升降  Shift 加速  Esc 退出  速度 {:.0} mm/s", self.walk_speed),
                egui::FontId::proportional(12.0),
                Color32::from_rgb(232, 207, 151),
            );
        } else {
            painter.text(
                rect.left_top() + Vec2::new(12.0, 10.0),
                egui::Align2::LEFT_TOP,
                "LMB: Orbit   RMB/MMB: Pan   Wheel: Zoom",
                egui::FontId::monospace(11.0),
                Color32::from_gray(145),
            );
        }
    }

    fn draw_properties(&self, ui: &mut egui::Ui) {
        if let Some(index) = self.selected_model.filter(|i| *i < self.models.len()) {
            let item = &self.models[index];
            ui.add(egui::Label::new(egui::RichText::new(&item.name).strong()).truncate())
                .on_hover_text(&item.name);
            let hierarchy = item.hierarchy.join("  /  ");
            ui.label(egui::RichText::new("实例路径").weak().size(10.0));
            ui.label(egui::RichText::new(&hierarchy).size(11.0))
                .on_hover_text(&hierarchy);
            if let Some(document) = self.ir_document.as_deref() {
                ui.label(egui::RichText::new(format!(
                    "cad-IR：{:?}  |  源单位：{:?}  |  场景单位：{}",
                    document.source.format,
                    document.units,
                    if document.units.convert_length(1.0, UnitSystem::Millimeter).is_some() { "mm" } else { "未知" }
                )).weak().size(10.0));

                if let Some(identity) = self.ir_model_refs.get(index) {
                    match identity {
                        ConsumedModelRef::Node { node_id, definition_node_id, .. } => {
                            if let Some(node) = document.nodes.get(node_id) {
                                if !node.properties.is_empty() {
                                    ui.separator();
                                    ui.strong("IR 实例节点属性");
                                    for property in &node.properties {
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(egui::RichText::new(&property.name).weak());
                                            ui.label(format_ir_property_value(&property.value));
                                        });
                                    }
                                }
                            }
                            if let Some(definition_id) = definition_node_id {
                                if let Some(definition) = document.nodes.get(definition_id) {
                                    if !definition.properties.is_empty() {
                                        ui.separator();
                                        ui.strong("IR 共享定义属性");
                                        for property in &definition.properties {
                                            ui.horizontal_wrapped(|ui| {
                                                ui.label(egui::RichText::new(&property.name).weak());
                                                ui.label(format_ir_property_value(&property.value));
                                            });
                                        }
                                    }
                                }
                            }
                        }
                        ConsumedModelRef::Occurrence { occurrence_id, definition_id, .. } => {
                            if let Some(definition) = document.product_definitions.iter()
                                .find(|definition| definition.id == *definition_id)
                            {
                                if let Some(part_number) = &definition.part_number {
                                    ui.label(format!("零件编号：{part_number}"));
                                }
                                if let Some(description) = &definition.description {
                                    ui.label(format!("定义说明：{description}"));
                                }
                            }
                            if let Some(properties) = document.occurrence_effective_properties(*occurrence_id) {
                                if !properties.is_empty() {
                                    ui.separator();
                                    ui.strong("IR 实例属性");
                                    for property in properties.values() {
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(egui::RichText::new(&property.name).weak());
                                            ui.label(format_ir_property_value(&property.value));
                                        });
                                    }
                                }
                            }
                        }
                    }

                    let geometry_id = match identity {
                        ConsumedModelRef::Node { geometry_id, .. }
                        | ConsumedModelRef::Occurrence { geometry_id, .. } => *geometry_id,
                    };
                    if let Some(geometry) = document.geometries.get(&geometry_id) {
                        if !geometry.properties.is_empty() {
                            ui.separator();
                            ui.strong("IR 几何属性");
                            for property in &geometry.properties {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(egui::RichText::new(&property.name).weak());
                                    ui.label(format_ir_property_value(&property.value));
                                });
                            }
                        }
                    }
                }
            }
            ui.separator();
            let [min, max] = item.bounds;
            let size = max - min;
            let center = (min + max) * 0.5;
            let topology_kind = if item.solid.is_some() { "OCCT B-Rep" } else { "Mesh" };
            egui::Grid::new("property_grid")
                .num_columns(2)
                .striped(true)
                .show(ui, |ui| {
                    ui.label("拓扑类型"); ui.label(topology_kind); ui.end_row();
                    ui.label("体积"); ui.label(format!("{:.3}", item.volume)); ui.end_row();
                    ui.label("表面积"); ui.label(format!("{:.3}", item.area)); ui.end_row();
                    ui.label("尺寸 X"); ui.label(format!("{:.3}", size.x)); ui.end_row();
                    ui.label("尺寸 Y"); ui.label(format!("{:.3}", size.y)); ui.end_row();
                    ui.label("尺寸 Z"); ui.label(format!("{:.3}", size.z)); ui.end_row();
                    ui.label("中心 X"); ui.label(format!("{:.3}", center.x)); ui.end_row();
                    ui.label("中心 Y"); ui.label(format!("{:.3}", center.y)); ui.end_row();
                    ui.label("中心 Z"); ui.label(format!("{:.3}", center.z)); ui.end_row();
                    ui.label("包围盒 X"); ui.label(format!("{:.3} ～ {:.3}", min.x, max.x)); ui.end_row();
                    ui.label("包围盒 Y"); ui.label(format!("{:.3} ～ {:.3}", min.y, max.y)); ui.end_row();
                    ui.label("包围盒 Z"); ui.label(format!("{:.3} ～ {:.3}", min.z, max.z)); ui.end_row();
                });
            if let Some(edge_id) = self.selected_edge {
                ui.separator();
                ui.strong("拓扑边选择");
                ui.label(format!("Edge segment: #{edge_id}"));
                ui.label("已高亮所选网格边段");
            }
            if let Some(face_id) = self.selected_face {
                ui.separator();
                ui.strong("拓扑面选择");
                ui.label(format!("Face ID: {face_id}"));
                if let Some(face) = self.face_details_by_model.get(index).and_then(|faces| faces.get(&face_id)) {
                    if face.ambiguous {
                        ui.label("该 Face ID 在多个 Solid 中重复；当前网格 ID 无法唯一反查 OCCT 面，已隐藏可能错误的面积/中心信息");
                    } else {
                        ui.label(format!("面积: {:.3}", face.area));
                        ui.label(format!("中心: {:.3}, {:.3}, {:.3}", face.center.x, face.center.y, face.center.z));
                    }
                }
            }
        } else {
            ui.label("请选择模型树中的实体");
        }
    }
}

fn format_ir_property_value(value: &PropertyValue) -> String {
    match value {
        PropertyValue::String(value) => value.clone(),
        PropertyValue::Integer(value) => value.to_string(),
        PropertyValue::Unsigned(value) => value.to_string(),
        PropertyValue::Float(value) => format!("{value}"),
        PropertyValue::Boolean(value) => value.to_string(),
        PropertyValue::Vector3(value) => format!("{:.6}, {:.6}, {:.6}", value[0], value[1], value[2]),
        PropertyValue::Color(value) => format!(
            "RGBA({:.3}, {:.3}, {:.3}, {:.3})", value[0], value[1], value[2], value[3]
        ),
        PropertyValue::Strings(values) => values.join(", "),
        PropertyValue::Null => "—".into(),
    }
}

fn section_header(ui: &mut egui::Ui, title: &str, trailing: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(ui.visuals().faint_bg_color)
        .inner_margin(egui::Margin { left: 8, right: 8, top: 6, bottom: 6 })
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("▏").strong().color(Color32::from_rgb(222, 177, 86)));
                ui.label(egui::RichText::new(title).strong().size(13.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), trailing);
            });
        });
}

fn apply_cad_theme(ctx: &egui::Context, theme: usize) {
    let mut visuals = if theme == 2 { egui::Visuals::light() } else { egui::Visuals::dark() };
    // Pin the egui theme mode instead of following the OS preference: the
    // dark-industrial default must apply to panels too, not just the wgpu
    // viewport (the bug where the viewport came up dark but every panel
    // stayed white because egui was still on its Light theme slot).
    ctx.set_theme(if theme == 2 { egui::Theme::Light } else { egui::Theme::Dark });
    match theme {
        1 => {
            // Deep navy / blue-gray CAD workspace.
            visuals.panel_fill = Color32::from_rgb(20, 29, 43);
            visuals.window_fill = Color32::from_rgb(25, 37, 54);
            visuals.extreme_bg_color = Color32::from_rgb(12, 19, 31);
            visuals.faint_bg_color = Color32::from_rgb(31, 47, 67);
            visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(24, 36, 52);
            visuals.widgets.noninteractive.fg_stroke.color = Color32::from_rgb(211, 222, 237);
            visuals.widgets.inactive.bg_fill = Color32::from_rgb(34, 51, 72);
            visuals.widgets.inactive.fg_stroke.color = Color32::from_rgb(196, 211, 231);
            visuals.widgets.hovered.bg_fill = Color32::from_rgb(46, 70, 98);
            visuals.widgets.active.bg_fill = Color32::from_rgb(45, 91, 135);
            visuals.selection.bg_fill = Color32::from_rgb(38, 91, 145);
            visuals.selection.stroke.color = Color32::from_rgb(125, 190, 244);
            visuals.window_stroke.color = Color32::from_rgb(54, 76, 103);
        }
        2 => {
            // Neutral engineering light theme.
            visuals.panel_fill = Color32::from_rgb(235, 239, 244);
            visuals.window_fill = Color32::from_rgb(250, 251, 253);
            visuals.extreme_bg_color = Color32::from_rgb(255, 255, 255);
            visuals.faint_bg_color = Color32::from_rgb(225, 231, 238);
            visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(242, 245, 249);
            visuals.widgets.noninteractive.fg_stroke.color = Color32::from_rgb(45, 56, 70);
            visuals.widgets.inactive.bg_fill = Color32::from_rgb(231, 236, 243);
            visuals.widgets.inactive.fg_stroke.color = Color32::from_rgb(48, 61, 78);
            visuals.widgets.hovered.bg_fill = Color32::from_rgb(215, 228, 243);
            visuals.widgets.active.bg_fill = Color32::from_rgb(192, 215, 241);
            visuals.selection.bg_fill = Color32::from_rgb(190, 216, 245);
            visuals.selection.stroke.color = Color32::from_rgb(52, 112, 178);
            visuals.window_stroke.color = Color32::from_rgb(190, 199, 210);
        }
        _ => {
            // SolidCraft-inspired industrial graphite theme.
            visuals.panel_fill = Color32::from_rgb(23, 27, 34);
            visuals.window_fill = Color32::from_rgb(28, 33, 41);
            visuals.extreme_bg_color = Color32::from_rgb(17, 20, 26);
            visuals.faint_bg_color = Color32::from_rgb(34, 40, 49);
            visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(27, 32, 40);
            visuals.widgets.noninteractive.fg_stroke.color = Color32::from_rgb(205, 212, 222);
            visuals.widgets.inactive.bg_fill = Color32::from_rgb(35, 42, 52);
            visuals.widgets.inactive.fg_stroke.color = Color32::from_rgb(190, 199, 212);
            visuals.widgets.hovered.bg_fill = Color32::from_rgb(48, 59, 73);
            visuals.widgets.active.bg_fill = Color32::from_rgb(56, 76, 98);
            visuals.selection.bg_fill = Color32::from_rgb(54, 83, 116);
            visuals.selection.stroke.color = Color32::from_rgb(132, 177, 224);
            visuals.window_stroke.color = Color32::from_rgb(53, 62, 75);
        }
    }
    ctx.set_visuals(visuals);
    for theme in [egui::Theme::Light, egui::Theme::Dark] {        ctx.style_mut_of(theme, |style| {
            style.spacing.item_spacing = Vec2::new(7.0, 5.0);
            style.spacing.button_padding = Vec2::new(9.0, 5.0);
        });
    }
}

/// A SolidCraft-style ribbon group: one row of large icon buttons (at most four
/// visible), no group background so the strip shares the UI color, and the
/// caption pinned at the bottom. The strip height is uniform and content stays
/// compact so the viewport retains the available workspace area.
///
/// Every ribbon page must be composed from these groups. Mixing bare sliders or
/// checkboxes directly into the page-level `ui.horizontal` lets their intrinsic
/// width push the following buttons far to the right.
const RIBBON_GROUP_H: f32 = 96.0;
const RIBBON_BUTTON_SIZE: [f32; 2] = [78.0, 56.0];

/// Which part of a ribbon group is being rendered: the always-visible button
/// row, or the overflow dropdown that opens from the group caption.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RibbonSection {
    Main,
    More,
}

fn ribbon_group(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    let mut add = Some(add);
    ribbon_group_impl(ui, title, false, &mut |ui, section| match section {
        RibbonSection::Main => {
            if let Some(add) = add.take() {
                add(ui);
            }
        }
        RibbonSection::More => {}
    });
}

/// A ribbon group whose extra commands overflow into a dropdown that opens
/// when the caption is clicked (SolidCraft behaviour: at most four buttons in
/// the row, everything else behind the group name). One closure receives both
/// sections so `self` is only borrowed once: `|ui, section| match section`.
fn ribbon_group_more(
    ui: &mut egui::Ui,
    title: &str,
    add: impl FnMut(&mut egui::Ui, RibbonSection),
) {
    let mut add = add;
    ribbon_group_impl(ui, title, true, &mut add);
}

fn ribbon_group_impl(
    ui: &mut egui::Ui,
    title: &str,
    has_more: bool,
    add: &mut dyn FnMut(&mut egui::Ui, RibbonSection),
) {
    ui.allocate_ui(egui::Vec2::new(0.0, RIBBON_GROUP_H), |ui| {
        ui.set_min_height(RIBBON_GROUP_H);
        ui.set_min_width(0.0);
        ui.spacing_mut().item_spacing = egui::vec2(4.0, 2.0);
        ui.vertical(|ui| {
            add(ui, RibbonSection::Main);
            // Caption row: pinned to the bottom. Groups with overflow commands
            // render the caption as a dropdown button.
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                if has_more {
                    ui.menu_button(
                        egui::RichText::new(format!("{title} ⌄")).size(10.5).weak(),
                        |ui| {
                            ui.spacing_mut().item_spacing = egui::vec2(2.0, 3.0);
                            add(ui, RibbonSection::More);
                        },
                    );
                } else {
                    ui.label(egui::RichText::new(title).size(10.5).weak());
                }
            });
        });
    });
}

/// A flat ribbon button: transparent background, subtle hover/press feedback,
/// and a large icon line above a small caption line (icon\ntext). Single-line
/// labels render as one centred text. The size is uniform (SolidCraft metric).
fn ribbon_button(ui: &mut egui::Ui, label: &str, tip: &str) -> bool {
    let size = RIBBON_BUTTON_SIZE;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(size[0], size[1]), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let visuals = ui.style().interact(&response);
        if response.is_pointer_button_down_on() {
            ui.painter().rect_filled(rect, 4.0, visuals.bg_fill);
        } else if response.hovered() {
            ui.painter().rect_filled(rect, 4.0, visuals.weak_bg_fill);
        }
        let (icon, text) = match label.split_once('\n') {
            Some((icon, text)) => (icon, text),
            None => ("", label),
        };
        let text_color = visuals.text_color();
        if !icon.is_empty() {
            ui.painter().text(
                egui::pos2(rect.center().x, rect.top() + rect.height() * 0.36),
                egui::Align2::CENTER_CENTER, icon,
                egui::FontId::proportional(22.0), text_color,
            );
            if !text.is_empty() {
                ui.painter().text(
                    egui::pos2(rect.center().x, rect.bottom() - 11.0),
                    egui::Align2::CENTER_CENTER, text,
                    egui::FontId::proportional(11.0), text_color,
                );
            }
        } else {
            ui.painter().text(
                rect.center(), egui::Align2::CENTER_CENTER, text,
                egui::FontId::proportional(12.5), text_color,
            );
        }
    }
    response.on_hover_text(tip).clicked()
}

impl RaiApp {
    fn accept_agent_modeling_plan(&mut self, plan: ai::FeaturePlan) {
        let purpose = plan.request.source_text.clone();
        let envelope = match &plan.request.intent {
            ai::ModelingIntent::RectangularExtrusion { width_mm, height_mm, depth_mm }
            | ai::ModelingIntent::RectangularExtrusionWithThroughAllPocket { width_mm, height_mm, depth_mm, .. }
            | ai::ModelingIntent::RectangularExtrusionWithCircularPocket { width_mm, height_mm, depth_mm, .. }
            | ai::ModelingIntent::RectangularExtrusionWithMultiplePockets { width_mm, height_mm, depth_mm, .. }
            | ai::ModelingIntent::RectangularExtrusionWithRectangularPocket { width_mm, height_mm, depth_mm, .. }
            | ai::ModelingIntent::RectangularExtrusionWithCounterborePocket { width_mm, height_mm, depth_mm, .. }
            | ai::ModelingIntent::RectangularExtrusionWithSlotPocket { width_mm, height_mm, depth_mm, .. }
            | ai::ModelingIntent::RectangularExtrusionWithBooleanTool { width_mm, height_mm, depth_mm, .. } =>
                Some(ai::Envelope { x: *width_mm, y: *height_mm, z: *depth_mm, unit: ai::RequirementUnit::Millimeter }),
            ai::ModelingIntent::CircularExtrusion { radius_mm, depth_mm } =>
                Some(ai::Envelope { x: radius_mm * 2.0, y: radius_mm * 2.0, z: *depth_mm, unit: ai::RequirementUnit::Millimeter }),
            ai::ModelingIntent::LoftedRectangularSections { sections, .. } if !sections.is_empty() => {
                let max_x = sections.iter().map(|section| section.width_mm).fold(0.0_f64, f64::max);
                let max_y = sections.iter().map(|section| section.height_mm).fold(0.0_f64, f64::max);
                let min_z = sections.iter().map(|section| section.z_mm).fold(f64::INFINITY, f64::min);
                let max_z = sections.iter().map(|section| section.z_mm).fold(f64::NEG_INFINITY, f64::max);
                Some(ai::Envelope { x: max_x, y: max_y, z: max_z - min_z, unit: ai::RequirementUnit::Millimeter })
            }
            _ => None,
        };
        let id = format!("design-{}", std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
        let requirements = ai::EngineeringRequirements {
            purpose,
            envelope,
            acceptance_criteria: vec![
                "OCCT B-Rep 必须有效且实体体积为正数".into(),
                "最终几何必须通过隔离预览并与用户确认的原生命令计划一致".into(),
            ],
            ..Default::default()
        };
        let mut session = ai::DesignSession::new(id, "AI 机械设计".into(), requirements);
        match session.submit_for_review() {
            Ok(()) => self.design_session_error = Some("AI 已生成原生 Feature 计划并提交工程评审；请先批准设计要求，再检查预览并应用。".into()),
            Err(errors) => self.design_session_error = Some(errors.join("；")),
        }
        if let Err(error) = self.design_session_store.save_snapshot(&session) {
            self.design_session_error = Some(format!("设计会话已创建，但自动保存失败：{error}"));
        }
        self.design_session = Some(session);
        self.ai_plan = Some(plan);
        self.agent_plan_active = true;
        self.ai_plan_error = None;
        self.ai_preview = None;
        self.agent_response = "已生成 RAi 原生建模计划。计划尚未修改当前文档；请检查 Feature 步骤、批准工程要求，再执行隔离预览。".into();
        self.agent_status = Some("原生 Feature 计划已生成；等待用户工程审批与隔离预览。".into());
        self.log("AI Agent 已生成原生 Feature 计划；未提交几何。");
    }

    fn start_agent_provider_request(&mut self, messages: Vec<serde_json::Value>) {
        if self.agent_provider_busy { return; }
        let (sender, receiver) = mpsc::channel();
        self.agent_provider_rx = Some(receiver);
        self.agent_provider_busy = true;
        self.agent_status = Some("正在请求模型…".into());
        thread::spawn(move || {
            let result = ai::OpenAiCompatibleConfig::from_env()
                .and_then(ai::OpenAiCompatibleClient::new)
                .and_then(|client| client.complete(&messages));
            let _ = sender.send(result);
        });
    }

    fn start_agent_from_prompt(&mut self) {
        if self.agent_provider_busy || self.agent_proposal.is_some() || self.agent_sketch_proposal.is_some() || self.agent_sketch_geometry_proposal.is_some() || self.agent_sketch_creation_proposal.is_some() || self.agent_sketch_solid_proposal.is_some() || self.agent_plan_active { return; }
        let prompt = self.ai_prompt.trim().to_string();
        if prompt.is_empty() {
            self.agent_error = Some("先输入机械设计需求，再发送给模型。".into());
            return;
        }
        let snapshot = match ai::NativeCadContextSnapshot::capture(&self.native_modeling) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.agent_error = Some(format!("无法读取当前原生模型上下文：{error}"));
                return;
            }
        };
        let brief = ai::NativeAgentBrief::from_snapshot(&snapshot);
        self.agent_messages = vec![
            serde_json::json!({
                "role": "system",
                "content": "你是 RAi 原生机械 CAD 设计 Agent。必须以当前 RAi 原生文档和 Feature Tree 为事实来源；OCCT 是唯一几何内核。先检查模型再提出有依据的参数修改。尺寸必须有明确单位，不得猜测。只能调用提供的原生 CAD 工具；不得声称未执行的修改已经完成。修改工具只创建待审批提案，必须等待用户在 RAi 界面明确批准。用户要求新建几何时，使用 propose_native_modeling_plan，request_text 必须严格遵循 RAi 中文语法并为每个尺寸显式写 mm/cm/m，例如“长方体 宽=80mm 高=60mm 深=20mm”或“长方体 宽=80mm 高=60mm 深=20mm 贯穿孔 半径=5mm”；支持圆柱、矩形拉伸、Pocket/孔、阵列、沉孔、长圆孔、Boolean、Loft 等解析器已支持的意图。不要编造解析器不支持的命令；不确定时先问用户。该工具只生成经过依赖图校验的计划，不会建模。用户要求修改已有参数时才用 propose_feature_parameter_batch；用户要求在 Body 上创建新草图时使用 propose_create_sketch，必须引用 inspect_native_model 返回的真实 body_id，并提供唯一 feature_id、基准面和 mm 几何；可使用已有 Datum Plane ID，格式为 datum:<id>。先检查真实构造平面，不得编造 ID。用户要求向现有草图添加几何时使用 propose_sketch_geometry，必须引用真实 Sketch feature_id；坐标/半径使用 mm。用户要求约束现有草图时使用 propose_sketch_constraint，只能引用真实 entity ID。用户要求对实体边倒圆/倒角或抽壳时使用 propose_topology_modifier：先 inspect_native_model，从同一 Body 当前 Tip 选择真实 FACE_REF/EDGE_REF persistent_name，source_feature_id 必须匹配该 Tip；fillet/chamfer 使用 Edge Token，shell 使用 Face Token；value_mm 使用 mm。每次修改后重新 inspect，禁止复用旧 revision 的 Token。inspect_native_model 上下文中的 FACE_REF/EDGE_REF 是绑定到 Body 当前 Tip 的持久拓扑引用；涉及 Shell/Fillet/Chamfer/终止面时，只能使用上下文中完整提供的 token 和对应 source_feature，绝不使用临时面序号、自己拼接 token 或猜测拓扑。若出现 TOPOLOGY_TRUNCATED，未列出的面/边不可选；当前工具没有提供对未列出拓扑的直接索引能力，必须让用户在视口中明确选择目标后再由应用捕获引用，不得臆造 token。拓扑引用与当前文档 revision 绑定；任何模型修改后必须重新 inspect，不得沿用旧 token。用户要求将已有 Sketch 变成实体时使用 propose_sketch_solid_feature：先 inspect，引用同一 Body 的真实 Sketch Feature ID；Extrude/Pocket 的 value 为 mm，Revolve 的 value 为度并给出世界轴和草图局部轴；Pocket 指定 blind 或 through_all。"
            }),
            serde_json::json!({
                "role": "user",
                "content": format!("当前原生模型上下文：\n{}\n\n用户需求：\n{}", brief.prompt_context, prompt)
            }),
        ];
        self.agent_response.clear();
        self.agent_error = None;
        self.agent_status = Some("已捕获当前 Feature Tree，正在请求模型…".into());
        self.agent_proposal = None;
        self.agent_sketch_proposal = None;
        self.agent_sketch_geometry_proposal = None;
        self.agent_sketch_creation_proposal = None;
        self.agent_sketch_solid_proposal = None;
        self.agent_topology_modifier_proposal = None;
        self.agent_rounds = 0;
        self.start_agent_provider_request(self.agent_messages.clone());
    }

    fn poll_agent_provider(&mut self) {
        let received = match self.agent_provider_rx.as_ref() {
            Some(receiver) => match receiver.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) =>
                    Some(Err("模型请求线程意外退出。".into())),
            },
            None => None,
        };
        let Some(result) = received else { return; };
        self.agent_provider_rx = None;
        self.agent_provider_busy = false;
        let turn = match result {
            Ok(turn) => turn,
            Err(error) => {
                self.agent_error = Some(error);
                self.agent_status = Some("模型请求失败".into());
                return;
            }
        };
        self.agent_messages.push(turn.assistant_message.clone());
        if turn.tool_calls.is_empty() {
            self.agent_response = turn.content.unwrap_or_else(|| "模型未返回文本或工具调用。".into());
            self.agent_status = Some("模型已完成本轮回复".into());
            return;
        }
        self.agent_rounds += 1;
        let run = match ai::execute_native_agent_turn(&self.native_modeling, turn.native_tool_calls()) {
            Ok(run) => run,
            Err(error) => {
                self.agent_error = Some(error);
                self.agent_status = Some("原生工具执行被拒绝".into());
                return;
            }
        };
        let mut proposal = None;
        let mut modeling_plan = None;
        let mut sketch_proposal = None;
        let mut sketch_geometry_proposal = None;
        let mut sketch_creation_proposal = None;
        let mut sketch_solid_proposal = None;
        let mut topology_modifier_proposal = None;
        for result in &run.results {
            let content = match &result.response {
                Ok(response) => {
                    match response {
                        ai::NativeAgentToolResponse::FeatureBatchProposal(batch) => proposal = Some(batch.clone()),
                        ai::NativeAgentToolResponse::SketchConstraintProposal(proposal) => sketch_proposal = Some(proposal.clone()),
                        ai::NativeAgentToolResponse::SketchGeometryProposal(proposal) => sketch_geometry_proposal = Some(proposal.clone()),
                        ai::NativeAgentToolResponse::SketchCreationProposal(proposal) => sketch_creation_proposal = Some(proposal.clone()),
                        ai::NativeAgentToolResponse::SketchSolidFeatureProposal(proposal) => sketch_solid_proposal = Some(proposal.clone()),
                        ai::NativeAgentToolResponse::TopologyModifierProposal(proposal) => topology_modifier_proposal = Some(proposal.clone()),
                        ai::NativeAgentToolResponse::ModelingPlanProposal { plan, .. } => modeling_plan = Some(plan.clone()),
                        _ => {}
                    }
                    response.to_provider_json().unwrap_or_else(|error| {
                        serde_json::json!({ "serialization_error": error }).to_string()
                    })
                }
                Err(error) => serde_json::json!({ "error": error }).to_string(),
            };
            self.agent_messages.push(serde_json::json!({
                "role": "tool",
                "tool_call_id": result.call_id,
                "content": content
            }));
        }
        // Every provider tool_call in the assistant message must receive a tool result,
        // even when RAi pauses the remainder of the batch at an approval barrier.
        // These calls are explicitly acknowledged as deferred, never executed.
        for deferred in &run.deferred_calls {
            let content = serde_json::json!({
                "deferred": true,
                "executed": false,
                "reason": "RAi paused this tool call because an earlier native edit requires explicit user approval. Re-evaluate after the approved model revision is available."
            }).to_string();
            self.agent_messages.push(serde_json::json!({
                "role": "tool",
                "tool_call_id": deferred.id,
                "content": content
            }));
        }
        if run.status == ai::NativeAgentRunStatus::AwaitingUserApproval {
            if let Some(plan) = modeling_plan {
                self.agent_proposal = None;
                self.accept_agent_modeling_plan(plan);
            } else if let Some(proposal) = topology_modifier_proposal {
                self.agent_topology_modifier_proposal = Some(proposal);
                self.agent_status = Some("AI 已生成基于持久 OCCT 拓扑引用的 Fillet/Chamfer/Shell 提案，等待用户批准；当前模型未修改。".into());
            } else if let Some(proposal) = sketch_solid_proposal {
                self.agent_sketch_solid_proposal = Some(proposal);
                self.agent_status = Some("AI 已生成原生实体特征提案，等待用户批准；批准后由 RAi Feature Tree/OCCT 执行。".into());
            } else if let Some(proposal) = sketch_creation_proposal {
                self.agent_sketch_creation_proposal = Some(proposal);
                self.agent_status = Some("AI 原生 Sketch Feature 已通过几何校验和求解器预检，等待用户批准；当前文档未修改。".into());
            } else if let Some(proposal) = sketch_geometry_proposal {
                self.agent_sketch_geometry_proposal = Some(proposal);
                self.agent_status = Some("AI 草图几何已通过 RAi 几何校验和求解器预检，等待用户批准；当前文档未修改。".into());
            } else if let Some(proposal) = sketch_proposal {
                self.agent_sketch_proposal = Some(proposal);
                self.agent_status = Some("AI 草图约束已通过 RAi 求解器预检，等待用户批准；当前文档未修改。".into());
            } else {
                self.agent_proposal = proposal;
                self.agent_status = Some("模型提出了原生 Feature 参数修改，等待用户审批；当前模型尚未修改。".into());
            }
            return;
        }
        if self.agent_rounds >= 5 {
            self.agent_status = Some("已达到单次会话 5 轮工具调用上限；可继续发送新需求。".into());
            return;
        }
        self.start_agent_provider_request(self.agent_messages.clone());
    }

    fn approve_agent_proposal(&mut self) {
        let Some(mut proposal) = self.agent_proposal.take() else { return; };
        proposal.approve();
        match proposal.apply(&mut self.native_modeling) {
            Ok(snapshot) => {
                self.agent_messages.push(serde_json::json!({
                    "role": "system",
                    "content": format!(
                        "用户已在 RAi 界面明确批准该批量修改，原生事务已成功提交并重新计算。当前文档 ID={}，修订号={}。请基于新上下文继续，不要重放旧工具调用。",
                        snapshot.document_id, snapshot.document_revision
                    )
                }));
                self.agent_status = Some("用户已批准；原生 Feature Tree 批量修改已提交并重算。".into());
                self.start_agent_provider_request(self.agent_messages.clone());
            }
            Err(error) => {
                self.agent_error = Some(format!("审批后的原生事务失败：{error}"));
                self.agent_status = Some("提案未应用".into());
            }
        }
    }


    fn approve_agent_topology_modifier_proposal(&mut self) {
        let Some(mut proposal) = self.agent_topology_modifier_proposal.take() else { return; };
        proposal.approve();
        match proposal.apply(&mut self.native_modeling) {
            Ok(snapshot) => {
                self.agent_messages.push(serde_json::json!({
                    "role": "system",
                    "content": format!("用户已批准 {}。RAi 已将其作为原生 Feature Tree 特征提交，并由 OCCT 完成重算。Body={}，来源 Feature={}，文档 ID={}，修订号={}。请重新 inspect_native_model 后再选择后续拓扑。", proposal.operation, proposal.body_id, proposal.source_feature_id, snapshot.document_id, snapshot.document_revision)
                }));
                self.agent_status = Some(format!("{} 已写入原生 Feature Tree 并完成 OCCT 重算。", proposal.operation));
                self.start_agent_provider_request(self.agent_messages.clone());
            }
            Err(error) => {
                self.agent_error = Some(format!("原生拓扑修改事务失败：{error}"));
                self.agent_status = Some("拓扑修改未应用；文档 revision 或拓扑引用校验失败，或 OCCT 重算已回滚。".into());
            }
        }
    }

    fn reject_agent_topology_modifier_proposal(&mut self) {
        if self.agent_topology_modifier_proposal.take().is_some() {
            self.agent_messages.push(serde_json::json!({
                "role": "system",
                "content": "用户拒绝了 Fillet/Chamfer/Shell 拓扑修改提案。不要执行该操作；请重新检查当前模型或询问用户。"
            }));
            self.agent_status = Some("原生拓扑修改提案已拒绝。".into());
            self.start_agent_provider_request(self.agent_messages.clone());
        }
    }

    fn approve_agent_sketch_solid_proposal(&mut self) {
        let Some(mut proposal) = self.agent_sketch_solid_proposal.take() else { return; };
        proposal.approve();
        match proposal.apply(&mut self.native_modeling) {
            Ok(snapshot) => {
                self.agent_messages.push(serde_json::json!({
                    "role": "system",
                    "content": format!("用户已批准 {} 原生特征。RAi 已将其写入 Body {} 的 Feature Tree，并完成 OCCT 重算。文档 ID={}，修订号={}。请重新 inspect_native_model 后继续下一项设计。", proposal.operation, proposal.body_id, snapshot.document_id, snapshot.document_revision)
                }));
                self.agent_status = Some(format!("{} 已提交原生 Feature Tree 并完成 OCCT 重算。", proposal.operation));
                self.start_agent_provider_request(self.agent_messages.clone());
            }
            Err(error) => {
                self.agent_error = Some(format!("原生实体特征事务失败：{error}"));
                self.agent_status = Some("实体特征未应用；原生事务已拒绝或回滚。".into());
            }
        }
    }

    fn reject_agent_sketch_solid_proposal(&mut self) {
        if self.agent_sketch_solid_proposal.take().is_some() {
            self.agent_messages.push(serde_json::json!({
                "role": "system",
                "content": "用户拒绝了原生实体特征提案。不要执行该操作；重新检查 Sketch、Body 和参数后提出不同方案或询问用户。"
            }));
            self.agent_status = Some("原生实体特征提案已拒绝；正在让模型重新评估。".into());
            self.start_agent_provider_request(self.agent_messages.clone());
        }
    }

    fn approve_agent_sketch_creation_proposal(&mut self) {
        let Some(mut proposal) = self.agent_sketch_creation_proposal.take() else { return; };
        proposal.approve();
        match proposal.apply(&mut self.native_modeling) {
            Ok(snapshot) => {
                self.agent_messages.push(serde_json::json!({
                    "role": "system",
                    "content": format!("用户已批准新建原生 Sketch Feature。RAi 已在 Body {} 上创建 Sketch {}（{}），求解器预检通过。文档 ID={}，修订号={}。请基于新的 Feature Tree 继续设计。", proposal.body_id, proposal.feature_id, proposal.name, snapshot.document_id, snapshot.document_revision)
                }));
                self.agent_status = Some(format!("已创建原生 Sketch Feature：{}。", proposal.feature_id));
                self.start_agent_provider_request(self.agent_messages.clone());
            }
            Err(error) => {
                self.agent_error = Some(format!("新建 Sketch Feature 事务失败：{error}"));
                self.agent_status = Some("新建 Sketch 未应用；原生事务已拒绝。".into());
            }
        }
    }

    fn reject_agent_sketch_creation_proposal(&mut self) {
        if self.agent_sketch_creation_proposal.take().is_some() {
            self.agent_messages.push(serde_json::json!({
                "role": "system",
                "content": "用户拒绝了新建 Sketch 提案。不要创建该 Sketch；请调整方案或询问用户。"
            }));
            self.agent_status = Some("新建 Sketch 提案已拒绝；正在让模型重新评估。".into());
            self.start_agent_provider_request(self.agent_messages.clone());
        }
    }

    fn approve_agent_sketch_geometry_proposal(&mut self) {
        let Some(mut proposal) = self.agent_sketch_geometry_proposal.take() else { return; };
        proposal.approve();
        match proposal.apply(&mut self.native_modeling) {
            Ok(snapshot) => {
                self.agent_messages.push(serde_json::json!({
                    "role": "system",
                    "content": format!("用户已批准草图几何。RAi 已将 {} 个实体写入原生 Sketch，并通过原生事务触发下游 OCCT 重算。文档 ID={}，修订号={}。请基于更新后的 Sketch 与 Feature Tree 继续。", proposal.entities.len(), snapshot.document_id, snapshot.document_revision)
                }));
                self.agent_status = Some(format!("已提交 {} 个草图实体；原生 Feature Tree 已更新。", proposal.entities.len()));
                self.start_agent_provider_request(self.agent_messages.clone());
            }
            Err(error) => {
                self.agent_error = Some(format!("草图几何事务失败：{error}"));
                self.agent_status = Some("草图几何未应用；原生事务已拒绝或回滚。".into());
            }
        }
    }

    fn reject_agent_sketch_geometry_proposal(&mut self) {
        if self.agent_sketch_geometry_proposal.take().is_some() {
            self.agent_messages.push(serde_json::json!({
                "role": "system",
                "content": "用户拒绝了草图几何提案。不要执行该几何；请调整设计或询问缺失尺寸。"
            }));
            self.agent_status = Some("草图几何提案已拒绝；正在让模型重新评估。".into());
            self.start_agent_provider_request(self.agent_messages.clone());
        }
    }

    fn approve_agent_sketch_proposal(&mut self) {
        let Some(mut proposal) = self.agent_sketch_proposal.take() else { return; };
        proposal.approve();
        match proposal.apply(&mut self.native_modeling) {
            Ok(snapshot) => {
                self.agent_messages.push(serde_json::json!({
                    "role": "system",
                    "content": format!("用户已批准草图约束。RAi 求解器验证通过，原生事务已提交并触发下游 OCCT 重算。文档 ID={}，修订号={}。请基于新 Feature Tree 继续。", snapshot.document_id, snapshot.document_revision)
                }));
                self.agent_status = Some("草图约束已提交；下游特征已通过原生事务重算。".into());
                self.start_agent_provider_request(self.agent_messages.clone());
            }
            Err(error) => {
                self.agent_error = Some(format!("草图约束事务失败：{error}"));
                self.agent_status = Some("草图约束未应用；原生事务已拒绝或回滚。".into());
            }
        }
    }

    fn reject_agent_sketch_proposal(&mut self) {
        if self.agent_sketch_proposal.take().is_some() {
            self.agent_messages.push(serde_json::json!({
                "role": "system",
                "content": "用户拒绝了草图约束提案。不要执行该约束；请解释求解影响或提出不同约束。"
            }));
            self.agent_status = Some("草图约束提案已拒绝；正在让模型重新评估。".into());
            self.start_agent_provider_request(self.agent_messages.clone());
        }
    }

    fn reject_agent_proposal(&mut self) {
        if self.agent_proposal.take().is_some() || self.agent_sketch_proposal.take().is_some() || self.agent_sketch_geometry_proposal.take().is_some() || self.agent_sketch_creation_proposal.take().is_some() || self.agent_sketch_solid_proposal.take().is_some() {
            self.agent_messages.push(serde_json::json!({
                "role": "system",
                "content": "用户拒绝了这项修改提案。不要尝试执行或重放该提案；请解释影响或提出新的、不同的方案。"
            }));
            self.agent_status = Some("提案已拒绝；正在让模型重新评估。".into());
            self.start_agent_provider_request(self.agent_messages.clone());
        }
    }
}

impl eframe::App for RaiApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let current_document_id = self.native_modeling.document.id.clone();
        let current_revision = self.native_modeling.document.revision;
        let session_became_stale = if let Some(design) = self.design_session.as_mut() {
            let tracked = matches!(design.status, ai::DesignSessionStatus::Applied | ai::DesignSessionStatus::Validated)
                && design.target_document_id.as_deref() == Some(current_document_id.as_str())
                && design.applied_document_revision != Some(current_revision);
            if tracked {
                design.observe_document_revision(&current_document_id, current_revision, "");
            }
            tracked
        } else { false };
        if session_became_stale {
            if let Some(design) = self.design_session.as_ref() {
                if let Err(error) = self.design_session_store.save_snapshot(design) {
                    self.design_session_error = Some(format!("模型版本变化，设计证据已失效；状态快照保存失败：{error}"));
                } else {
                    self.design_session_error = Some("检测到原生文档版本变化：此前 OCCT 验证证据已标记为过期。".into());
                }
            }
        }
        self.poll_step_load(ui.ctx());
        self.poll_agent_provider();
        egui::Panel::top("ribbon").resizable(false).show(ui, |ui| {
            egui::Frame::new().fill(ui.visuals().panel_fill)
                .inner_margin(egui::Margin { left: 10, right: 10, top: 3, bottom: 0 })
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (index, label) in ["文件", "视图", "导出", "AI建模", "帮助"].iter().enumerate() {
                            let selected = self.ribbon_tab == index;
                            let color = if selected { Color32::from_rgb(112, 177, 235) } else { ui.visuals().text_color() };
                            if ui.add_sized([92.0, 29.0],
                                egui::Button::new(egui::RichText::new(*label).size(14.0).color(color).strong())
                                    .fill(if selected { Color32::from_rgb(48, 82, 119) } else { Color32::TRANSPARENT })
                                    .stroke(egui::Stroke::NONE).corner_radius(5.0)
                            ).clicked() { self.ribbon_tab = index; }
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            egui::ComboBox::from_id_salt("rai_theme_selector")
                                .selected_text(["深色·工业", "深色·蓝灰", "浅色·工程"][self.theme.min(2)])
                                .width(116.0).show_ui(ui, |ui| {
                                    for (value, label) in [(0, "深色·工业"), (1, "深色·蓝灰"), (2, "浅色·工程")] {
                                        if ui.selectable_value(&mut self.theme, value, label).changed() {
                                            apply_cad_theme(ui.ctx(), self.theme);
                                        }
                                    }
                                });
                            ui.separator();
                            let filename = self.current_file.as_ref().and_then(|p| p.file_name())
                                .and_then(|n| n.to_str()).unwrap_or("未加载文件");
                            ui.add_sized([220.0, 26.0], egui::Label::new(egui::RichText::new(filename).weak().size(11.0)).truncate());
                        });
                    });
                });
            egui::Frame::new().fill(ui.visuals().panel_fill)
                .inner_margin(egui::Margin { left: 12, right: 12, top: 4, bottom: 2 })
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        match self.ribbon_tab {
                            0 => {
                                ribbon_group(ui, "模型文件", |ui| {
                                    ui.horizontal(|ui| {
                                        if ribbon_button(ui, "📂\n打开模型", "打开 CAD 模型") { self.open_step(); }
                                        if ribbon_button(ui, "💾\n保存", "保存当前模型") { self.save_step(); }
                                        if ribbon_button(ui, "📑\n另存为", "模型另存为") { self.save_step_as(); }
                                        if ribbon_button(ui, "🧱\n示例模型", "载入示例几何") { self.add_demo_model(); }
                                    });
                                });
                                ui.separator();
                                ribbon_group(ui, "工程", |ui| {
                                    ui.horizontal(|ui| {
                                        if ribbon_button(ui, "🗂\n保存工程", "保存工程状态") { self.save_project(); }
                                        if ribbon_button(ui, "📁\n打开工程", "打开工程文件") {
                                            self.open_project();
                                            apply_cad_theme(ui.ctx(), self.theme);
                                        }
                                    });
                                });
                            }
                            1 => {
                                ribbon_group(ui, "视图方向", |ui| {
                                    ui.horizontal(|ui| {
                                        for (label, view) in [("前视", "Front"), ("后视", "Back"), ("左视", "Left"), ("右视", "Right"), ("顶视", "Top"), ("底视", "Bottom"), ("等轴测", "Iso")] {
                                            if ribbon_button(ui, &format!("🧭\n{label}"), "切换标准视图") { self.set_standard_view(view); }
                                        }
                                    });
                                });
                                ui.separator();
                                ribbon_group(ui, "投影与显示", |ui| {
                                    ui.horizontal(|ui| {
                                        if ribbon_button(ui, if self.camera.orthographic { "✓\n正交" } else { "📐\n正交" }, "正交投影") {
                                            self.camera.orthographic = true; self.render_dirty = true;
                                        }
                                        if ribbon_button(ui, if self.camera.orthographic { "📷\n透视" } else { "✓\n透视" }, "透视投影") {
                                            self.camera.orthographic = false; self.render_dirty = true;
                                        }
                                        for (label, mode) in [("平滑着色", DisplayMode::Shaded), ("带边着色", DisplayMode::ShadedWithEdges), ("线框", DisplayMode::Wireframe)] {
                                            if ribbon_button(ui, &format!("◈\n{label}"), "切换显示模式") {
                                                self.display_mode = mode; self.render_dirty = true;
                                            }
                                        }
                                    });
                                });
                            }
                            2 => {
                                ribbon_group(ui, "几何导出", |ui| {
                                    ui.horizontal(|ui| {
                                        if ribbon_button(ui, "📤\nSTEP", "导出 STEP 几何") { self.save_step_as(); }
                                    });
                                });
                            }
                            3 => {
                                ribbon_group(ui, "AI 建模", |ui| {
                                    ui.horizontal(|ui| {
                                        if ribbon_button(ui, "▱\n矩形拉伸", "打开原生参数化矩形拉伸建模器") {
                                            self.show_native_modeler = true;
                                        }
                                        if ribbon_button(ui, "✦\nAI 工作台", "打开 AI 建模入口规划预览") {
                                            self.show_ai_workspace = true;
                                        }
                                    });
                                });
                            }
                            4 => {
                                ribbon_group(ui, "关于", |ui| {
                                    ui.horizontal(|ui| {
                                        if ribbon_button(ui, "❓\n帮助", "帮助文档") { self.show_help_dialog = true; }
                                        if ribbon_button(ui, "💡\n关于", "关于 RAi") { self.show_about_dialog = true; }
                                        if ribbon_button(ui, "📋\n运行日志", "显示/隐藏运行日志") { self.show_console = !self.show_console; }
                                    });
                                });
                            }
                            _ => {}
                        }
                    });
                });
        });
        egui::Panel::bottom("status").exact_size(24.0).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("RAi · AI CAD");
                ui.separator();
                ui.label(&self.status);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(format!("{} / {} 个实体可见", self.visible_model_count, self.models.len()));
                    ui.separator();
                    let unit_label = self.ir_document.as_ref().map(|document| format!("源单位：{:?}", document.units)).unwrap_or_else(|| "单位：未标定".into());
                    ui.label(unit_label);
                });
            });
        });

        // 帮助弹窗：暂无帮助文档，扫码寻求帮助。
        if self.show_help_dialog {
            egui::Window::new("帮助")
                .open(&mut self.show_help_dialog)
                .collapsible(false)
                .resizable(false)
                .show(ui.ctx(), |ui| {
                    ui.label("暂时没有帮助文档，寻求帮助请扫码：");
                    ui.add(
                        egui::Image::from_bytes(
                            "bytes://help_qr.png",
                            include_bytes!("../assets/help_qr.png").as_slice(),
                        )
                        .max_size(egui::vec2(280.0, 280.0)),
                    );
                });
        }

        // 关于弹窗：logo 随主题切换文字颜色（浅色黑字 / 深色白字）+ 版本号。
        if self.show_about_dialog {
            let (uri, bytes) = if self.theme == 2 {
                (
                    "bytes://about_logo_light.png",
                    include_bytes!("../assets/about_logo_light.png").as_slice(),
                )
            } else {
                (
                    "bytes://about_logo_dark.png",
                    include_bytes!("../assets/about_logo_dark.png").as_slice(),
                )
            };
            egui::Window::new("关于")
                .open(&mut self.show_about_dialog)
                .collapsible(false)
                .resizable(false)
                .show(ui.ctx(), |ui| {
                    ui.add(egui::Image::from_bytes(uri, bytes).max_size(egui::vec2(300.0, 300.0)));
                    ui.with_layout(egui::Layout::top_down(egui::Align::Center), |ui| {
                        ui.label(egui::RichText::new(format!("RAi V{}", env!("CARGO_PKG_VERSION"))).strong());
                    });
                });
        }

        if self.show_native_modeler {
            let mut parameters = self.native_parameters;
            let mut action = 0u8;
            egui::Window::new("原生参数化建模 · Sketch / Extrude / Revolve / Sweep / Loft / Pocket")
                .open(&mut self.show_native_modeler)
                .default_size([470.0, 520.0])
                .resizable(true)
                .show(ui.ctx(), |ui| {
                    ui.label("草图平面：全局 XY · 直线 / 圆弧 / 整圆 · 多闭合环拓扑识别");
                    ui.label("坐标单位：mm。曲线：L[,id],x1,y1,x2,y2；A[,id],cx,cy,r,start度,end度；C[,id],cx,cy,r。约束：K,类型,实体[,实体][,数值[,单位]]。");
                    ui.add(egui::TextEdit::multiline(&mut self.native_profile_text)
                        .desired_rows(6)
                        .desired_width(ui.available_width())
                        .hint_text("L,0,0,80,0\nL,80,0,80,55\nL,80,55,0,55\nL,0,55,0,0\nC,40,27.5,8\nK,horizontal,profile-1\nK,vertical,profile-2"));
                    ui.collapsing("Revolve（旋转实体）", |ui| {
                        ui.label("旋转草图位于全局 XY 平面；轴用 XY 平面内的原点与方向定义，轮廓应位于旋转轴一侧。");
                        ui.add(egui::TextEdit::multiline(&mut self.native_revolve_profile_text)
                            .desired_rows(4)
                            .desired_width(ui.available_width())
                            .hint_text("L,10,0,30,0\nL,30,0,30,20\nL,30,20,10,20\nL,10,20,10,0"));
                        egui::Grid::new("rai_native_revolve_axis").num_columns(4).show(ui, |ui| {
                            ui.label("轴原点 X"); ui.add(egui::DragValue::new(&mut self.native_revolve_axis_x).speed(0.5));
                            ui.label("Y"); ui.add(egui::DragValue::new(&mut self.native_revolve_axis_y).speed(0.5)); ui.end_row();
                            ui.label("方向 X"); ui.add(egui::DragValue::new(&mut self.native_revolve_direction_x).speed(0.1));
                            ui.label("Y"); ui.add(egui::DragValue::new(&mut self.native_revolve_direction_y).speed(0.1)); ui.end_row();
                        });
                        ui.horizontal(|ui| {
                            ui.label("旋转角度");
                            ui.add(egui::DragValue::new(&mut self.native_revolve_angle)
                                .speed(1.0).range(0.001..=360.0).suffix("°"));
                            let can_create_or_edit_revolve =
                                self.native_modeling.document.features.is_empty()
                                || self.native_modeling.document.features.contains_key(
                                    &cad::FeatureId::new("revolve-main")
                                );
                            if ui.add_enabled(
                                can_create_or_edit_revolve,
                                egui::Button::new("创建 / 更新 Revolve")
                            ).clicked() { action = 10; }
                        });
                    });
                    ui.collapsing("Sweep（扫掠实体）", |ui| {
                        ui.label("当前版本：GlobalXY 截面 + GlobalXY 直线路径；需激活空 Body。");
                        ui.label("截面轮廓"); ui.add(egui::TextEdit::multiline(&mut self.native_sweep_profile_text).desired_rows(3).desired_width(ui.available_width()));
                        ui.label("路径（直线段）"); ui.add(egui::TextEdit::multiline(&mut self.native_sweep_path_text).desired_rows(3).desired_width(ui.available_width()));
                        if ui.add_enabled(self.native_modeling.active_body_id().is_some(), egui::Button::new("在当前 Body 创建 Sweep")).clicked() { action = 17; }
                    });
                    ui.collapsing("Loft（放样实体）", |ui| {
                        ui.label("两个 GlobalXY 闭合截面，沿 Z 方向放置；由 OCCT Loft 构造。");
                        ui.label("起始截面"); ui.add(egui::TextEdit::multiline(&mut self.native_loft_section_a_text).desired_rows(3).desired_width(ui.available_width()));
                        ui.label("终止截面"); ui.add(egui::TextEdit::multiline(&mut self.native_loft_section_b_text).desired_rows(3).desired_width(ui.available_width()));
                        ui.horizontal(|ui| { ui.label("终止截面 Z 偏移"); ui.add(egui::DragValue::new(&mut self.native_loft_offset_z).speed(1.0).suffix(" mm")); });
                        if ui.add_enabled(self.native_modeling.active_body_id().is_some(), egui::Button::new("在当前 Body 创建 Loft")).clicked() { action = 18; }
                    });
                    ui.collapsing("Fillet / Chamfer（边缘处理）", |ui| {
                        ui.label("在三维视口开启「边选择」，逐条点击原生实体边进行多选；再次点击已选边可取消。导入模型边不能用于原生特征。");
                        ui.label(format!("当前原生边选择：{} 条", self.native_selected_edge_indices.len()));
                        ui.horizontal(|ui| {
                            ui.label("圆角半径");
                            ui.add(egui::DragValue::new(&mut self.native_fillet_radius).speed(0.1).range(0.001..=1_000_000.0).suffix(" mm"));
                            let enabled = self.is_native_model_active() && !self.native_selected_edge_references.is_empty();
                            if ui.add_enabled(enabled, egui::Button::new("应用 Fillet")).clicked() { action = 11; }
                        });
                        ui.horizontal(|ui| {
                            ui.label("倒角距离");
                            ui.add(egui::DragValue::new(&mut self.native_chamfer_distance).speed(0.1).range(0.001..=1_000_000.0).suffix(" mm"));
                            let enabled = self.is_native_model_active() && !self.native_selected_edge_indices.is_empty();
                            if ui.add_enabled(enabled, egui::Button::new("应用 Chamfer")).clicked() { action = 12; }
                        });
                        let fillet_count = self.native_modeling.document.features.values()
                            .filter(|feature| matches!(&feature.definition, cad::FeatureDefinition::Fillet { .. })).count();
                        let chamfer_count = self.native_modeling.document.features.values()
                            .filter(|feature| matches!(&feature.definition, cad::FeatureDefinition::Chamfer { .. })).count();
                        ui.label(format!("当前特征链：Fillet {fillet_count} 个 · Chamfer {chamfer_count} 个"));
                        let editing_modifier = self.native_modifier_edit_feature_id.clone()
                            .and_then(|id| self.native_modeling.modifier_parameter(&cad::FeatureId::new(id.clone()))
                                .ok().flatten().map(|(is_fillet, value)| (id, is_fillet, value)))
                            .or_else(|| self.native_modeling.current_terminal_modifier().ok().flatten()
                                .map(|(id, is_fillet, value)| (id.0, is_fillet, value)));
                        if let Some((feature_id, is_fillet, value)) = editing_modifier {
                            ui.separator();
                            let is_body_tip = self.native_modeling.document.bodies
                                .get(&cad::BodyId::new("body-main"))
                                .and_then(|body| body.tip.as_ref())
                                .is_some_and(|tip| tip.0 == feature_id);
                            ui.strong(format!("编辑特征：{} · {}", if is_fillet { "Fillet" } else { "Chamfer" }, feature_id));
                            if self.native_modifier_edit_feature_id.as_deref() != Some(feature_id.as_str()) {
                                self.native_modifier_edit_value = value;
                                self.native_modifier_edit_feature_id = Some(feature_id.clone());
                            }
                            ui.horizontal(|ui| {
                                ui.label(if is_fillet { "圆角半径" } else { "倒角距离" });
                                ui.add(egui::DragValue::new(&mut self.native_modifier_edit_value)
                                    .speed(0.1).range(0.001..=1_000_000.0).suffix(" mm"));
                                if ui.button("更新所选参数").clicked() { action = 13; }
                                if ui.add_enabled(is_body_tip, egui::Button::new("删除末端特征")).clicked() { action = 14; }
                            });
                            ui.label(if is_body_tip {
                                "提交后重算完整下游链；边引用必须唯一匹配。"
                            } else {
                                "正在编辑中间特征：提交会使所有下游特征失效并重新求值；任何拓扑引用失效都会整体回滚。"
                            });
                        }
                        ui.label("支持连续添加圆角/倒角；每次提交后需按新实体重新选择边。");
                    });
                    ui.collapsing("Pocket（拉伸切除）", |ui| {
                        ui.label("独立切除草图：位于全局 XY 平面；可在 Extrude/Pocket 末端连续添加；选择特征树中的任意 Pocket 或其草图可编辑对应参数。");
                        ui.add(egui::TextEdit::multiline(&mut self.native_pocket_profile_text)
                            .desired_rows(4)
                            .desired_width(ui.available_width())
                            .hint_text("L,-10,-10,10,-10\nL,10,-10,10,10\nL,10,10,-10,10\nL,-10,10,-10,-10"));
                        ui.horizontal(|ui| {
                            if ui.checkbox(&mut self.native_pocket_through_all, "贯穿（Through All）").changed()
                                && self.native_pocket_through_all {
                                self.native_pocket_up_to_face = false;
                            }
                            if ui.checkbox(&mut self.native_pocket_up_to_face, "终止于面（Up To Face）").changed()
                                && self.native_pocket_up_to_face {
                                self.native_pocket_through_all = false;
                                self.face_selection_mode = true;
                                self.edge_selection_mode = false;
                                self.native_selected_face_indices.clear();
                                self.native_selected_face_references.clear();
                            }
                            ui.label("切除深度");
                            ui.add_enabled(!self.native_pocket_through_all && !self.native_pocket_up_to_face,
                                egui::DragValue::new(&mut self.native_pocket_depth)
                                    .speed(0.5).range(0.001..=1_000_000.0).suffix(" mm"));
                        });
                        if self.native_pocket_up_to_face {
                            ui.horizontal(|ui| {
                                ui.label(format!("终止面：{} 个已选", self.native_selected_face_references.len()));
                                if ui.add_enabled(self.native_pocket_edit_feature_id.is_none(),
                                    egui::Button::new("重新选择面")).clicked() {
                                    self.face_selection_mode = true;
                                    self.edge_selection_mode = false;
                                    self.native_selected_face_indices.clear();
                                    self.native_selected_face_references.clear();
                                }
                                if ui.button("结束面选择").clicked() { self.face_selection_mode = false; }
                            });
                            ui.label("在视口中单击目标实体的一个平面；仅接受与切除方向平行的平面，选择引用将随特征保存。");
                        }
                        let can_create_or_edit_pocket =
                            self.native_pocket_edit_feature_id.is_some()
                            || self.native_modeling.active_body_id()
                                .is_some_and(|body_id| self.native_modeling.can_append_pocket_on_body(body_id));
                        if ui.add_enabled(
                            can_create_or_edit_pocket,
                            egui::Button::new("创建 / 更新 Pocket")
                        ).clicked() { action = 9; }
                    });
                    ui.collapsing("Pocket 阵列（当前 Body）", |ui| {
                        ui.label("先激活一个已有实体的 Body；种子草图为 XY 平面闭合轮廓，阵列直接写入当前 Body 的原生特征历史。");
                        ui.add(egui::TextEdit::multiline(&mut self.native_pattern_profile_text)
                            .desired_rows(3).desired_width(ui.available_width())
                            .hint_text("L,-5,-5,5,-5\nL,5,-5,5,5\nL,5,5,-5,5\nL,-5,5,-5,-5"));
                        ui.horizontal(|ui| {
                            ui.label("切除深度");
                            ui.add(egui::DragValue::new(&mut self.native_pattern_depth).speed(0.5).range(0.001..=1.0e6).suffix(" mm"));
                            ui.label("数量");
                            ui.add(egui::DragValue::new(&mut self.native_pattern_count).range(2..=128));
                        });
                        ui.horizontal(|ui| {
                            ui.label("线性间距");
                            ui.add(egui::DragValue::new(&mut self.native_pattern_spacing).speed(0.5).range(0.001..=1.0e6).suffix(" mm"));
                            ui.label("方向 X/Y");
                            ui.add(egui::DragValue::new(&mut self.native_pattern_direction_x).speed(0.05));
                            ui.add(egui::DragValue::new(&mut self.native_pattern_direction_y).speed(0.05));
                        });
                        ui.horizontal(|ui| {
                            ui.label("圆周中心 X/Y");
                            ui.add(egui::DragValue::new(&mut self.native_pattern_center_x).speed(0.5).suffix(" mm"));
                            ui.add(egui::DragValue::new(&mut self.native_pattern_center_y).speed(0.5).suffix(" mm"));
                        });
                        ui.horizontal_wrapped(|ui| {
                            if ui.add_enabled(self.native_modeling.active_body_id()
                                .and_then(|id| self.native_modeling.document.bodies.get(id))
                                .and_then(|body| body.tip.as_ref()).is_some(),
                                egui::Button::new("创建线性阵列")).clicked() { action = 20; }
                            if ui.add_enabled(self.native_modeling.active_body_id()
                                .and_then(|id| self.native_modeling.document.bodies.get(id))
                                .and_then(|body| body.tip.as_ref()).is_some(),
                                egui::Button::new("创建圆周阵列")).clicked() { action = 21; }
                        });
                    });
                    ui.separator();
                    egui::Grid::new("rai_native_extrude_parameters")
                        .num_columns(2)
                        .spacing(egui::vec2(16.0, 10.0))
                        .show(ui, |ui| {
                            ui.label("矩形宽度（兼容入口）");
                            ui.add(egui::DragValue::new(&mut parameters.width).speed(0.5).range(0.001..=1_000_000.0).suffix(" mm"));
                            ui.end_row();
                            ui.label("矩形高度（兼容入口）");
                            ui.add(egui::DragValue::new(&mut parameters.height).speed(0.5).range(0.001..=1_000_000.0).suffix(" mm"));
                            ui.end_row();
                            ui.label("拉伸深度");
                            ui.add(egui::DragValue::new(&mut parameters.depth).speed(0.5).range(0.001..=1_000_000.0).suffix(" mm"));
                            ui.end_row();
                        });
                    ui.separator();
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("创建 / 更新轮廓实体").clicked() { action = 7; }
                        if ui.button("约束求解并更新").clicked() { action = 8; }
                        if ui.button("创建矩形").clicked() { action = 1; }
                        if ui.add_enabled(self.native_modeling.can_undo(), egui::Button::new("撤销")).clicked() { action = 2; }
                        if ui.add_enabled(self.native_modeling.can_redo(), egui::Button::new("重做")).clicked() { action = 3; }
                    });
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("保存 .rai").clicked() { action = 4; }
                        if ui.button("打开 .rai").clicked() { action = 5; }
                        if ui.add_enabled(!self.native_modeling.document.features.is_empty(), egui::Button::new("导出 STEP（全部 Body）")).clicked() { action = 6; }
                        if ui.add_enabled(!self.native_modeling.document.features.is_empty(), egui::Button::new("新建独立 Body")).clicked() { action = 15; }
                        if ui.button("新建空白 Body").clicked() { action = 19; }
                        let active_id = self.native_modeling.active_body_id().map(|id| id.0.clone());
                        let tool_options: Vec<_> = self.native_modeling.body_tree_entries().into_iter()
                            .filter(|body| Some(body.id.0.clone()) != active_id)
                            .map(|body| (body.id.0, body.name)).collect();
                        if !tool_options.is_empty() {
                            egui::ComboBox::from_id_salt("rai_boolean_tool_body")
                                .selected_text(self.native_boolean_tool_body_id.as_deref()
                                    .and_then(|id| tool_options.iter().find(|(candidate, _)| candidate == id))
                                    .map(|(_, name)| name.as_str()).unwrap_or("选择工具 Body"))
                                .show_ui(ui, |ui| {
                                    for (id, name) in &tool_options {
                                        ui.selectable_value(&mut self.native_boolean_tool_body_id, Some(id.clone()), name);
                                    }
                                });
                            egui::ComboBox::from_id_salt("rai_boolean_operation")
                                .selected_text(["Union 合并", "Cut 切除", "Common 相交"][self.native_boolean_operation.min(2)])
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut self.native_boolean_operation, 0, "Union 合并");
                                    ui.selectable_value(&mut self.native_boolean_operation, 1, "Cut 切除");
                                    ui.selectable_value(&mut self.native_boolean_operation, 2, "Common 相交");
                                });
                            if ui.add_enabled(active_id.is_some() && self.native_boolean_tool_body_id.is_some(),
                                egui::Button::new("执行 Body Boolean")).clicked() { action = 16; }
                        }
                    });
                    ui.separator();
                    if self.native_modeling.document.features.is_empty() {
                        ui.label("尚未创建原生特征。创建后会生成 Sketch → Extrude 两级特征历史。");
                    } else {
                        ui.label(format!("文档修订：{}", self.native_modeling.document.revision));
                        let has_pocket = self.native_modeling.document.features.contains_key(&cad::feature::FeatureId::new("pocket-main"));
                        let has_revolve = self.native_modeling.document.features.contains_key(&cad::feature::FeatureId::new("revolve-main"));
                        ui.label(if has_pocket {
                            "特征树：基础草图 → 拉伸 → Pocket 草图 → 布尔切除"
                        } else if has_revolve {
                            "特征树：旋转草图 → OCCT 旋转"
                        } else {
                            "特征树：闭合草图轮廓 → OCCT 拉伸"
                        });
                        let modifier_names: Vec<_> = self.native_modeling.document.recompute_plan()
                            .map(|plan| plan.ordered_features.into_iter().filter_map(|id| {
                                let feature = self.native_modeling.document.features.get(&id)?;
                                match &feature.definition {
                                    cad::FeatureDefinition::Fillet { .. } => Some(format!("圆角：{}", feature.name)),
                                    cad::FeatureDefinition::Chamfer { .. } => Some(format!("倒角：{}", feature.name)),
                                    cad::FeatureDefinition::Shell { .. } => Some(format!("抽壳：{}", feature.name)),
                                    _ => None,
                                }
                            }).collect())
                            .unwrap_or_default();
                        for modifier_name in modifier_names {
                            ui.label(format!("后处理：{modifier_name}"));
                        }
                        ui.label(format!("当前实体体积：{:.3} mm³", self.models.first().map_or(0.0, |model| model.volume)));
                    }
                    ui.label(egui::RichText::new("支持：直线与圆弧混合闭环、整圆内环、一个外轮廓 + 多个孔；自动识别包含层级、拒绝相交/接触与多个分离外轮廓。").weak().size(11.0));
                });
            self.native_parameters = parameters;
            match action {
                1 => self.commit_native_extrusion(),
                2 => self.undo_native_modeling(),
                3 => self.redo_native_modeling(),
                4 => self.save_native_modeling(),
                5 => self.open_native_modeling(),
                6 => self.export_native_step(),
                7 => self.commit_native_profile_extrusion(),
                8 => self.solve_native_profile_constraints(),
                9 => self.commit_native_pocket(),
                10 => self.commit_native_revolve(),
                11 => self.commit_native_fillet(),
                12 => self.commit_native_chamfer(),
                13 => self.edit_selected_native_modifier(),
                14 => self.delete_terminal_native_modifier(),
                15 => self.commit_native_new_body(),
                16 => self.commit_native_body_boolean(),
                17 => self.commit_native_sweep(),
                18 => self.commit_native_loft(),
                19 => self.commit_native_empty_body(),
                20 => self.commit_native_pattern_create(false),
                21 => self.commit_native_pattern_create(true),
                _ => {}
            }
        }

        if self.show_ai_workspace {
            let mut parse_plan = false;
            let mut preview_plan = false;
            let mut apply_plan = false;
            let mut start_agent = false;
            let mut approve_agent = false;
            let mut reject_agent = false;
            let mut approve_sketch_agent = false;
            let mut reject_sketch_agent = false;
            let mut approve_sketch_geometry_agent = false;
            let mut reject_sketch_geometry_agent = false;
            let mut approve_sketch_creation_agent = false;
            let mut reject_sketch_creation_agent = false;
            let mut approve_sketch_solid_agent = false;
            let mut reject_sketch_solid_agent = false;
            let mut approve_topology_modifier_agent = false;
            let mut reject_topology_modifier_agent = false;
            egui::Window::new("AI 建模工作台 · 计划与隔离预览")
                .open(&mut self.show_ai_workspace)
                .default_size([700.0, 650.0])
                .resizable(true)
                .show(ui.ctx(), |ui| {
                    ui.heading("机械设计会话 · 工程要求与审批");
                    ui.horizontal(|ui| {
                        if ui.button("从当前需求创建设计会话").clicked() {
                            let purpose = self.ai_prompt.trim().to_string();
                            if purpose.is_empty() {
                                self.design_session_error = Some("先填写设计需求，再创建工程设计会话。".into());
                            } else {
                                let id = format!("design-{}", std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
                                let requirements = ai::EngineeringRequirements {
                                    purpose,
                                    ..Default::default()
                                };
                                self.design_session = Some(ai::DesignSession::new(id, "新机械设计".into(), requirements));
                                self.design_session_error = None;
                            }
                        }
                        if ui.button("恢复最近设计会话").clicked() {
                            match self.design_session_store.list_session_ids() {
                                Ok(mut ids) => {
                                    ids.sort();
                                    if let Some(id) = ids.pop() {
                                        match self.design_session_store.load_latest(&id) {
                                            Ok(session) => { self.design_session = Some(session); self.design_session_error = None; }
                                            Err(error) => self.design_session_error = Some(error),
                                        }
                                    } else {
                                        self.design_session_error = Some("尚无已保存的设计会话。".into());
                                    }
                                }
                                Err(error) => self.design_session_error = Some(error),
                            }
                        }
                        if let Some(session) = &self.design_session {
                            if ui.button("保存会话快照").clicked() {
                                match self.design_session_store.save_snapshot(session) {
                                    Ok(path) => self.design_session_error = Some(format!("会话快照已保存：{}", path.display())),
                                    Err(error) => self.design_session_error = Some(error),
                                }
                            }
                        }
                    });
                    if let Some(session) = &mut self.design_session {
                        let mut persist_session = false;
                        ui.group(|ui| {
                            ui.label(format!("会话：{} · 状态：{:?} · 需求修订：{}", session.id, session.status, session.requirements_revision));
                            ui.label(format!("设计目的：{}", session.requirements.purpose));
                            ui.label(format!("验证证据：{} 条", session.validation_evidence.len()));
                            for evidence in &session.validation_evidence {
                                ui.label(format!("{} · {} · {}", evidence.validator, if evidence.passed { "通过" } else { "未通过" }, evidence.summary));
                            }
                            ui.horizontal(|ui| {
                                if ui.add_enabled(session.status == ai::DesignSessionStatus::Draft, egui::Button::new("提交工程评审")).clicked() {
                                    if let Err(errors) = session.submit_for_review() {
                                        self.design_session_error = Some(errors.join("；"));
                                    } else {
                                        self.design_session_error = Some("已提交评审；等待明确批准。".into());
                                        persist_session = true;
                                    }
                                }
                                if ui.add_enabled(session.status == ai::DesignSessionStatus::AwaitingReview, egui::Button::new("批准设计要求")).clicked() {
                                    if let Err(error) = session.record_review("local_user", true, "用户在 RAi 工作台明确批准") {
                                        self.design_session_error = Some(error);
                                    } else {
                                        self.design_session_error = Some("设计要求已批准；尚未应用到 CAD 模型。".into());
                                        persist_session = true;
                                    }
                                }
                                if ui.add_enabled(session.status == ai::DesignSessionStatus::AwaitingReview, egui::Button::new("退回修改")).clicked() {
                                    if let Err(error) = session.record_review("local_user", false, "用户要求修改设计要求") {
                                        self.design_session_error = Some(error);
                                    } else {
                                        self.design_session_error = Some("设计要求已退回。".into());
                                        persist_session = true;
                                    }
                                }
                            });
                        });
                        if persist_session {
                            if let Err(error) = self.design_session_store.save_snapshot(session) {
                                self.design_session_error = Some(format!("评审状态已更新，但快照保存失败：{error}"));
                            }
                        }
                    }
                    if let Some(error) = &self.design_session_error {
                        ui.label(egui::RichText::new(error).color(Color32::from_rgb(120, 190, 230)));
                    }
                    ui.separator();
                    ui.heading("自然语言需求 → 类型化 CAD 命令 → 隔离 B-Rep 预览");
                    ui.label(egui::RichText::new("已接入 OpenAI 兼容模型接口；Agent 可读取原生 Feature Tree、提出已有特征参数修改并调用 OCCT 验证。新特征创建仍走下方类型化计划与隔离预览；模型修改必须经用户审批。").weak());
                    ui.label("当前支持：多 Body、OCCT Boolean、Extrude / Revolve / Sweep / Loft / Pocket、孔阵列、Fillet / Chamfer / Shell；特征历史按 Body 管理。长度单位必须明确声明 mm、cm 或 m。");
                    ui.label(format!("当前捕获的原生边选择：{} 条。圆角/倒角不会猜测边；请先在视口选择实体边。", self.native_selected_edge_references.len()));
                    let response = ui.add(egui::TextEdit::multiline(&mut self.ai_prompt)
                        .hint_text("例如：长方体 宽=80mm 高=60mm 深=20mm 开孔半径=8mm 孔深=12mm 孔中心X=15mm 孔中心Y=-10mm\n多孔示例：孔1X=-20mm 孔1Y=0mm 孔1半径=5mm 孔1深度=10mm 孔2X=20mm 孔2Y=0mm 孔2半径=5mm 孔2深度=15mm\n线性阵列：线性孔阵列 数量=4 间距=20mm 方向=X 起点X=-30mm 起点Y=0mm 孔半径=4mm 孔深=12mm\n圆周阵列：圆周孔阵列 数量=6 分布半径=35mm 起始角=30deg 孔半径=4mm 孔深=10mm\n长圆孔：长圆孔长度=40mm 长圆孔宽度=10mm 槽深=12mm 槽中心X=5mm 槽中心Y=0mm 槽方向角=30deg\n放样：截面1宽=40mm 截面1高=30mm 截面1Z=0mm 截面2宽=25mm 截面2高=20mm 截面2Z=30mm 截面3宽=12mm 截面3高=10mm 截面3Z=60mm（直纹可加“直纹”）\n布尔切除：长方体 宽=80mm 高=55mm 深=35mm 布尔切除 工具宽=20mm 工具高=15mm 工具深=25mm 工具中心x=5mm 工具中心y=0mm（也支持布尔合并/布尔交集）\n选中实体边后：圆角 半径=2mm\n选中实体边后：倒角 距离=1.5mm")
                        .desired_rows(4).desired_width(f32::INFINITY));
                    if response.changed() { self.ai_preview = None; }
                    ui.horizontal(|ui| {
                        if ui.button("解析并生成计划").clicked() { parse_plan = true; }
                        if ui.add_enabled(!self.agent_provider_busy && self.agent_proposal.is_none() && self.agent_sketch_proposal.is_none() && self.agent_sketch_geometry_proposal.is_none() && self.agent_sketch_creation_proposal.is_none() && self.agent_sketch_solid_proposal.is_none() && !self.agent_plan_active, egui::Button::new("发送给 AI 模型")).clicked() { start_agent = true; }
                        if ui.button("清空").clicked() {
                            self.ai_prompt.clear(); self.ai_plan = None; self.ai_plan_error = None; self.ai_preview = None; self.agent_plan_active = false;
                        }
                    });
                    ui.label(egui::RichText::new(
                        "模型可生成原生拉伸、孔/槽、阵列、Boolean、Loft 计划，修改 Feature 参数，创建原生 Sketch Feature，向现有 Sketch 添加点/线/圆/圆弧，提出草图约束，并从现有 Sketch 生成 Extrude/Revolve/Pocket；所有实体和几何仍由 RAi/OCCT 执行。"
                    ).weak().small());
                    if self.agent_provider_busy {
                        ui.label("模型请求进行中…（网络请求在后台线程执行）");
                    }
                    if let Some(status) = &self.agent_status {
                        ui.label(egui::RichText::new(status).weak());
                    }
                    if let Some(error) = &self.agent_error {
                        ui.colored_label(Color32::from_rgb(230, 120, 105), error);
                    }
                    if !self.agent_response.is_empty() {
                        ui.group(|ui| {
                            ui.strong("AI 回复");
                            ui.label(&self.agent_response);
                        });
                    }
                    if let Some(proposal) = &self.agent_proposal {
                        ui.group(|ui| {
                            ui.strong(format!("待审批修改 · {} 项 · 影响 {} 个 Feature", proposal.changes.len(), proposal.impacted_feature_ids.len()));
                            for (feature_id, field, expression) in &proposal.changes {
                                ui.label(format!("{feature_id} · {field} = {expression}"));
                            }
                            ui.label(format!("目标文档修订：{}", proposal.expected_revision));
                            ui.horizontal(|ui| {
                                if ui.button("批准并应用原生事务").clicked() { approve_agent = true; }
                                if ui.button("拒绝提案").clicked() { reject_agent = true; }
                            });
                        });
                    }

                    if let Some(proposal) = &self.agent_sketch_solid_proposal {
                        ui.group(|ui| {
                            ui.strong(format!("待审批原生实体特征 · {}", proposal.operation));
                            ui.label(format!("Body：{} · Sketch：{}", proposal.body_id, proposal.sketch_feature_id));
                            ui.label(format!("参数：{} {}", proposal.distance_or_angle, if proposal.operation == "revolve" { "deg" } else { "mm" }));
                            if let Some(axis) = &proposal.axis {
                                ui.label(format!("旋转轴：origin={:?} direction={:?}", axis.origin, axis.direction));
                            }
                            ui.label(format!("文档修订：{}", proposal.expected_revision));
                            ui.label("批准后调用现有原生建模事务，重算由 OCCT 完成；拒绝或版本过期不会修改模型。");
                            ui.horizontal(|ui| {
                                if ui.button("批准并创建原生特征").clicked() { approve_sketch_solid_agent = true; }
                                if ui.button("拒绝实体特征").clicked() { reject_sketch_solid_agent = true; }
                            });
                        });
                    }
                    if let Some(proposal) = &self.agent_topology_modifier_proposal {
                        ui.group(|ui| {
                            ui.strong(format!("待审批原生拓扑特征 · {}", proposal.operation));
                            ui.label(format!("Body：{} · 来源 Feature：{}", proposal.body_id, proposal.source_feature_id));
                            ui.label(format!("持久拓扑引用：{} 个 · 类型：{}", proposal.references.len(),
                                if proposal.operation == "shell" { "Face" } else { "Edge" }));
                            ui.label(format!("参数：{} mm · 文档修订：{}", proposal.value_mm, proposal.expected_revision));
                            ui.label("批准后通过 RAi 原生 Feature Tree 调用 OCCT；引用歧义、过期或重算失败均拒绝提交。");
                            ui.horizontal(|ui| {
                                if ui.button("批准并应用拓扑特征").clicked() { approve_topology_modifier_agent = true; }
                                if ui.button("拒绝拓扑特征").clicked() { reject_topology_modifier_agent = true; }
                            });
                        });
                    }
                    if let Some(proposal) = &self.agent_sketch_creation_proposal {
                        ui.group(|ui| {
                            ui.strong(format!("待审批新建 Sketch · {} / {}", proposal.body_id, proposal.feature_id));
                            ui.label(format!("名称：{} · 基准面：{:?}", proposal.name, proposal.sketch.plane));
                            ui.label(format!("几何实体：{} 个", proposal.sketch.entities.len()));
                            for entity in &proposal.sketch.entities {
                                ui.label(format!("{}：{:?}", entity.id, entity.geometry));
                            }
                            ui.label(format!("求解器诊断：{:?}", proposal.solve_report));
                            ui.horizontal(|ui| {
                                if ui.button("批准创建原生 Sketch").clicked() { approve_sketch_creation_agent = true; }
                                if ui.button("拒绝新建 Sketch").clicked() { reject_sketch_creation_agent = true; }
                            });
                        });
                    }
                    if let Some(proposal) = &self.agent_sketch_geometry_proposal {
                        ui.group(|ui| {
                            ui.strong(format!("待审批草图几何 · {} · {} 个实体", proposal.feature_id, proposal.entities.len()));
                            ui.label(format!("文档修订：{}", proposal.expected_revision));
                            for entity in &proposal.entities {
                                ui.label(format!("{}：{:?}", entity.id, entity.geometry));
                            }
                            ui.label(format!("求解器诊断：{:?}", proposal.solve_report));
                            ui.horizontal(|ui| {
                                if ui.button("批准并添加草图几何").clicked() { approve_sketch_geometry_agent = true; }
                                if ui.button("拒绝草图几何").clicked() { reject_sketch_geometry_agent = true; }
                            });
                        });
                    }
                    if let Some(proposal) = &self.agent_sketch_proposal {
                        ui.group(|ui| {
                            ui.strong(format!("待审批草图约束 · {} · {}", proposal.feature_id, proposal.constraint_id));
                            ui.label(format!("约束类型：{:?}", proposal.constraint.kind));
                            ui.label(format!("关联实体：{}", proposal.constraint.entities.join("、")));
                            if let Some(value) = &proposal.constraint.value {
                                ui.label(format!("驱动尺寸：{value:?}"));
                            }
                            ui.label(format!("文档修订：{}", proposal.expected_revision));
                            ui.label(format!("求解器诊断：{:?}", proposal.solve_report));
                            ui.label("约束只在草图副本上预求解；批准后才替换原生 Sketch 并触发 OCCT 下游重算。");
                            ui.horizontal(|ui| {
                                if ui.button("批准并应用草图约束").clicked() { approve_sketch_agent = true; }
                                if ui.button("拒绝草图约束").clicked() { reject_sketch_agent = true; }
                            });
                        });
                    }
                    if let Some(error) = &self.ai_plan_error {
                        ui.colored_label(Color32::from_rgb(230, 120, 105), error);
                    }
                    if let Some(plan) = &self.ai_plan {
                        ui.separator();
                        ui.strong("计划摘要");
                        match &plan.request.intent {
                            ai::ModelingIntent::RectangularExtrusionWithBooleanTool {
                                width_mm, height_mm, depth_mm, tool_width_mm, tool_height_mm, tool_depth_mm,
                                tool_center_x_mm, tool_center_y_mm, operation,
                            } => {
                                egui::Grid::new("rai_ai_plan_dimensions").striped(true).show(ui, |ui| {
                                    ui.label("主体"); ui.monospace(format!("{width_mm:.3} × {height_mm:.3} × {depth_mm:.3} mm")); ui.end_row();
                                    ui.label("工具"); ui.monospace(format!("{tool_width_mm:.3} × {tool_height_mm:.3} × {tool_depth_mm:.3} mm")); ui.end_row();
                                    ui.label("工具中心"); ui.monospace(format!("({tool_center_x_mm:.3}, {tool_center_y_mm:.3}) mm")); ui.end_row();
                                    ui.label("Boolean 操作"); ui.monospace(format!("{operation:?} · OCCT")); ui.end_row();
                                    ui.label("估算体积"); ui.monospace(format!("{:.3} mm³（估算）", plan.volume_mm3)); ui.end_row();
                                });
                            }
                            ai::ModelingIntent::RectangularExtrusionWithThroughAllPocket { width_mm, height_mm, depth_mm, hole_radius_mm, hole_center_x_mm, hole_center_y_mm } => {
                                egui::Grid::new("rai_ai_plan_dimensions").striped(true).show(ui, |ui| {
                                    ui.label("主体尺寸"); ui.monospace(format!("{width_mm:.3} × {height_mm:.3} × {depth_mm:.3} mm")); ui.end_row();
                                    ui.label("贯穿孔半径"); ui.monospace(format!("{hole_radius_mm:.3} mm")); ui.end_row();
                                    ui.label("孔中心"); ui.monospace(format!("({hole_center_x_mm:.3}, {hole_center_y_mm:.3}) mm")); ui.end_row();
                                    ui.label("切除方式"); ui.monospace("OCCT ThroughAll Pocket"); ui.end_row();
                                    ui.label("估算剩余体积"); ui.monospace(format!("{:.3} mm³（估算）", plan.volume_mm3)); ui.end_row();
                                });
                            }
                            ai::ModelingIntent::RectangularExtrusion { width_mm, height_mm, depth_mm } => {
                                egui::Grid::new("rai_ai_plan_dimensions").striped(true).show(ui, |ui| {
                                    ui.label("宽度"); ui.monospace(format!("{width_mm:.3} mm")); ui.end_row();
                                    ui.label("高度"); ui.monospace(format!("{height_mm:.3} mm")); ui.end_row();
                                    ui.label("拉伸深度"); ui.monospace(format!("{depth_mm:.3} mm")); ui.end_row();
                                    ui.label("理论体积"); ui.monospace(format!("{:.3} mm³", plan.volume_mm3)); ui.end_row();
                                });
                            }
                            ai::ModelingIntent::RectangularExtrusionWithCircularPocket {
                                width_mm, height_mm, depth_mm, hole_radius_mm, pocket_depth_mm, hole_center_x_mm, hole_center_y_mm,
                            } => {
                                egui::Grid::new("rai_ai_plan_dimensions").striped(true).show(ui, |ui| {
                                    ui.label("底座宽度"); ui.monospace(format!("{width_mm:.3} mm")); ui.end_row();
                                    ui.label("底座高度"); ui.monospace(format!("{height_mm:.3} mm")); ui.end_row();
                                    ui.label("拉伸深度"); ui.monospace(format!("{depth_mm:.3} mm")); ui.end_row();
                                    ui.label("孔半径"); ui.monospace(format!("{hole_radius_mm:.3} mm")); ui.end_row();
                                    ui.label("孔中心 X"); ui.monospace(format!("{hole_center_x_mm:.3} mm")); ui.end_row();
                                    ui.label("孔中心 Y"); ui.monospace(format!("{hole_center_y_mm:.3} mm")); ui.end_row();
                                    ui.label("Pocket 深度"); ui.monospace(format!("{pocket_depth_mm:.3} mm")); ui.end_row();
                                    ui.label("估算剩余体积"); ui.monospace(format!("{:.3} mm³", plan.volume_mm3)); ui.end_row();
                                });
                            }
                            ai::ModelingIntent::RectangularExtrusionWithRectangularPocket {
                                width_mm, height_mm, depth_mm, pocket_width_mm, pocket_height_mm,
                                pocket_depth_mm, center_x_mm, center_y_mm, angle_degrees,
                            } => {
                                egui::Grid::new("rai_ai_plan_dimensions").striped(true).show(ui, |ui| {
                                    ui.label("底座"); ui.monospace(format!("{width_mm:.3} × {height_mm:.3} × {depth_mm:.3} mm")); ui.end_row();
                                    ui.label("矩形 Pocket 宽 / 长"); ui.monospace(format!("{pocket_width_mm:.3} / {pocket_height_mm:.3} mm")); ui.end_row();
                                    ui.label("中心"); ui.monospace(format!("({center_x_mm:.3}, {center_y_mm:.3}) mm")); ui.end_row();
                                    ui.label("方向 / 深度"); ui.monospace(format!("{angle_degrees:.3}° / {pocket_depth_mm:.3} mm")); ui.end_row();
                                    ui.label("估算剩余体积"); ui.monospace(format!("{:.3} mm³", plan.volume_mm3)); ui.end_row();
                                });
                            }
                            ai::ModelingIntent::RectangularExtrusionWithCounterborePocket {
                                width_mm, height_mm, depth_mm, pilot_radius_mm, pilot_depth_mm,
                                counterbore_radius_mm, counterbore_depth_mm, center_x_mm, center_y_mm,
                            } => {
                                egui::Grid::new("rai_ai_plan_dimensions").striped(true).show(ui, |ui| {
                                    ui.label("底座"); ui.monospace(format!("{width_mm:.3} × {height_mm:.3} × {depth_mm:.3} mm")); ui.end_row();
                                    ui.label("底孔半径 / 总深度"); ui.monospace(format!("{pilot_radius_mm:.3} / {pilot_depth_mm:.3} mm")); ui.end_row();
                                    ui.label("沉孔半径 / 深度"); ui.monospace(format!("{counterbore_radius_mm:.3} / {counterbore_depth_mm:.3} mm")); ui.end_row();
                                    ui.label("共同中心"); ui.monospace(format!("({center_x_mm:.3}, {center_y_mm:.3}) mm")); ui.end_row();
                                    ui.label("估算剩余体积"); ui.monospace(format!("{:.3} mm³", plan.volume_mm3)); ui.end_row();
                                });
                            }
                            ai::ModelingIntent::RectangularExtrusionWithSlotPocket {
                                width_mm, height_mm, depth_mm, slot_length_mm, slot_width_mm, slot_depth_mm,
                                center_x_mm, center_y_mm, angle_degrees,
                            } => {
                                egui::Grid::new("rai_ai_plan_dimensions").striped(true).show(ui, |ui| {
                                    ui.label("底座"); ui.monospace(format!("{width_mm:.3} × {height_mm:.3} × {depth_mm:.3} mm")); ui.end_row();
                                    ui.label("长圆孔总长 / 宽度"); ui.monospace(format!("{slot_length_mm:.3} / {slot_width_mm:.3} mm")); ui.end_row();
                                    ui.label("孔中心"); ui.monospace(format!("({center_x_mm:.3}, {center_y_mm:.3}) mm")); ui.end_row();
                                    ui.label("方向 / Pocket 深度"); ui.monospace(format!("{angle_degrees:.3}° / {slot_depth_mm:.3} mm")); ui.end_row();
                                    ui.label("估算剩余体积"); ui.monospace(format!("{:.3} mm³", plan.volume_mm3)); ui.end_row();
                                });
                            }
                            ai::ModelingIntent::RectangularExtrusionWithMultiplePockets { width_mm, height_mm, depth_mm, pockets } => {
                                egui::Grid::new("rai_ai_plan_dimensions").striped(true).show(ui, |ui| {
                                    ui.label("底座"); ui.monospace(format!("{width_mm:.3} × {height_mm:.3} × {depth_mm:.3} mm")); ui.end_row();
                                    ui.label("Pocket 数量"); ui.monospace(format!("{}", pockets.len())); ui.end_row();
                                    for (index, hole) in pockets.iter().enumerate() {
                                        ui.label(format!("孔 {} 圆心", index + 1)); ui.monospace(format!("({:.3}, {:.3}) mm", hole.center_x_mm, hole.center_y_mm)); ui.end_row();
                                        ui.label(format!("孔 {} 半径 / 深度", index + 1)); ui.monospace(format!("{:.3} / {:.3} mm", hole.radius_mm, hole.depth_mm)); ui.end_row();
                                    }
                                    ui.label("估算剩余体积"); ui.monospace(format!("{:.3} mm³", plan.volume_mm3)); ui.end_row();
                                });
                            }
                            ai::ModelingIntent::LoftedRectangularSections { sections, ruled } => {
                                ui.label(format!("Loft 截面数量：{}，模式：{}", sections.len(), if *ruled { "直纹" } else { "平滑" }));
                                for (index, section) in sections.iter().enumerate() {
                                    ui.label(format!("截面 {}：{:.3} × {:.3} mm，Z={:.3} mm", index + 1, section.width_mm, section.height_mm, section.z_mm));
                                }
                                ui.label(format!("梯形积分体积估算：{:.3} mm³", plan.volume_mm3));
                            }
                            ai::ModelingIntent::FilletSelectedEdges { .. } | ai::ModelingIntent::ChamferSelectedEdges { .. } => {}
                        }
                        match &plan.request.intent {
                            ai::ModelingIntent::FilletSelectedEdges { radius_mm } => { ui.label(format!("圆角半径：{radius_mm:.3} mm")); ui.label(format!("持久边引用：{} 条", plan.selected_topology.len())); }
                            ai::ModelingIntent::ChamferSelectedEdges { distance_mm } => { ui.label(format!("倒角距离：{distance_mm:.3} mm")); ui.label(format!("持久边引用：{} 条", plan.selected_topology.len())); }
                            ai::ModelingIntent::RectangularExtrusion { .. }
                            | ai::ModelingIntent::RectangularExtrusionWithCircularPocket { .. }
                            | ai::ModelingIntent::RectangularExtrusionWithThroughAllPocket { .. }
                            | ai::ModelingIntent::RectangularExtrusionWithMultiplePockets { .. }
                            | ai::ModelingIntent::RectangularExtrusionWithSlotPocket { .. }
                            | ai::ModelingIntent::RectangularExtrusionWithCounterborePocket { .. }
                            | ai::ModelingIntent::RectangularExtrusionWithRectangularPocket { .. }
                            | ai::ModelingIntent::LoftedRectangularSections { .. } => {}
                        }
                        ui.strong("拟执行特征步骤");
                        for (index, step) in plan.feature_steps.iter().enumerate() { ui.label(format!("{}. {step}", index + 1)); }
                        ui.strong("显式假设与边界");
                        for assumption in &plan.request.assumptions { ui.label(format!("• {assumption}")); }
                        ui.horizontal(|ui| {
                            if ui.button("执行隔离 B-Rep 预览").clicked() { preview_plan = true; }
                            if ui.add_enabled(self.ai_preview.is_some(), egui::Button::new("确认并应用到当前模型")).clicked() { apply_plan = true; }
                        });
                        if let Some(preview) = &self.ai_preview {
                            ui.separator();
                            ui.strong("隔离预览结果");
                            egui::Grid::new("rai_ai_preview_result").striped(true).show(ui, |ui| {
                                if let Some(step) = preview.steps.last() {
                                    ui.label("最终 OCCT 实体体积"); ui.monospace(format!("{:.3} mm³", step.volume_mm3)); ui.end_row();
                                    ui.label("包围盒最小点"); ui.monospace(format!("{:.3}, {:.3}, {:.3}", step.bounds[0][0], step.bounds[0][1], step.bounds[0][2])); ui.end_row();
                                    ui.label("包围盒最大点"); ui.monospace(format!("{:.3}, {:.3}, {:.3}", step.bounds[1][0], step.bounds[1][1], step.bounds[1][2])); ui.end_row();
                                }
                                ui.label("步骤数"); ui.monospace(preview.steps.len().to_string()); ui.end_row();
                                ui.label("文档版本"); ui.monospace(format!("{} → {}", preview.source_revision, preview.result_revision)); ui.end_row();
                                for step in &preview.steps {
                                    ui.label(format!("步骤 {} · {}", step.index, step.label));
                                    ui.monospace(format!("{:.3} mm³", step.volume_mm3)); ui.end_row();
                                }
                            });
                            ui.label(egui::RichText::new("应用前会再次检查文档版本；如果预览后文档发生变化，必须重新预览。").weak());
                        }
                    } else {
                        ui.separator();
                        ui.label("尚无计划。缺少尺寸、单位或不支持的意图都会明确报错，不会猜测。");
                    }
                    ui.separator();
                    ui.label(egui::RichText::new("安全边界：AI 只编译为白名单 CadPlan；完整计划在克隆会话中逐步预览；确认后在隔离副本中整批执行，全部成功才提交。").weak().size(11.0));
                });
            if start_agent { self.start_agent_from_prompt(); }
            if approve_agent { self.approve_agent_proposal(); }
            if reject_agent { self.reject_agent_proposal(); }
            if approve_sketch_agent { self.approve_agent_sketch_proposal(); }
            if reject_sketch_agent { self.reject_agent_sketch_proposal(); }
            if approve_sketch_geometry_agent { self.approve_agent_sketch_geometry_proposal(); }
            if reject_sketch_geometry_agent { self.reject_agent_sketch_geometry_proposal(); }
            if approve_sketch_creation_agent { self.approve_agent_sketch_creation_proposal(); }
            if reject_sketch_creation_agent { self.reject_agent_sketch_creation_proposal(); }
            if approve_sketch_solid_agent { self.approve_agent_sketch_solid_proposal(); }
            if reject_sketch_solid_agent { self.reject_agent_sketch_solid_proposal(); }
            if approve_topology_modifier_agent { self.approve_agent_topology_modifier_proposal(); }
            if reject_topology_modifier_agent { self.reject_agent_topology_modifier_proposal(); }
            if parse_plan {
                match ai::plan_from_text_with_selection(&self.ai_prompt, &self.native_selected_edge_references) {
                    Ok(plan) => {
                        let purpose = plan.request.source_text.clone();
                        let envelope = match &plan.request.intent {
                            ai::ModelingIntent::RectangularExtrusion { width_mm, height_mm, depth_mm }
                            | ai::ModelingIntent::RectangularExtrusionWithThroughAllPocket { width_mm, height_mm, depth_mm, .. }
                            | ai::ModelingIntent::RectangularExtrusionWithCircularPocket { width_mm, height_mm, depth_mm, .. }
                            | ai::ModelingIntent::RectangularExtrusionWithMultiplePockets { width_mm, height_mm, depth_mm, .. }
                            | ai::ModelingIntent::RectangularExtrusionWithRectangularPocket { width_mm, height_mm, depth_mm, .. }
                            | ai::ModelingIntent::RectangularExtrusionWithCounterborePocket { width_mm, height_mm, depth_mm, .. }
                            | ai::ModelingIntent::RectangularExtrusionWithSlotPocket { width_mm, height_mm, depth_mm, .. }
                            | ai::ModelingIntent::RectangularExtrusionWithBooleanTool { width_mm, height_mm, depth_mm, .. } =>
                                Some(ai::Envelope { x: *width_mm, y: *height_mm, z: *depth_mm, unit: ai::RequirementUnit::Millimeter }),
                            ai::ModelingIntent::CircularExtrusion { radius_mm, depth_mm } =>
                                Some(ai::Envelope { x: radius_mm * 2.0, y: radius_mm * 2.0, z: *depth_mm, unit: ai::RequirementUnit::Millimeter }),
                            ai::ModelingIntent::LoftedRectangularSections { sections, .. } if !sections.is_empty() => {
                                let max_x = sections.iter().map(|v| v.width_mm).fold(0.0_f64, f64::max);
                                let max_y = sections.iter().map(|v| v.height_mm).fold(0.0_f64, f64::max);
                                let min_z = sections.iter().map(|v| v.z_mm).fold(f64::INFINITY, f64::min);
                                let max_z = sections.iter().map(|v| v.z_mm).fold(f64::NEG_INFINITY, f64::max);
                                Some(ai::Envelope { x: max_x, y: max_y, z: max_z - min_z, unit: ai::RequirementUnit::Millimeter })
                            }
                            _ => None,
                        };
                        let id = format!("design-{}", std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
                        let requirements = ai::EngineeringRequirements {
                            purpose,
                            envelope,
                            acceptance_criteria: vec![
                                "OCCT B-Rep 必须有效且实体体积为正数".into(),
                                "最终几何必须通过隔离预览并与用户确认的原生命令计划一致".into(),
                            ],
                            ..Default::default()
                        };
                        let mut session = ai::DesignSession::new(id, "AI 机械设计".into(), requirements);
                        match session.submit_for_review() {
                            Ok(()) => self.design_session_error = Some("已根据解析出的 CAD 计划建立工程会话并提交评审；请明确批准后再应用。".into()),
                            Err(errors) => self.design_session_error = Some(errors.join("；")),
                        }
                        if let Err(error) = self.design_session_store.save_snapshot(&session) {
                            self.design_session_error = Some(format!("设计会话已创建，但自动保存失败：{error}"));
                        }
                        self.design_session = Some(session);
                        self.ai_plan = Some(plan); self.ai_plan_error = None; self.ai_preview = None;
                        self.log("AI 计划解析完成：已同步创建工程设计会话、包络要求和验收准则。");
                    }
                    Err(error) => { self.ai_plan = None; self.ai_plan_error = Some(error.to_string()); self.ai_preview = None; }
                }
            }
            if preview_plan {
                if let Some(plan) = &self.ai_plan {
                    match plan.to_plan().preview(&self.native_modeling) {
                        Ok(preview) => {
                            self.ai_preview = Some(preview);
                            self.ai_plan_error = None;
                            self.status = format!("AI 隔离预览通过：{} 个步骤，最终 OCCT 体积 {:.3} mm³；活动文档未修改。", preview.steps.len(), preview.steps.last().map_or(0.0, |step| step.volume_mm3));
                            self.log(self.status.clone());
                        }
                        Err(error) => { self.ai_preview = None; self.ai_plan_error = Some(format!("隔离预览失败：{error}")); }
                    }
                }
            }
            if apply_plan {
                if let (Some(plan), Some(preview)) = (&self.ai_plan, self.ai_preview.clone()) {
                    if self.design_session.as_ref().map(|session| session.status) != Some(ai::DesignSessionStatus::Approved) {
                        self.ai_plan_error = Some("应用已阻止：请先提交工程评审，并明确批准当前设计会话。".into());
                    } else if preview.source_revision != self.native_modeling.document.revision {
                        self.ai_preview = None;
                        self.ai_plan_error = Some("预览已过期：原生文档版本发生变化，请重新执行隔离预览。".into());
                    } else if let Err(error) = ai::NativePlanGraph::from_request(&plan.request, &plan.selected_topology) {
                        self.ai_preview = None;
                        self.ai_plan_error = Some(format!("原生 CAD 计划依赖/参数校验未通过，已阻止提交：{error}"));
                    } else {
                        let command_plan = plan.to_plan();
                        match command_plan.apply_preview(&mut self.native_modeling, &preview) {
                            Ok(solid) => {
                                self.apply_native_solid(solid);
                                let lifecycle_result = if let Some(design) = self.design_session.as_mut() {
                                    match ai::native_validation::native_snapshot_identity(&self.native_modeling) {
                                        Ok((document_id, revision, model_sha256)) => {
                                            match design.mark_applied(document_id, revision, model_sha256) {
                                                Ok(()) => match ai::validate_applied_design(design, &self.native_modeling) {
                                                    Ok(report) => Ok(format!(
                                                        "OCCT 验证通过：{}/{} 个 Body，有效 B-Rep，总体积 {:.3} mm³，SHA-256 已绑定。",
                                                        report.valid_body_count, report.body_count, report.total_volume_mm3
                                                    )),
                                                    Err(error) => Err(format!("模型已应用，但 OCCT 验证未通过：{error}")),
                                                },
                                                Err(error) => Err(format!("模型已应用，但设计会话应用记录失败：{error}")),
                                            }
                                        }
                                        Err(error) => Err(format!("模型已应用，但原生文档快照计算失败：{error}")),
                                    }
                                } else {
                                    Err("模型已应用，但未找到对应设计会话。".into())
                                };
                                if let Some(design) = self.design_session.as_ref() {
                                    if let Err(error) = self.design_session_store.save_snapshot(design) {
                                        self.design_session_error = Some(format!("设计会话快照保存失败：{error}"));
                                    }
                                }
                                match lifecycle_result {
                                    Ok(summary) => {
                                        self.status = format!("AI 设计已应用并验证：{} 个步骤；{}", preview.steps.len(), summary);
                                    }
                                    Err(error) => {
                                        self.status = format!("AI 设计已应用；验证状态未完成：{error}");
                                    }
                                }
                                self.log(self.status.clone());
                                self.ai_preview = None;
                                if self.agent_plan_active {
                                    self.agent_plan_active = false;
                                    self.agent_messages.push(serde_json::json!({
                                        "role": "system",
                                        "content": format!(
                                            "用户已批准并应用刚才的原生建模计划。当前 RAi 文档 ID={}，修订号={}。{} 请重新读取当前 Feature Tree 和 OCCT 验证结果，再决定下一步；不得重放旧计划。",
                                            self.native_modeling.document.id,
                                            self.native_modeling.document.revision,
                                            self.status
                                        )
                                    }));
                                    self.agent_status = Some("原生模型已提交；正在让 AI 基于最新 Feature Tree 继续工作。".into());
                                    self.start_agent_provider_request(self.agent_messages.clone());
                                } else {
                                    self.show_ai_workspace = false;
                                }
                            }
                            Err(error) => {
                                self.ai_preview = None;
                                self.ai_plan_error = Some(format!("应用失败，原生文档未提交：{error}"));
                            }
                        }
                    }
                }
            }
        }
        if self.show_console {
            egui::Panel::bottom("console").default_size(118.0).resizable(true).show(ui, |ui| {                ui.horizontal(|ui| {
                    ui.strong("运行日志");
                    if ui.small_button("清空").clicked() { self.log.clear(); }
                    if ui.small_button("关闭").clicked() { self.show_console = false; }
                });
                egui::ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
                    for line in &self.log {
                        ui.label(egui::RichText::new(line).monospace().size(11.0).color(Color32::from_rgb(174, 187, 203)));
                    }
                });
            });
        }

        let mut load_selected_native_feature = false;
        let mut commit_native_feature_rename = false;
        let mut cancel_native_feature_rename = false;
        let mut set_native_parameter: Option<(String, String)> = None;
        let mut remove_native_parameter: Option<String> = None;
        let mut set_native_feature_parameter: Option<(String, String, String)> = None;
        let mut commit_native_pattern_edit = false;
        let mut commit_native_shell_edit = false;
        let mut cancel_native_pattern_edit = false;
        let mut delete_selected_native_terminal_feature = false;
        let mut commit_datum_plane_attachment: Option<String> = None;
        let mut delete_datum_plane: Option<String> = None;
        let mut rename_datum_plane: Option<String> = None;
        let mut update_fixed_datum_plane: Option<String> = None;
        let mut set_native_modifier_suppression: Option<(bool, String)> = None;
        let mut preview_cascade_delete_target: Option<String> = None;
        let mut confirm_cascade_delete_target: Option<String> = None;
        egui::Panel::left("model_tree")
            .default_size(185.0)
            .min_size(120.0)
            .max_size(320.0)
            .resizable(true)
            .show(ui, |ui| {
                // Use the panel's actual width; do not constrain the splitter's content.
                ui.set_min_width(0.0);
                let panel_width = ui.available_width().max(1.0);
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 3.0);
                ui.spacing_mut().indent = 10.0;
                section_header(ui, "模型树", |ui| {
                    ui.label(egui::RichText::new(self.models.len().to_string()).weak().size(10.0));
                });
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("⌕").color(Color32::from_rgb(145, 165, 190)));
                    ui.add_sized([(panel_width - 62.0).max(36.0), 21.0],
                        egui::TextEdit::singleline(&mut self.tree_filter)
                            .hint_text("搜索零件、构件或层级…")
                            .margin(egui::Margin::symmetric(6, 3)));
                    if !self.tree_filter.is_empty() && ui.small_button("×").on_hover_text("清除搜索").clicked() {
                        self.tree_filter.clear();
                    }
                });
                ui.horizontal(|ui| {
                    if ui.small_button("全显").on_hover_text("全部显示").clicked() {
                        for model in &mut self.models {
                            model.visible = true;
                        }
                        self.visible_model_count = self.models.len();
                        self.visible_triangles = self.total_triangles;
                        self.mark_all_models_dirty();
                        self.grid_dirty = true;
                        self.geometry_dirty = true;
                        self.render_dirty = true;
                    }
                    if ui.small_button("全隐").on_hover_text("全部隐藏").clicked() {
                        for model in &mut self.models {
                            model.visible = false;
                        }
                        self.visible_model_count = 0;
                        self.visible_triangles = 0;
                        self.selected_model = None;
                        self.selected_face = None;
                        self.selected_edge = None;
                        self.native_selected_edge_indices.clear();
                        self.native_selected_edge_references.clear();
                        self.mark_all_models_dirty();
                        self.grid_dirty = true;
                        self.geometry_dirty = true;
                        self.render_dirty = true;
                    }
                });
                ui.separator();
                let mut tree_actions = Vec::new();
                {
                    if self.model_tree_cache.is_none() {
                        self.model_tree_cache = Some(build_model_tree(&self.models));
                    }
                    let tree = self.model_tree_cache.as_ref().expect("model tree cache initialized");
                    let tree_height = (ui.available_height() * 0.48).clamp(140.0, 360.0);
                    egui::ScrollArea::vertical()
                        .id_salt("model_tree_scroll")
                        .max_height(tree_height)
                        .auto_shrink([true, false])
                        .show(ui, |ui| {
                            draw_model_tree_node(ui, tree, &self.models, self.selected_model, self.tree_filter.trim(), &mut tree_actions);
                        });
                }
                for action in tree_actions {
                    match action {
                        ModelTreeAction::SetVisibility(indices, visible) => {
                            for index in indices {
                                if index >= self.models.len() || self.models[index].visible == visible {
                                    continue;
                                }
                                self.models[index].visible = visible;
                                let triangle_count = self.meshes.get(index).map_or(0, |mesh| mesh.indices.len() / 3);
                                if visible {
                                    self.visible_model_count += 1;
                                    self.visible_triangles += triangle_count;
                                } else {
                                    self.visible_model_count = self.visible_model_count.saturating_sub(1);
                                    self.visible_triangles = self.visible_triangles.saturating_sub(triangle_count);
                                }
                                self.mark_model_dirty(index);
                                if !visible && self.selected_model == Some(index) {
                                    self.selected_model = None;
                                    self.selected_face = None;
                                    self.selected_edge = None;
                                    self.native_selected_edge_indices.clear();
                                    self.native_selected_edge_references.clear();
                                }
                            }
                            self.grid_dirty = true;
                            self.geometry_dirty = true;
                            self.render_dirty = true;
                        }
                        ModelTreeAction::Select(index) if self.models.get(index).is_some_and(|model| model.visible) => {
                            if let Some(previous) = self.selected_model {
                                self.mark_model_dirty(previous);
                            }
                            self.selected_model = Some(index);
                            self.mark_model_dirty(index);
                            self.selected_face = None;
                            self.selected_edge = None;
                            self.native_selected_edge_indices.clear();
                            self.native_selected_edge_references.clear();
                            self.geometry_dirty = true;
                            self.render_dirty = true;
                        }
                        ModelTreeAction::Focus(index) if self.models.get(index).is_some_and(|model| model.visible) => {
                            self.selected_model = Some(index);
                            self.selected_face = None;
                            self.selected_edge = None;
                            self.native_selected_edge_indices.clear();
                            self.native_selected_edge_references.clear();
                            self.fit_selected();
                        }
                        ModelTreeAction::Select(_) | ModelTreeAction::Focus(_) => {}
                    }
                }
                if !self.native_modeling.document.features.is_empty()
                    || !self.native_modeling.document.datum_planes.is_empty()
                {
                    ui.separator();
                    section_header(ui, "原生特征历史", |ui| {
                        ui.label(egui::RichText::new(format!("Rev {}", self.native_modeling.document.revision)).weak().size(10.0));
                    });
                    for body in self.native_modeling.body_tree_entries() {
                        ui.collapsing(format!("▣ {} · {} 特征", body.name, body.feature_count), |ui| {
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(format!("Body ID：{}", body.id.0)).weak().size(10.0));
                                if ui.selectable_label(body.is_active, "设为当前 Body").clicked() {
                                    if let Err(error) = self.native_modeling.activate_body(&body.id) {
                                        self.status = error;
                                    }
                                }
                                if let Some(tip) = &body.tip {
                                    ui.label(egui::RichText::new(format!("Tip：{}", tip.0)).weak().size(10.0));
                                }
                            });
                            if let Ok(snapshot) = self.native_modeling.feature_tree_snapshot_for_body(&body.id) {
                                for entry in snapshot.entries {
                                    if let Some(feature) = self.native_modeling.document.features.get(&entry.id) {
                                        let glyph = match &feature.definition {
                                            cad::FeatureDefinition::Sketch { .. } => "▧",
                                            cad::FeatureDefinition::Pocket { .. } => "⌑",
                                            cad::FeatureDefinition::LinearPocketPattern { .. } => "▦",
                                            cad::FeatureDefinition::CircularPocketPattern { .. } => "◉",
                                            cad::FeatureDefinition::Revolve { .. } => "⟳",
                                            cad::FeatureDefinition::Fillet { .. } => "◜",
                                            cad::FeatureDefinition::Chamfer { .. } => "◢",
                                            cad::FeatureDefinition::Shell { .. } => "▱",
                                            _ => "↥",
                                        };
                                        let selected = self.native_selected_feature_id.as_deref() == Some(entry.id.0.as_str());
                                        let state_glyph = match entry.state {
                                            cad::FeatureState::Dirty => " ◷",
                                            cad::FeatureState::UpToDate => "",
                                            cad::FeatureState::Suppressed => "",
                                            cad::FeatureState::Failed => " ⚠",
                                        };
                                        let label = format!(
                                            "{}{glyph} {}{}{}",
                                            "  ".repeat(entry.depth),
                                            if entry.is_suppressed { "⏸ " } else { "" },
                                            feature.name,
                                            state_glyph,
                                        );
                                        if ui.selectable_label(selected, label).clicked() {
                                            self.native_selected_feature_id = Some(entry.id.0.clone());
                                            let _ = self.native_modeling.activate_body(&body.id);
                                        }
                                    }
                                }
                            }
                        });
                    }
                    ui.separator();
                    section_header(ui, "全局参数", |ui| {
                        ui.label(egui::RichText::new(format!("{} 个", self.native_modeling.document.parameters.len())).weak().size(10.0));
                    });
                    let named_parameters: Vec<(String, String)> = self.native_modeling.document.parameters.iter()
                        .map(|(name, expression)| (name.clone(), expression.clone())).collect();
                    if named_parameters.is_empty() {
                        ui.label(egui::RichText::new("尚无命名参数。可用 wall = 20 mm、angle = 90 deg 等表达式驱动特征尺寸。").weak().size(10.0));
                    }
                    for (name, expression) in named_parameters {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(&name).strong().size(11.0));
                            let value = self.native_parameter_edit_text.entry(name.clone()).or_insert(expression);
                            ui.add(egui::TextEdit::singleline(value).desired_width((panel_width - 112.0).max(70.0)));
                            if ui.small_button("应用").clicked() {
                                set_native_parameter = Some((name.clone(), value.clone()));
                            }
                            if ui.small_button("×").on_hover_text("删除参数").clicked() {
                                remove_native_parameter = Some(name.clone());
                            }
                        });
                    }
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.native_parameter_name_text)
                            .hint_text("参数名").desired_width(72.0));
                        ui.add(egui::TextEdit::singleline(&mut self.native_parameter_expression_text)
                            .hint_text("表达式，如 20 mm").desired_width((panel_width - 150.0).max(70.0)));
                    });
                    if ui.button("＋ 新建 / 更新参数").clicked() {
                        set_native_parameter = Some((
                            self.native_parameter_name_text.trim().to_string(),
                            self.native_parameter_expression_text.clone(),
                        ));
                    }
                    ui.label(egui::RichText::new("单位：mm / cm / m / in / ft；deg / rad。参数支持前向引用和算术依赖。").weak().size(9.0));

                    let construction_planes = self.native_modeling.datum_plane_tree_entries();
                    if !construction_planes.is_empty() {
                        ui.add_space(4.0);
                        ui.label(egui::RichText::new("构造几何").weak().size(10.0));
                        for plane in construction_planes {
                            let consumers = plane.referenced_sketches.len();
                            let selected = self.native_selected_datum_plane_id.as_deref() == Some(plane.id.as_str());
                            ui.horizontal(|ui| {
                                if ui.selectable_label(selected, format!("▱ {}", plane.name)).clicked() {
                                    self.native_selected_datum_plane_id = Some(plane.id.clone());
                                    self.native_datum_name_text = plane.name.clone();
                                    self.native_datum_origin_text = std::array::from_fn(|axis| format!("{:.6}", plane.origin[axis]));
                                    if let Some(attachment) = self.native_modeling.document.datum_plane_attachments.get(&plane.id) {
                                        self.native_datum_offset_text = format!("{:.6}", attachment.offset_mm);
                                        self.native_datum_rotation_text = format!("{:.6}", attachment.rotation_degrees);
                                    }
                                }
                                if let Some(attachment) = self.native_modeling.document.datum_plane_attachments.get(&plane.id) {
                                    ui.label(egui::RichText::new(format!(
                                        "{} · {:+.3} mm · {:+.2}°", attachment.parent_id, attachment.offset_mm, attachment.rotation_degrees
                                    )).weak().size(10.0));
                                } else {
                                    ui.label(egui::RichText::new("固定基准").weak().size(10.0));
                                }
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    ui.label(egui::RichText::new(format!("{consumers} 引用")).weak().size(10.0));
                                });
                            });
                        }
                        if let Some(id) = self.native_selected_datum_plane_id.clone() {
                            if let Some(plane) = self.native_modeling.document.datum_planes.get(&id) {
                                ui.separator();
                                ui.strong(format!("基准面属性 · {}", plane.name));
                                ui.label(format!("ID：{id}"));
                                ui.horizontal(|ui| {
                                    ui.label("名称");
                                    ui.text_edit_singleline(&mut self.native_datum_name_text);
                                    if ui.button("重命名").clicked() {
                                        rename_datum_plane = Some(id.clone());
                                    }
                                });
                                if let Some(attachment) = self.native_modeling.document.datum_plane_attachments.get(&id) {
                                    ui.label(format!("父基准面：{}", attachment.parent_id));
                                    ui.horizontal(|ui| {
                                        ui.label("法向偏移 mm");
                                        ui.text_edit_singleline(&mut self.native_datum_offset_text);
                                    });
                                    ui.horizontal(|ui| {
                                        ui.label("平面旋转 °");
                                        ui.text_edit_singleline(&mut self.native_datum_rotation_text);
                                    });
                                    if ui.button("应用基准面关系").clicked() {
                                        commit_datum_plane_attachment = Some(id.clone());
                                    }
                                } else {
                                    ui.label("固定基准面 · 世界坐标");
                                    ui.horizontal(|ui| {
                                        for (axis, label) in ["X", "Y", "Z"].into_iter().enumerate() {
                                            ui.label(label);
                                            ui.add(egui::TextEdit::singleline(&mut self.native_datum_origin_text[axis]).desired_width(58.0));
                                        }
                                    });
                                    if ui.button("应用基准面原点").clicked() {
                                        update_fixed_datum_plane = Some(id.clone());
                                    }
                                }
                                if ui.button("删除基准面").clicked() {
                                    delete_datum_plane = Some(id.clone());
                                }
                                ui.label(egui::RichText::new(format!("引用草图：{}", self.native_modeling.datum_plane_tree_entries().iter().find(|p| p.id == id).map(|p| p.referenced_sketches.len()).unwrap_or(0))).weak().size(10.0));
                            }
                        }
                    }
                    if let Some(selected_id) = self.native_selected_feature_id.clone() {
                        if let Some(feature) = self.native_modeling.document.features.get(
                            &cad::feature::FeatureId::new(selected_id.clone())
                        ) {
                            ui.separator();
                            ui.strong(format!("特征属性 · {}", feature.name));
                            ui.label(format!("ID：{}", feature.id.0));
                            if self.native_feature_rename_id.as_deref() == Some(selected_id.as_str()) {
                                ui.horizontal(|ui| {
                                    ui.label("新名称");
                                    ui.text_edit_singleline(&mut self.native_feature_rename_text);
                                });
                                ui.horizontal(|ui| {
                                    if ui.button("确认重命名").clicked() { commit_native_feature_rename = true; }
                                    if ui.button("取消").clicked() { cancel_native_feature_rename = true; }
                                });
                            } else if ui.button("重命名特征").clicked() {
                                self.native_feature_rename_id = Some(selected_id.clone());
                                self.native_feature_rename_text = feature.name.clone();
                            }

                            ui.label(format!("Body：{}", feature.body.0));
                            ui.label(format!("状态：{:?}{}", feature.state,
                                if feature.suppressed { " · 已抑制" } else { "" }));
                            let dependencies = feature.definition.dependencies().iter()
                                .map(|id| self.native_modeling.document.features.get(id)
                                    .map(|node| node.name.clone()).unwrap_or_else(|| id.0.clone()))
                                .collect::<Vec<_>>();
                            ui.label(format!("依赖：{}", if dependencies.is_empty() {
                                "无".to_string()
                            } else { dependencies.join("、") }));
                            let parameter_text = match &feature.definition {
                                cad::FeatureDefinition::Extrude { distance, .. } =>
                                    format!("拉伸距离：{distance:?}"),
                                cad::FeatureDefinition::Revolve { angle, axis, .. } =>
                                    format!("旋转角度：{angle:?} · 轴原点 {:?} · 方向 {:?}", axis.origin, axis.direction),
                                cad::FeatureDefinition::Pocket { depth, extent, .. } =>
                                    match extent {
                                        cad::PocketExtent::Blind => format!("盲孔切除 · 深度：{depth:?}"),
                                        cad::PocketExtent::ThroughAll => "贯穿切除 · 自动贯穿目标实体".to_string(),
                                        cad::PocketExtent::UpToFace => "面终止切除 · 关联持久面引用".to_string(),
                                    },
                                cad::FeatureDefinition::Hole { diameter, depth, extent, .. } =>
                                    format!("孔：Ø{diameter:?} · 深度 {depth:?} · 范围 {extent:?}"),
                                cad::FeatureDefinition::Counterbore { diameter, depth, .. } =>
                                    format!("沉孔：Ø{diameter:?} · 深度 {depth:?}"),
                                cad::FeatureDefinition::Countersink { hole_diameter, outer_diameter, included_angle, .. } =>
                                    format!("沉头孔：底孔 Ø{hole_diameter:?} · 大端 Ø{outer_diameter:?} · 全角 {included_angle:?}"),
                                cad::FeatureDefinition::LinearPocketPattern { depth, count, spacing, direction, .. } =>
                                    format!("线性阵列：{count} 个 · 间距 {spacing:?} · 深度 {depth:?} · 方向 {direction:?}"),
                                cad::FeatureDefinition::CircularPocketPattern { depth, count, center, .. } =>
                                    format!("圆周阵列：{count} 个 · 深度 {depth:?} · 中心 {center:?} · 等角度 360°"),
                                cad::FeatureDefinition::Fillet { radius, edges, .. } =>
                                    format!("圆角半径：{radius:?} · 持久边引用：{} 条", edges.len()),
                                cad::FeatureDefinition::Chamfer { distance, edges, .. } =>
                                    format!("倒角距离：{distance:?} · 持久边引用：{} 条", edges.len()),
                                cad::FeatureDefinition::Shell { thickness, faces, .. } =>
                                    format!("抽壳壁厚：{thickness:?} · 开口面引用：{} 个", faces.len()),
                                cad::FeatureDefinition::Sketch { sketch } =>
                                    format!("草图实体：{} · 约束：{}", sketch.entities.len(), sketch.constraints.len()),
                                cad::FeatureDefinition::Sweep { .. } => "扫掠特征".to_string(),
                                cad::FeatureDefinition::Loft { profiles, .. } =>
                                    format!("放样截面：{} 个", profiles.len()),
                                cad::FeatureDefinition::Boolean { operation, .. } =>
                                    format!("布尔操作：{operation:?}"),
                            };
                            ui.label(parameter_text);
                            let expression_fields: Vec<(String, String, String)> = match &feature.definition {
                                cad::FeatureDefinition::Extrude { distance, .. } => vec![("distance".into(), "拉伸距离".into(), match distance { cad::ParameterValue::Expression(v) => v.clone(), _ => String::new() })],
                                cad::FeatureDefinition::Revolve { angle, .. } => vec![("angle".into(), "旋转角度".into(), match angle { cad::ParameterValue::Expression(v) => v.clone(), _ => String::new() })],
                                cad::FeatureDefinition::Pocket { depth, .. } => vec![("depth".into(), "切除深度".into(), match depth { cad::ParameterValue::Expression(v) => v.clone(), _ => String::new() })],
                                cad::FeatureDefinition::Hole { diameter, depth, .. } => vec![
                                    ("diameter".into(), "孔径".into(), match diameter { cad::ParameterValue::Expression(v) => v.clone(), _ => String::new() }),
                                    ("depth".into(), "孔深".into(), match depth { cad::ParameterValue::Expression(v) => v.clone(), _ => String::new() }),
                                ],
                                cad::FeatureDefinition::Counterbore { diameter, depth, .. } => vec![
                                    ("diameter".into(), "沉孔直径".into(), match diameter { cad::ParameterValue::Expression(v) => v.clone(), _ => String::new() }),
                                    ("depth".into(), "沉孔深度".into(), match depth { cad::ParameterValue::Expression(v) => v.clone(), _ => String::new() }),
                                ],
                                cad::FeatureDefinition::Countersink { outer_diameter, included_angle, .. } => vec![
                                    ("outer_diameter".into(), "沉头大端直径".into(), match outer_diameter { cad::ParameterValue::Expression(v) => v.clone(), _ => String::new() }),
                                    ("included_angle".into(), "沉头全角".into(), match included_angle { cad::ParameterValue::Expression(v) => v.clone(), _ => String::new() }),
                                ],
                                cad::FeatureDefinition::LinearPocketPattern { depth, spacing, .. } => vec![
                                    ("depth".into(), "阵列切除深度".into(), match depth { cad::ParameterValue::Expression(v) => v.clone(), _ => String::new() }),
                                    ("spacing".into(), "阵列间距".into(), match spacing { cad::ParameterValue::Expression(v) => v.clone(), _ => String::new() }),
                                ],
                                cad::FeatureDefinition::CircularPocketPattern { depth, .. } => vec![("depth".into(), "圆周阵列深度".into(), match depth { cad::ParameterValue::Expression(v) => v.clone(), _ => String::new() })],
                                cad::FeatureDefinition::Fillet { radius, .. } => vec![("radius".into(), "圆角半径".into(), match radius { cad::ParameterValue::Expression(v) => v.clone(), _ => String::new() })],
                                cad::FeatureDefinition::Chamfer { distance, .. } => vec![("distance".into(), "倒角距离".into(), match distance { cad::ParameterValue::Expression(v) => v.clone(), _ => String::new() })],
                                cad::FeatureDefinition::Shell { thickness, .. } => vec![("thickness".into(), "抽壳壁厚".into(), match thickness { cad::ParameterValue::Expression(v) => v.clone(), _ => String::new() })],
                                _ => Vec::new(),
                            };
                            if !expression_fields.is_empty() {
                                ui.collapsing("尺寸表达式绑定", |ui| {
                                    for (field, label, current) in &expression_fields {
                                        let key = format!("{selected_id}:{field}");
                                        ui.horizontal(|ui| {
                                            ui.label(egui::RichText::new(label).weak().size(10.0));
                                            let value = self.native_feature_parameter_edit_text.entry(key).or_insert_with(|| current.clone());
                                            ui.add(egui::TextEdit::singleline(value).desired_width((panel_width - 112.0).max(70.0))
                                                .hint_text("例如 wall * 2 或 45 deg"));
                                            if ui.small_button("应用").clicked() {
                                                set_native_feature_parameter = Some((selected_id.clone(), field.clone(), value.clone()));
                                            }
                                        });
                                    }
                                    ui.label(egui::RichText::new("长度字段使用 mm/cm/m/in/ft；旋转角度使用 deg/rad。").weak().size(9.0));
                                });
                            }
                            if let Ok(snapshot) = self.native_modeling.feature_tree_snapshot() {
                                if let Some(entry) = snapshot.entries.iter().find(|entry| entry.id.0 == selected_id) {
                                    ui.label(format!("状态：{:?}  层级：{}  修订：{}", entry.state, entry.depth, snapshot.document_revision));
                                    if let Some(error) = &entry.last_error {
                                        ui.colored_label(egui::Color32::LIGHT_RED, error);
                                    }
                                    let downstream = entry.downstream.iter().map(|id| {
                                        self.native_modeling.document.features.get(id)
                                            .map(|node| node.name.clone()).unwrap_or_else(|| id.0.clone())
                                    }).collect::<Vec<_>>();
                                    ui.label(format!("直接下游：{}", if downstream.is_empty() { "无".to_string() } else { downstream.join(" → ") }));
                                }
                                ui.collapsing("完整特征依赖图", |ui| {
                                    for entry in &snapshot.entries {
                                        let dependencies = entry.dependencies.iter().map(|id| id.0.as_str()).collect::<Vec<_>>();
                                        let downstream = entry.downstream.iter().map(|id| id.0.as_str()).collect::<Vec<_>>();
                                        ui.label(format!(
                                            "{}{}{}{} [{}] 依赖：{}  下游：{}",
                                            if entry.is_body_tip { "★ " } else { "" },
                                            if entry.is_suppressed { "[已抑制] " } else { "" },
                                            "  ".repeat(entry.depth), entry.name, entry.kind,
                                            if dependencies.is_empty() { "无".to_string() } else { dependencies.join(", ") },
                                            if downstream.is_empty() { "无".to_string() } else { downstream.join(", ") }
                                        ));
                                    }
                                });
                            }
                            if ui.button("载入到建模编辑器").clicked() {
                                load_selected_native_feature = true;
                            }
                            if self.native_shell_edit_feature_id.as_deref() == Some(selected_id.as_str()) {
                                ui.separator();
                                ui.strong("Shell 抽壳参数编辑");
                                ui.horizontal(|ui| {
                                    ui.label("壁厚");
                                    ui.add(egui::DragValue::new(&mut self.native_shell_edit_thickness)
                                        .speed(0.1).range(-1.0e6..=1.0e6).suffix(" mm"));
                                    if ui.button("更新并重算").clicked() { commit_native_shell_edit = true; }
                                    if ui.button("取消").clicked() { self.native_shell_edit_feature_id = None; }
                                });
                                ui.label("正值外偏、负值内偏；开口面持久引用不变。若 OCCT 无法生成有效实体，整个修改会回滚。");
                            }
                            let is_linear_pattern = matches!(&feature.definition, cad::FeatureDefinition::LinearPocketPattern { .. });
                            let is_circular_pattern = matches!(&feature.definition, cad::FeatureDefinition::CircularPocketPattern { .. });
                            if self.native_pattern_edit_feature_id.as_deref() == Some(selected_id.as_str()) && (is_linear_pattern || is_circular_pattern) {
                                ui.separator();
                                ui.strong("阵列参数编辑");
                                ui.label("种子轮廓（XY 平面，单位 mm）");
                                ui.add(egui::TextEdit::multiline(&mut self.native_pattern_profile_text).desired_rows(4).code_editor());
                                ui.horizontal(|ui| {
                                    ui.label("切除深度");
                                    ui.add(egui::DragValue::new(&mut self.native_pattern_depth).speed(0.5).range(0.001..=1.0e6).suffix(" mm"));
                                });
                                ui.horizontal(|ui| {
                                    ui.label("实例数量");
                                    ui.add(egui::DragValue::new(&mut self.native_pattern_count).range(2..=128));
                                });
                                if is_linear_pattern {
                                    ui.horizontal(|ui| {
                                        ui.label("间距");
                                        ui.add(egui::DragValue::new(&mut self.native_pattern_spacing).speed(0.5).range(0.001..=1.0e6).suffix(" mm"));
                                    });
                                    ui.horizontal(|ui| {
                                        ui.label("方向 X/Y");
                                        ui.add(egui::DragValue::new(&mut self.native_pattern_direction_x).speed(0.01));
                                        ui.add(egui::DragValue::new(&mut self.native_pattern_direction_y).speed(0.01));
                                    });
                                    ui.label("方向向量提交时归一化校验；不可为零向量。");
                                } else {
                                    ui.horizontal(|ui| {
                                        ui.label("中心 X/Y");
                                        ui.add(egui::DragValue::new(&mut self.native_pattern_center_x).speed(0.5).suffix(" mm"));
                                        ui.add(egui::DragValue::new(&mut self.native_pattern_center_y).speed(0.5).suffix(" mm"));
                                    });
                                    ui.label("圆周阵列按 360° 等角度分布；起始角由种子轮廓位置确定。");
                                }
                                ui.horizontal(|ui| {
                                    if ui.button("应用并重算").clicked() { commit_native_pattern_edit = true; }
                                    if ui.button("取消编辑").clicked() { cancel_native_pattern_edit = true; }
                                });
                            }
                            let is_body_tip = self.native_modeling.document.bodies
                                .get(&feature.body)
                                .and_then(|body| body.tip.as_ref())
                                .is_some_and(|tip| tip.0 == selected_id);
                            let is_terminal_modifier = matches!(
                                &feature.definition,
                                cad::FeatureDefinition::Pocket { .. }
                                    | cad::FeatureDefinition::Hole { .. }
                                    | cad::FeatureDefinition::Counterbore { .. }
                                    | cad::FeatureDefinition::Countersink { .. }
                                    | cad::FeatureDefinition::LinearPocketPattern { .. }
                                    | cad::FeatureDefinition::CircularPocketPattern { .. }
                                    | cad::FeatureDefinition::Boolean { .. }
                                    | cad::FeatureDefinition::Fillet { .. }
                                    | cad::FeatureDefinition::Chamfer { .. }
                                    | cad::FeatureDefinition::Shell { .. }
                            );
                            let is_deletable_terminal = is_body_tip && is_terminal_modifier;
                            if ui.add_enabled(
                                is_deletable_terminal,
                                egui::Button::new("删除末端特征")
                            ).on_hover_text("只删除当前 Body 末端；Pocket 会同时删除其专属草图").clicked() {
                                delete_selected_native_terminal_feature = true;
                            }
                            let feature_suppressed = feature.suppressed;
                            let is_restorable_tip = feature_suppressed
                                && feature.definition.dependencies().first().is_some_and(|predecessor| {
                                    self.native_modeling.document.bodies.get(&feature.body)
                                        .and_then(|body| body.tip.as_ref()) == Some(predecessor)
                                });
                            let can_toggle_terminal = matches!(
                                &feature.definition,
                                cad::FeatureDefinition::LinearPocketPattern { .. }
                                    | cad::FeatureDefinition::CircularPocketPattern { .. }
                                    | cad::FeatureDefinition::Fillet { .. }
                                    | cad::FeatureDefinition::Chamfer { .. }
                            );
                            let feature_can_toggle = (is_body_tip || is_restorable_tip) && can_toggle_terminal
                                && self.native_modeling.feature_tree_snapshot_for_body(&feature.body).ok().is_some_and(|snapshot| {
                                    snapshot.entries.iter().find(|entry| entry.id.0 == selected_id)
                                        .is_some_and(|entry| entry.downstream.is_empty())
                                });
                            if ui.add_enabled(
                                feature_can_toggle,
                                egui::Button::new(if feature_suppressed { "恢复末端特征" } else { "抑制末端特征" })
                            ).on_hover_text("保留特征历史；仅允许切换当前末端，抑制后回退到输入实体，恢复时事务性重算").clicked() {
                                set_native_modifier_suppression = Some((!feature_suppressed, selected_id.clone()));
                            }
                            if ui.button("预览级联删除影响").clicked() {
                                preview_cascade_delete_target = Some(selected_id.clone());
                            }
                            if self.native_cascade_delete_preview.as_deref() == Some(selected_id.as_str()) {
                                if let Ok(preview) = self.native_modeling.plan_feature_cascade_delete_all_bodies(
                                    &cad::FeatureId::new(selected_id.clone())
                                ) {
                                    let names = preview.removal_order.iter().map(|id| {
                                        self.native_modeling.document.features.get(id)
                                            .map(|node| node.name.clone()).unwrap_or_else(|| id.0.clone())
                                    }).collect::<Vec<_>>();
                                    ui.colored_label(egui::Color32::YELLOW, format!(
                                        "将删除 {} 个特征：{}{}",
                                        preview.removal_order.len(), names.join(" → "),
                                        if preview.removes_entire_body { "；目标 Body 将被移除" } else { "" }
                                    ));
                                    ui.horizontal(|ui| {
                                        if ui.button("确认级联删除").clicked() {
                                            confirm_cascade_delete_target = Some(selected_id.clone());
                                        }
                                        if ui.button("取消").clicked() {
                                            preview_cascade_delete_target = Some(String::new());
                                        }
                                    });
                                }
                            }
                        } else {
                            self.native_selected_feature_id = None;
                        }
                    }
                }
                ui.separator();
                section_header(ui, "属性", |ui| {
                    if self.selected_model.is_some() { ui.label(egui::RichText::new("已选中").weak().size(10.0)); }
                });
                egui::ScrollArea::vertical()
                    .id_salt("model_properties_scroll")
                    .max_height((ui.available_height() - 34.0).max(120.0))
                    .auto_shrink([true, false])
                    .show(ui, |ui| self.draw_properties(ui));
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    ui.separator();
                    ui.label(format!("可见实体：{} / {}", self.visible_model_count, self.models.len()));
                });
            });

        if let Some(id) = commit_datum_plane_attachment {
            let parsed = self.native_datum_offset_text.trim().parse::<f64>()
                .and_then(|offset| self.native_datum_rotation_text.trim().parse::<f64>()
                    .map(|rotation| (offset, rotation)));
            match parsed {
                Ok((offset, rotation)) => match self.native_modeling.update_datum_plane_attachment(&id, offset, rotation) {
                    Ok(()) => {
                        self.current_file = None;
                        if let Ok(solid) = self.native_modeling.current_solid() {
                            self.apply_native_solid(solid);
                        }
                        self.status = format!("基准面 {id} 的偏移/角度已更新；引用特征已事务性重算。");
                    }
                    Err(error) => self.status = format!("基准面更新失败，模型保持原状：{error}"),
                },
                Err(_) => self.status = "偏移和角度必须是有效数字。".into(),
            }
            self.log(self.status.clone());
        }
        if let Some(id) = update_fixed_datum_plane {
            let parsed: Result<Vec<f64>, _> = self.native_datum_origin_text.iter()
                .map(|value| value.trim().parse::<f64>()).collect();
            match parsed {
                Ok(values) if values.len() == 3 && values.iter().all(|v| v.is_finite()) => {
                    if let Some(mut plane) = self.native_modeling.document.datum_planes.get(&id).cloned() {
                        plane.origin = [values[0], values[1], values[2]];
                        match self.native_modeling.update_datum_plane(plane) {
                            Ok(()) => {
                                self.current_file = None;
                                if let Ok(solid) = self.native_modeling.current_solid() {
                                    self.apply_native_solid(solid);
                                }
                                self.status = format!("固定基准面 {id} 的原点已更新；下游依赖已重算。");
                            }
                            Err(error) => self.status = format!("固定基准面更新失败：{error}"),
                        }
                    }
                }
                _ => self.status = "基准面原点必须是三个有限数值。".into(),
            }
            self.log(self.status.clone());
        }
        if let Some(id) = rename_datum_plane {
            match self.native_modeling.rename_datum_plane(&id, self.native_datum_name_text.trim()) {
                Ok(()) => {
                    self.current_file = None;
                    self.status = format!("基准面 {id} 已重命名；几何坐标和依赖关系保持不变。");
                }
                Err(error) => self.status = format!("基准面重命名失败：{error}"),
            }
            self.log(self.status.clone());
        }
        if let Some(id) = delete_datum_plane {
            match self.native_modeling.delete_datum_plane(&id) {
                Ok(()) => {
                    self.native_selected_datum_plane_id = None;
                    self.current_file = None;
                    if let Ok(solid) = self.native_modeling.current_solid() {
                        self.apply_native_solid(solid);
                    }
                    self.status = format!("基准面 {id} 已删除。");
                }
                Err(error) => self.status = format!("删除基准面失败：{error}"),
            }
            self.log(self.status.clone());
        }

        if commit_native_feature_rename {
            if let Some(id) = self.native_feature_rename_id.clone() {
                match self.native_modeling.rename_feature(&cad::FeatureId::new(id.clone()), &self.native_feature_rename_text) {
                    Ok(()) => {
                        self.native_selected_feature_id = Some(id);
                        self.status = "特征名称已保存到原生文档；可通过撤销恢复旧名称".into();
                    }
                    Err(error) => self.status = format!("特征重命名失败：{error}"),
                }
                self.native_feature_rename_id = None;
                self.log(self.status.clone());
            }
        }
        if cancel_native_feature_rename {
            self.native_feature_rename_id = None;
            self.status = "已取消特征重命名".into();
        }
        if let Some((name, expression)) = set_native_parameter {
            match self.native_modeling.set_parameter_expression_and_recompute(name.clone(), expression.clone()) {
                Ok(solids) => {
                    self.apply_native_body_solids(solids);
                    self.native_parameter_edit_text.insert(name.clone(), expression);
                    self.native_parameter_name_text.clear();
                    self.native_parameter_expression_text.clear();
                    self.current_file = None;
                    self.status = format!("参数 {name} 已保存，受影响的 OCCT 特征已重算；可撤销恢复。");
                }
                Err(error) => self.status = format!("参数更新失败：{error}"),
            }
            self.log(self.status.clone());
        }
        if let Some(name) = remove_native_parameter {
            match self.native_modeling.remove_parameter_and_recompute(&name) {
                Ok(solids) => {
                    self.apply_native_body_solids(solids);
                    self.native_parameter_edit_text.remove(&name);
                    self.current_file = None;
                    self.status = format!("参数 {name} 已删除，模型已重算；可撤销恢复。");
                }
                Err(error) => self.status = format!("参数删除失败：{error}"),
            }
            self.log(self.status.clone());
        }
        if let Some((feature_id, field, expression)) = set_native_feature_parameter {
            let id = cad::FeatureId::new(feature_id.clone());
            match self.native_modeling.set_feature_parameter_expression_and_recompute(&id, &field, &expression) {
                Ok(solids) => {
                    self.apply_native_body_solids(solids);
                    self.native_selected_feature_id = Some(feature_id.clone());
                    self.native_feature_parameter_edit_text.insert(format!("{feature_id}:{field}"), expression);
                    self.status = format!("特征 {feature_id} 的尺寸表达式已应用，OCCT 下游特征已重算；可撤销恢复。");
                }
                Err(error) => self.status = format!("特征表达式应用失败：{error}"),
            }
            self.log(self.status.clone());
        }

        if load_selected_native_feature {
            self.load_selected_native_feature_into_editor();
        }
        if commit_native_pattern_edit {
            self.commit_native_pattern_edit();
        }
        if commit_native_shell_edit {
            if let Some(id) = self.native_shell_edit_feature_id.clone() {
                match self.native_modeling.edit_shell_thickness_all_bodies(&cad::FeatureId::new(id.clone()), self.native_shell_edit_thickness) {
                    Ok(solids) => {
                        self.apply_native_body_solids(solids);
                        self.current_file = None;
                        self.native_selected_feature_id = Some(id);
                        self.status = "Shell 壁厚已更新；下游特征完成事务性重算，可撤销恢复。".into();
                    }
                    Err(error) => self.status = format!("Shell 编辑失败，原模型保持不变：{error}"),
                }
                self.log(self.status.clone());
            }
        }
        if cancel_native_pattern_edit {
            self.native_pattern_edit_feature_id = None;
            self.status = "已取消阵列参数编辑；模型未发生变化".into();
        }
        if delete_selected_native_terminal_feature {
            self.delete_selected_native_terminal_feature();
        }
        if let Some((suppressed, feature_id)) = set_native_modifier_suppression {
            self.native_selected_feature_id = Some(feature_id);
            self.set_selected_native_modifier_suppressed(suppressed);
        }
        if let Some(target) = preview_cascade_delete_target {
            self.native_cascade_delete_preview = if target.is_empty() { None } else { Some(target) };
        }
        if let Some(target) = confirm_cascade_delete_target {
            self.delete_selected_native_feature_cascade(&target);
            self.native_cascade_delete_preview = None;
        }

        egui::CentralPanel::default().show(ui, |ui| self.draw_viewport(ui));
    }
}

fn nice_grid_step(raw: f64) -> f64 {
    let power = 10.0_f64.powf(raw.max(0.001).log10().floor());
    let normalized = raw / power;
    let factor = if normalized < 2.0 {
        1.0
    } else if normalized < 5.0 {
        2.0
    } else {
        5.0
    };
    factor * power
}

fn ray_intersects_aabb(origin: DVec3, direction: DVec3, min: DVec3, max: DVec3) -> bool {
    let mut t_near: f64 = 0.0;
    let mut t_far: f64 = f64::INFINITY;
    for (o, d, lo, hi) in [
        (origin.x, direction.x, min.x, max.x),
        (origin.y, direction.y, min.y, max.y),
        (origin.z, direction.z, min.z, max.z),
    ] {
        if d.abs() < 1.0e-12 {
            if o < lo || o > hi {
                return false;
            }
            continue;
        }
        let inverse = 1.0 / d;
        let mut t1 = (lo - o) * inverse;
        let mut t2 = (hi - o) * inverse;
        if t1 > t2 {
            std::mem::swap(&mut t1, &mut t2);
        }
        t_near = t_near.max(t1);
        t_far = t_far.min(t2);
        if t_far < t_near {
            return false;
        }
    }
    t_far >= 0.0
}

/// Resolve the OCCT TShape face ID emitted by Solid::mesh to its current Face explorer index.
/// Both APIs use the same cadrum face_tshape_id identity; this is not a display triangle index.
fn native_face_explorer_index(solid: &Solid, face_id: u64) -> Option<usize> {
    solid.iter_face().enumerate().find_map(|(index, face)| (face.id() == face_id).then_some(index))
}

fn ray_triangle(origin: DVec3, direction: DVec3, a: DVec3, b: DVec3, c: DVec3) -> Option<f64> {
    let edge1 = b - a;
    let edge2 = c - a;
    let p = direction.cross(edge2);
    let determinant = edge1.dot(p);
    if determinant.abs() < 1.0e-10 {
        return None;
    }
    let inverse = 1.0 / determinant;
    let t = origin - a;
    let u = t.dot(p) * inverse;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = t.cross(edge1);
    let v = direction.dot(q) * inverse;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let distance = edge2.dot(q) * inverse;
    (distance > 0.0).then_some(distance)
}


#[cfg(test)]
mod model_tree_tests {
    use super::*;

    fn model(hierarchy: &[&str], name: &str) -> ModelItem {
        ModelItem {
            hierarchy: hierarchy.iter().map(|part| (*part).to_string()).collect(),
            hierarchy_keys: hierarchy.iter().map(|part| (*part).to_string()).collect(),
            name: name.to_string(),
            solid: None,
            visible: true,
            suppressed: false,
            bounds: [DVec3::ZERO; 2],
            volume: 0.0,
            area: 0.0,
        }
    }

    fn model_with_keys(hierarchy: &[&str], keys: &[&str], name: &str) -> ModelItem {
        let mut item = model(hierarchy, name);
        item.hierarchy_keys = keys.iter().map(|key| (*key).to_string()).collect();
        item
    }

    #[test]
    fn model_file_picker_and_interchange_dispatch_share_supported_extensions() {
        for extension in INTERCHANGE_EXTENSIONS {
            assert!(MODEL_FILE_FILTER_EXTENSIONS.contains(extension));
            assert!(is_interchange_extension(extension));
            assert!(is_interchange_extension(&extension.to_ascii_uppercase()));
        }
        for extension in ["step", "stp"] {
            assert!(MODEL_FILE_FILTER_EXTENSIONS.contains(&extension));
            assert!(!is_interchange_extension(extension));
        }
        for unsupported in ["rwd", "ipt", "iam", "obj", "ifc"] {
            assert!(!MODEL_FILE_FILTER_EXTENSIONS.contains(&unsupported));
            assert!(!is_interchange_extension(unsupported));
        }
    }

    #[test]
    fn mesh_triangle_face_ids_map_to_exact_occt_face_explorer_indices() {
        let mut session = NativeModelingSession::new();
        let solid = session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 80.0, height: 50.0, depth: 30.0,
        }).unwrap();
        let mesh = Solid::mesh(std::iter::once(&solid), cadrum::Tessellation {
            deflection_linear: 0.0008, deflection_angular: 0.15, relative_linear: true,
        }).unwrap();
        let explorer_ids = solid.iter_face().map(|face| face.id()).collect::<std::collections::HashSet<_>>();
        let mesh_ids = mesh.face_ids.iter().copied().collect::<std::collections::HashSet<_>>();
        assert!(!mesh_ids.is_empty());
        assert_eq!(mesh_ids, explorer_ids, "every triangulated face must preserve the OCCT TShape face ID");
        for face_id in mesh_ids {
            let index = native_face_explorer_index(&solid, face_id).expect("mesh face ID must map to OCCT Face explorer");
            assert_eq!(solid.iter_face().nth(index).unwrap().id(), face_id);
        }
    }

    #[test]
    fn same_parent_duplicate_names_keep_distinct_source_nodes() {
        let models = vec![
            model_with_keys(&["plant.rvm", "Equipment"], &["file:0", "node:17"], "Geometry 1"),
            model_with_keys(&["plant.rvm", "Equipment"], &["file:0", "node:42"], "Geometry 2"),
        ];
        let tree = build_model_tree(&models);
        let document = &tree.children[0];
        assert_eq!(document.children.len(), 2);
        assert_eq!(document.children[0].name, "Equipment");
        assert_eq!(document.children[1].name, "Equipment");
        assert_eq!(document.children[0].model_indices, vec![0]);
        assert_eq!(document.children[1].model_indices, vec![1]);
        assert_ne!(
            document.children[0].identity_path,
            document.children[1].identity_path
        );
    }

    #[test]
    fn group_nodes_collect_all_descendant_models_for_visibility() {
        let models = vec![
            model(&["plant.rvm", "Unit A", "Pump"], "Geometry 1"),
            model(&["plant.rvm", "Unit A", "Pump"], "Geometry 2"),
            model(&["plant.rvm", "Unit A", "Valve"], "Geometry 3"),
            model(&["plant.rvm", "Unit B"], "Geometry 4"),
        ];
        let tree = build_model_tree(&models);
        let plant = &tree.children[0];
        let unit_a = &plant.children[0];
        assert_eq!(unit_a.model_indices, vec![0, 1, 2]);
        assert_eq!(unit_a.children[0].model_indices, vec![0, 1]);
        assert_eq!(unit_a.children[1].model_indices, vec![2]);
        assert_eq!(plant.children[1].model_indices, vec![3]);
    }

    #[test]
    fn identical_group_names_under_different_parents_remain_separate() {
        let models = vec![
            model(&["plant.rvm", "Unit A", "Pumps"], "Geometry 1"),
            model(&["plant.rvm", "Unit B", "Pumps"], "Geometry 2"),
        ];
        let tree = build_model_tree(&models);
        let plant = &tree.children[0];
        assert_eq!(plant.children.len(), 2);
        assert_eq!(plant.children[0].children[0].model_indices, vec![0]);
        assert_eq!(plant.children[1].children[0].model_indices, vec![1]);
    }
}
