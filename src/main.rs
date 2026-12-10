#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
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
use coordination::{
    ModelGeometry, ClashPairSummary, ClashResult, summarize_clash_pairs,
    Aabb, Ray, SectionPlane, SpatialIndex, Vec3, section_models, DiffKind,
    bcf::{BcfCamera, BcfTopic, export_bcf21},
    export::{export_glb, export_html, export_obj},
    ifc::export_ifc4,
    measure::measure_mesh,
    timeliner::{TimeLinerSchedule, TimeLinerTask},
    timeliner_exchange::{read_ms_project_xml, write_ms_project_xml, write_primavera_xer, write_timeliner_csv},
};
use coordination::grids::GridSystem;
use coordination::appearance::{AppearanceProfiler, AppearanceRule, RgbaColor};
use coordination::sets::{SetItem, SearchCondition, SearchOperator, SearchNode};
use coordination::viewpoints::{SavedViewpoint, SavedCamera, Projection};
use coordination::clash::{ClashOptions, ClashTestType, ClashElementMetadata, ClashRule, detect_clashes};
use coordination::clash_workflow::{ClashDiscipline, ClashMatrix, ClashGrouping, ClashGroup, group_clashes, export_html_clash_report};
use coordination::clash_xml::{serialize_navisworks_clash_report_xml, parse_navisworks_clash_report_xml};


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
            std::env::current_exe().ok().and_then(|exe| exe.parent().map(|dir| dir.join("navifuse-panic.log"))),
            Some(std::env::temp_dir().join("navifuse-panic.log")),
        ].into_iter().flatten() {
            let _ = std::fs::write(&path, &log_text);
        }
        startup_log(&details);
        #[cfg(target_os = "windows")]
        show_startup_error(&format!("程序发生内部错误，详情已写入日志 navifuse-panic.log\n\n{panic}"));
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
        "Navifuse",
        options,
        Box::new(|cc| {
            startup_log("Native window created; initializing Navifuse application and GPU resources.");
            Ok(Box::new(MyCadApp::new(cc)))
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

#[derive(Clone)]
struct ModelSnapshot {
    name: String,
    hierarchy_keys: Vec<String>,
    bounds: [DVec3; 2],
    mesh: Mesh,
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
            label: Some("Navifuse per-solid vertex buffer"),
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
        RenderBuffers::upload(device, queue, &mut self.triangle_buffer, &mut self.triangle_capacity, triangles, "Navifuse solid vertices");
        RenderBuffers::upload(device, queue, &mut self.line_buffer, &mut self.line_capacity, lines, "Navifuse solid edge vertices");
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
            label: Some("Navifuse CAD viewport shader"),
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
    let base = in.color.rgb * illumination;
    let highlight = vec3<f32>(1.0, 0.96, 0.88) * (specular + rim);
    let lit = min(base + highlight, vec3<f32>(1.0));
    return vec4<f32>(lit, in.color.a);
}
"#.into(),
            ),
        });

        let camera_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Navifuse camera uniform layout"),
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
            label: Some("Navifuse camera uniform buffer"),
            size: std::mem::size_of::<CameraUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let camera_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Navifuse camera uniform bind group"),
            layout: &camera_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: camera_buffer.as_entire_binding(),
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Navifuse viewport pipeline layout"),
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
            label: Some("Navifuse shaded solid pipeline"),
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
            label: Some("Navifuse topology edge pipeline"),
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
            label: Some("Navifuse grid and axis vertices"),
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
                Self::upload(device, queue, &mut self.grid_buffer, &mut self.grid_capacity, grid, "Navifuse grid vertices");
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

struct MyCadApp {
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
    clash_pairs: Vec<ClashPairSummary>,
    clash_contacts: Vec<ClashResult>,
    selected_clash_pair: Option<usize>,
    clash_test_type: ClashTestType,
    clash_tolerance_mm: f64,
    clash_group_radius_mm: f64,
    clash_selected_only: bool,
    clash_ignore_same_layer: bool,
    clash_ignore_same_group: bool,
    clash_ignore_same_model: bool,
    clash_matrix: Option<ClashMatrix>,
    clash_groups: Vec<ClashGroup>,
    revision_baseline: Option<Vec<ModelSnapshot>>,
    timeliner_schedule: TimeLinerSchedule,
    /// Coordination work domains migrated from NwcIO Compatibility.
    grid_system: GridSystem,
    appearance_profiler: AppearanceProfiler,
    selection_sets: Vec<SetItem>,
    /// Points picked in the viewport for the advanced measurement workflow.
    measure_points: Vec<Vec3>,
    /// When true, viewport clicks append raycast points for advanced measurement.
    measure_pick_mode: bool,
    /// Per-model color overrides from the migrated Appearance Profiler: (model index, 0xAARRGGBB).
    model_color_overrides: Vec<(usize, u32)>,
    edge_selection_mode: bool,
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
    review_category: usize,
    review_target: String,
    review_content: String,
    review_remark: String,
    review_items: Vec<String>,
    ribbon_tab: usize,
    theme: usize,
    walk_mode: bool,
    walk_speed: f32,
    /// Clash test selection sides captured from the current selection (A 选择 / B 选择).
    clash_selection_a: std::collections::BTreeSet<usize>,
    clash_selection_b: std::collections::BTreeSet<usize>,
    /// In-flight background clash detection; kept so the UI stays responsive and 停止 works.
    clash_job: Option<ClashJob>,
    /// Per-result review workflow keyed by clash pair index.
    clash_pair_status: std::collections::BTreeMap<usize, String>,
    clash_pair_owner: std::collections::BTreeMap<usize, String>,
    clash_pair_reviewer: std::collections::BTreeMap<usize, String>,
    clash_pair_comment: std::collections::BTreeMap<usize, String>,
    clash_pair_viewpoint: std::collections::BTreeMap<usize, String>,
    /// Grid location label per clash pair, aligned with `clash_pairs`.
    clash_pair_grid: Vec<String>,
    /// Stored baseline/revision diff so the task panel can filter Added/Deleted/Modified/Unchanged.
    revision_diff_report: Option<coordination::revision_diff::RevisionDiffReport>,
    /// 0 = 全部, 1 = 新增, 2 = 删除, 3 = 修改, 4 = 未变.
    revision_diff_view: usize,
    diff_tolerance_mm: f64,
    diff_compare_properties: bool,
    diff_compare_transforms: bool,
    diff_name_filter: String,
    /// Editor state for building one appearance profiler rule in the task panel.
    appearance_edit: AppearanceRuleEditor,
}

/// Background clash detection job: results arrive on a channel and are applied
/// in `poll_clash_job` unless the 停止 button cancelled the job first.
struct ClashJob {
    receiver: std::sync::mpsc::Receiver<Vec<ClashResult>>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    tolerance_mm: f64,
}

/// Task-panel editor state for one appearance profiler rule.
struct AppearanceRuleEditor {
    name: String,
    category: String,
    property: String,
    /// Index into the operator list shown in the combo box.
    operator: usize,
    value: String,
    color: [f32; 3],
    transparency: f32,
}

impl Default for AppearanceRuleEditor {
    fn default() -> Self {
        Self {
            name: String::new(),
            category: "Item".into(),
            property: "Name".into(),
            operator: 2, // contains
            value: String::new(),
            color: [0.85, 0.25, 0.25],
            transparency: 0.0,
        }
    }
}

impl MyCadApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        startup_log("MyCadApp::new entered.");
        apply_cad_theme(&cc.egui_ctx, 0);
        // PNG 解码加载器：帮助/关于弹窗内嵌图片所需。
        egui_extras::install_image_loaders(&cc.egui_ctx);
        let render_state = cc.wgpu_render_state.as_ref().unwrap_or_else(|| {
            panic!("Navifuse 未获得 eframe wgpu 渲染设备；请检查显卡驱动和图形后端。")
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
            clash_pairs: Vec::new(),
            clash_contacts: Vec::new(),
            selected_clash_pair: None,
            clash_test_type: ClashTestType::Hard,
            clash_tolerance_mm: 0.1,
            clash_group_radius_mm: 100.0,
            clash_selected_only: false,
            clash_ignore_same_layer: false,
            clash_ignore_same_group: false,
            clash_ignore_same_model: false,
            clash_matrix: None,
            clash_groups: Vec::new(),
            revision_baseline: None,
            timeliner_schedule: TimeLinerSchedule::default(),
            grid_system: GridSystem::new("Grids"),
            appearance_profiler: AppearanceProfiler::new(),
            selection_sets: Vec::new(),
            measure_points: Vec::new(),
            measure_pick_mode: false,
            model_color_overrides: Vec::new(),
            edge_selection_mode: false,
            current_file: None,
            log: vec!["Navifuse Rust CAD application started.".into()],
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
            review_category: 0,
            review_target: String::new(),
            review_content: String::new(),
            review_remark: String::new(),
            review_items: Vec::new(),
            ribbon_tab: 0,
            theme: 0,
            walk_mode: false,
            walk_speed: 1800.0,
            clash_selection_a: Default::default(),
            clash_selection_b: Default::default(),
            clash_job: None,
            clash_pair_status: Default::default(),
            clash_pair_owner: Default::default(),
            clash_pair_reviewer: Default::default(),
            clash_pair_comment: Default::default(),
            clash_pair_viewpoint: Default::default(),
            clash_pair_grid: Vec::new(),
            revision_diff_report: None,
            revision_diff_view: 0,
            diff_tolerance_mm: 0.005,
            diff_compare_properties: true,
            diff_compare_transforms: true,
            diff_name_filter: String::new(),
            appearance_edit: AppearanceRuleEditor::default(),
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

    // ---- Migrated Coordination capabilities (NwcIO Compatibility) ----------

    /// Builds SavedViewpoint values from the application's orbit-camera state.
    fn saved_viewpoints(&self) -> Vec<SavedViewpoint> {
        self.saved_views.iter().map(|(name, cam)| {
            let dir = cam.direction();
            // Matches Camera::eye(): eye = target + direction * distance.
            let eye = cam.target + dir * cam.distance;
            let (cy, sy) = ((cam.yaw * 0.5).cos(), (cam.yaw * 0.5).sin());
            let (cx, sx) = ((cam.pitch * 0.5).cos(), (cam.pitch * 0.5).sin());
            // q = qz * qx (z axis then x axis)
            let q = [sy * cx, sy * sx, cy * sx, cy * cx];
            let mut vp = SavedViewpoint::new(name.clone(), SavedCamera {
                projection: if cam.orthographic { Projection::Orthographic } else { Projection::Perspective },
                field_of_view: 60.0, aspect_ratio: self.last_aspect as f64,
                near_distance: 1.0, far_distance: 1.0e7,
                // Approximate ortho view height from the orbit distance (2*distance*tan(fov/2), fov=60°).
                view_to_world_scale: 1.1547 * cam.distance,
                position: Vec3::new(eye.x, eye.y, eye.z), rotation: q,
            });
            vp.guid = Some(coordination::sets::SetItem::new_guid());
            vp
        }).collect()
    }

    fn export_viewpoints_xml(&mut self) {
        if self.saved_views.is_empty() {
            self.status = "没有已保存的视点，无法导出视点 XML".into();
            self.log(self.status.clone());
            return;
        }
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Navisworks Viewpoints XML", &["xml"])
            .set_file_name("viewpoints.xml").save_file() else { return; };
        let xml = coordination::viewpoints::serialize_xml(&self.saved_viewpoints(), "mm");
        match std::fs::write(&path, xml) {
            Ok(_) => { self.status = format!("视点 XML 已导出：{}（{} 个视点）", path.display(), self.saved_views.len()); }
            Err(e) => { self.status = format!("视点 XML 导出失败：{e}"); }
        }
        self.log(self.status.clone());
    }

    fn export_viewpoints_bcf(&mut self) {
        if self.saved_views.is_empty() {
            self.status = "没有已保存的视点，无法导出视点 BCF".into();
            self.log(self.status.clone());
            return;
        }
        let Some(path) = rfd::FileDialog::new()
            .add_filter("BCF 2.1", &["bcfzip", "bcf"])
            .set_file_name("viewpoints.bcf").save_file() else { return; };
        let project = self.current_file.as_ref()
            .and_then(|p| p.file_stem()).and_then(|s| s.to_str()).unwrap_or("Navifuse");
        match coordination::viewpoints::export_viewpoints_bcf(&self.saved_viewpoints(), project, 0.001) {
            Ok(bytes) => match std::fs::write(&path, bytes) {
                Ok(_) => { self.status = format!("视点 BCF 已导出：{}（{} 个视点）", path.display(), self.saved_views.len()); }
                Err(e) => { self.status = format!("视点 BCF 写入失败：{e}"); }
            },
            Err(e) => { self.status = format!("视点 BCF 生成失败：{e}"); }
        }
        self.log(self.status.clone());
    }

    /// Extracts grid lines from loaded models whose name/class contains "Grid",
    /// using each model's world bounds as an axis line.
    fn extract_grid_system(&mut self) {
        use coordination::grids::GridSourceNode;
        let nodes: Vec<GridSourceNode> = self.models.iter().map(|item| {
            let b = item.bounds;
            GridSourceNode {
                name: item.name.clone(),
                class: item.hierarchy_keys.first().cloned().unwrap_or_default(),
                line_endpoints: None,
                bounds: Some((
                    Vec3::new(b[0].x, b[0].y, b[0].z),
                    Vec3::new(b[1].x, b[1].y, b[1].z),
                )),
            }
        }).collect();
        let system = GridSystem::extract_from_nodes(&nodes);
        let count = system.lines.len();
        self.grid_system = system;
        self.status = format!("轴网提取完成：{} 条轴网线（匹配名称/类别含 Grid 的构件）", count);
        self.log(self.status.clone());
    }

    fn assign_grid_locations(&mut self) {
        if self.grid_system.lines.is_empty() {
            self.status = "轴网为空：请先点击“提取轴网”或导入轴网 XML".into();
            self.log(self.status.clone());
            return;
        }
        let points: Vec<Vec3> = self.clash_pairs.iter().map(|p| p.centroid).collect();
        if points.is_empty() {
            self.status = "没有碰撞结果可标注：请先运行碰撞检测".into();
            self.log(self.status.clone());
            return;
        }
        let labels = self.grid_system.assign_grid_locations(&points);
        let non_empty = labels.iter().filter(|s| !s.is_empty()).count();
        self.clash_pair_grid = labels;
        let mut preview: Vec<String> = self.clash_pair_grid.iter().filter(|s| !s.is_empty()).take(5).cloned().collect();
        preview.dedup();
        self.status = format!("网格位置标注：{} / {} 条碰撞结果命中轴网；示例：{}",
            non_empty, points.len(), preview.join("、"));
        self.log(self.status.clone());
    }

    /// Add one appearance profiler rule from the task-panel editor (条件/颜色/透明度).
    fn add_appearance_rule_from_editor(&mut self) {
        if self.appearance_edit.property.trim().is_empty() {
            self.status = "请填写规则条件属性名".into();
            return;
        }
        let operator = match self.appearance_edit.operator {
            0 => SearchOperator::Equals,
            1 => SearchOperator::NotEquals,
            2 => SearchOperator::Contains,
            3 => SearchOperator::StartsWith,
            4 => SearchOperator::EndsWith,
            5 => SearchOperator::Wildcard,
            6 => SearchOperator::GreaterThan,
            7 => SearchOperator::LessThan,
            8 => SearchOperator::GreaterThanOrEqual,
            _ => SearchOperator::LessThanOrEqual,
        };
        let condition = SearchCondition::new(
            self.appearance_edit.category.trim(),
            self.appearance_edit.property.trim(),
            operator,
            self.appearance_edit.value.trim(),
        );
        let color = RgbaColor::new(
            self.appearance_edit.color[0].clamp(0.0, 1.0),
            self.appearance_edit.color[1].clamp(0.0, 1.0),
            self.appearance_edit.color[2].clamp(0.0, 1.0),
            1.0,
        );
        let name = {
            let name = self.appearance_edit.name.trim();
            if name.is_empty() {
                format!("规则 {}", self.appearance_profiler.rules.len() + 1)
            } else {
                name.to_string()
            }
        };
        let transparency = self.appearance_edit.transparency.clamp(0.0, 1.0);
        self.appearance_profiler.add_rule(AppearanceRule::new(name, condition, color, transparency));
        let count = self.appearance_profiler.rules.len();
        self.status = format!("已添加外观规则（共 {count} 条）；点击“应用规则”生效");
        self.log(self.status.clone());
    }

    fn save_grid_xml(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Grid XML", &["xml"]).set_file_name("grids.xml").save_file() else { return; };
        match std::fs::write(&path, self.grid_system.to_xml()) {
            Ok(_) => { self.status = format!("轴网 XML 已导出：{}（{} 条轴网）", path.display(), self.grid_system.lines.len()); }
            Err(e) => { self.status = format!("轴网 XML 导出失败：{e}"); }
        }
        self.log(self.status.clone());
    }

    fn load_grid_xml(&mut self) {
        let Some(path) = rfd::FileDialog::new().add_filter("Grid XML", &["xml"]).pick_file() else { return; };
        match std::fs::read_to_string(&path).map_err(|e| e.to_string())
            .and_then(|xml| GridSystem::from_xml(&xml)) {
            Ok(system) => {
                self.status = format!("轴网 XML 已导入：{}（{} 条轴网）", path.display(), system.lines.len());
                self.grid_system = system;
            }
            Err(e) => { self.status = format!("轴网 XML 导入失败：{e}"); }
        }
        self.log(self.status.clone());
    }

    /// Projects the loaded models into search nodes for set/appearance evaluation.
    fn search_nodes(&self) -> Vec<SearchNode> {
        self.models.iter().enumerate().map(|(i, item)| SearchNode {
            name: item.name.clone(),
            class: item.hierarchy_keys.first().cloned().unwrap_or_default(),
            id: i as i64,
            guid: None,
            properties: vec![
                ("Item".into(), "Name".into(), item.name.clone()),
                ("Item".into(), "Class".into(), item.hierarchy_keys.first().cloned().unwrap_or_default()),
            ],
        }).collect()
    }

    fn create_selection_set(&mut self) {
        if self.models.is_empty() {
            self.status = "没有已加载构件，无法创建选择集".into();
            self.log(self.status.clone());
            return;
        }
        let name = if self.selected_model.is_some() {
            format!("选择集 {}", self.selection_sets.len() + 1)
        } else {
            format!("全部构件 {}", self.selection_sets.len() + 1)
        };
        let ids = match self.selected_model {
            Some(idx) => vec![idx as i64],
            None => (0..self.models.len() as i64).collect(),
        };
        let set = SetItem::selection(name, ids);
        self.status = format!("已创建选择集“{}”（{} 个构件）；可导出为 Navisworks XML",
            set.name(), self.selected_model.map_or(self.models.len(), |_| 1));
        self.log(self.status.clone());
        self.selection_sets.push(set);
    }

    fn create_search_set(&mut self) {
        let cond = SearchCondition::new("Item", "Name", SearchOperator::Contains, "");
        let set = SetItem::search(format!("搜索集 {}", self.selection_sets.len() + 1), vec![cond], true);
        self.selection_sets.push(set);
        self.status = "已创建搜索集（条件：名称包含，值为空请在 XML 中编辑或导入现成规则）".into();
        self.log(self.status.clone());
    }

    fn save_sets_xml(&mut self) {
        if self.selection_sets.is_empty() {
            self.status = "没有选择集/搜索集，无法导出".into();
            self.log(self.status.clone());
            return;
        }
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Navisworks Selection Sets XML", &["xml"])
            .set_file_name("selection_sets.xml").save_file() else { return; };
        match std::fs::write(&path, coordination::sets::to_xml(&self.selection_sets)) {
            Ok(_) => { self.status = format!("选择集 XML 已导出：{}（{} 个集）", path.display(), self.selection_sets.len()); }
            Err(e) => { self.status = format!("选择集 XML 导出失败：{e}"); }
        }
        self.log(self.status.clone());
    }

    fn load_sets_xml(&mut self) {
        let Some(path) = rfd::FileDialog::new().add_filter("Navisworks Selection Sets XML", &["xml"]).pick_file() else { return; };
        match std::fs::read_to_string(&path).map_err(|e| e.to_string())
            .and_then(|xml| coordination::sets::from_xml(&xml)) {
            Ok(sets) => {
                self.status = format!("选择集 XML 已导入：{}（{} 个集）", path.display(), sets.len());
                self.selection_sets = sets;
            }
            Err(e) => { self.status = format!("选择集 XML 导入失败：{e}"); }
        }
        self.log(self.status.clone());
    }

    fn save_appearance_xml(&mut self) {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Appearance Profiler XML", &["xml"])
            .set_file_name("appearance.xml").save_file() else { return; };
        match std::fs::write(&path, coordination::appearance::to_xml(&self.appearance_profiler)) {
            Ok(_) => { self.status = format!("外观规则 XML 已导出：{}（{} 条规则）", path.display(), self.appearance_profiler.rules.len()); }
            Err(e) => { self.status = format!("外观规则 XML 导出失败：{e}"); }
        }
        self.log(self.status.clone());
    }

    fn load_appearance_xml(&mut self) {
        let Some(path) = rfd::FileDialog::new().add_filter("Appearance Profiler XML", &["xml"]).pick_file() else { return; };
        match std::fs::read_to_string(&path).map_err(|e| e.to_string())
            .and_then(|xml| coordination::appearance::from_xml(&xml)) {
            Ok(profiler) => {
                self.status = format!("外观规则 XML 已导入：{}（{} 条规则）", path.display(), profiler.rules.len());
                self.appearance_profiler = profiler;
            }
            Err(e) => { self.status = format!("外观规则 XML 导入失败：{e}"); }
        }
        self.log(self.status.clone());
    }

    fn apply_appearance_profiler(&mut self) {
        if self.appearance_profiler.rules.is_empty() {
            self.status = "外观规则为空：请先导入外观规则 XML".into();
            self.log(self.status.clone());
            return;
        }
        let nodes = self.search_nodes();
        let mut matched = 0usize;
        let mut color_overrides: Vec<(usize, u32)> = Vec::new();
        for (i, node) in nodes.iter().enumerate() {
            if let Some(color) = self.appearance_profiler.color_for(node) {
                matched += 1;
                color_overrides.push((i, color.to_u32()));
            }
        }
        // Store the applied overrides for the renderer's per-model color tint.
        self.model_color_overrides = color_overrides;
        self.geometry_dirty = true;
        self.render_dirty = true;
        self.status = format!("外观规则已应用：{} / {} 个构件着色（首次匹配规则生效）", matched, self.models.len());
        self.log(self.status.clone());
    }

    /// Starts/stops collecting viewport points for point/polyline measurements.
    fn toggle_measure_pick(&mut self) {
        self.measure_pick_mode = !self.measure_pick_mode;
        if self.measure_pick_mode {
            self.measure_points.clear();
            self.status = "测量取点已开启：在视口点击模型表面采集点（距离需 2 点，角度需 3 点）".into();
        } else {
            self.status = format!("测量取点结束：已采集 {} 个点", self.measure_points.len());
        }
        self.log(self.status.clone());
    }

    fn measure_distance_points(&mut self) {
        use coordination::measure::measure_distance;
        if self.measure_points.len() < 2 {
            self.status = "距离测量需要至少 2 个取点：请先点击“取点”并在视口采集".into();
            self.log(self.status.clone());
            return;
        }
        let d = measure_distance(self.measure_points[0], self.measure_points[1]);
        self.status = format!("距离 {:.3} mm（水平 {:.3} / 垂直 {:.3}，俯仰 {:.1}°，方位 {:.1}°）",
            d.distance, d.horizontal_distance, d.vertical_distance, d.pitch_degrees, d.azimuth_degrees);
        self.log(self.status.clone());
    }

    fn measure_angle_points(&mut self) {
        use coordination::measure::measure_angle_at;
        if self.measure_points.len() < 3 {
            self.status = "角度测量需要 3 个取点（起点-顶点-终点）".into();
            self.log(self.status.clone());
            return;
        }
        let angle = measure_angle_at(self.measure_points[0], self.measure_points[1], self.measure_points[2]);
        self.status = format!("夹角 {angle:.2}°");
        self.log(self.status.clone());
    }

    fn measure_path_points(&mut self) {
        use coordination::measure::measure_path;
        if self.measure_points.len() < 2 {
            self.status = "路径测量需要至少 2 个取点".into();
            self.log(self.status.clone());
            return;
        }
        let path = measure_path(&self.measure_points);
        self.status = format!("路径总长 {:.3} mm（{} 段）", path.total_length, path.segment_lengths.len());
        self.log(self.status.clone());
    }

    fn measure_point_to_mesh(&mut self) {
        use coordination::measure::measure_point_to_mesh;
        let Some(point) = self.measure_points.last().copied().or_else(|| self.selected_model.map(|i| {
            let b = self.models[i].bounds;
            Vec3::new((b[0].x + b[1].x) * 0.5, (b[0].y + b[1].y) * 0.5, (b[0].z + b[1].z) * 0.5)
        })) else {
            self.status = "点到网格测量需要选点或选中构件".into();
            self.log(self.status.clone());
            return;
        };
        let views: Vec<ModelGeometry<'_>> = self.models.iter().zip(self.meshes.iter())
            .map(|(item, mesh)| ModelGeometry::from_parts(&item.name, &item.hierarchy_keys, item.bounds, mesh))
            .collect();
        let mut best: Option<(f64, String, Vec3)> = None;
        for view in &views {
            let m = measure_point_to_mesh(point, view);
            if best.as_ref().map_or(true, |(d, _, _)| m.distance < *d) {
                best = Some((m.distance, view.name.to_string(), m.closest_point));
            }
        }
        match best {
            Some((d, name, cp)) => {
                self.status = format!("点到网格最短距离 {:.3} mm（构件：{}，最近点 {:.1},{:.1},{:.1}）",
                    d, name, cp.x, cp.y, cp.z);
            }
            None => { self.status = "没有可测量的网格".into(); }
        }
        self.log(self.status.clone());
    }

    fn measure_mesh_to_mesh(&mut self) {
        use coordination::measure::measure_mesh_to_mesh;
        let views: Vec<ModelGeometry<'_>> = self.models.iter().zip(self.meshes.iter())
            .map(|(item, mesh)| ModelGeometry::from_parts(&item.name, &item.hierarchy_keys, item.bounds, mesh))
            .collect();
        if views.len() < 2 {
            self.status = "网格到网格测量需要至少 2 个构件".into();
            self.log(self.status.clone());
            return;
        }
        // Compare the selected model against the nearest other model by bbox gap.
        let base = self.selected_model.unwrap_or(0).min(views.len() - 1);
        let mut best: Option<(f64, usize)> = None;
        for (i, view) in views.iter().enumerate() {
            if i == base { continue; }
            let m = measure_mesh_to_mesh(&views[base], view);
            if best.as_ref().map_or(true, |(d, _)| m.distance < *d) { best = Some((m.distance, i)); }
        }
        match best {
            Some((d, i)) if d.is_finite() => {
                self.status = format!("网格最短净距 {:.3} mm（{} ↔ {}）", d, views[base].name, views[i].name);
            }
            _ => { self.status = "没有有效的网格净距测量结果".into(); }
        }
        self.log(self.status.clone());
    }

    /// Unit-calibrated coordination tools must not silently treat unknown
    /// source coordinates as millimeters.
    fn require_known_ir_units(&mut self, operation: &str) -> bool {
        if self.ir_document.as_ref().is_some_and(|document| document.units == UnitSystem::Unknown) {
            self.status = format!(
                "{operation}已暂停：当前 cad-IR Document 的单位为 Unknown。请先由格式 Adapter 提供真实单位；Navifuse 不会自动假设毫米。"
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
            .add_filter("三维模型", &["step", "stp", "rvt", "rvm", "rwd", "nwd", "nwc", "vue", "glb", "ipt", "iam"])
            .pick_file()
        else { return; };
        self.open_model_path(path);
    }

    fn open_model_path(&mut self, path: PathBuf) {
        if self.pending_load.is_some() {
            self.status = "正在加载模型，请稍候".into();
            return;
        }
        self.current_file = Some(path.clone());
        let extension = path.extension().and_then(|value| value.to_str()).unwrap_or("").to_ascii_lowercase();
        if extension == "rvt" || extension == "rvm" || extension == "nwd" || extension == "nwc" || extension == "vue" || extension == "glb" || extension == "ipt" || extension == "iam" {
            self.open_interchange(path);
            return;
        }

        let worker_path = path.clone();
        let (sender, receiver) = mpsc::channel();
        thread::Builder::new()
            .name("mycad-step-loader".into())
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
                        let vertices = Self::build_model_vertices(&mesh, index, Some(0), None, None, &[], None);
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
            .name("mycad-interchange-loader".into())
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
                    // Navifuse receives only the canonical Document; one consumer hands it to OCCT.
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

        for (index, imported) in consumed_models.into_iter().enumerate() {
            total_triangles += imported.mesh.indices.len() / 3;
            ir_model_refs.push(imported.identity);
            vertex_cache.push(Self::build_model_vertices(
                &imported.mesh, index, None, None, None, &[], None
            ));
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

        self.clash_pairs.clear();
        self.clash_contacts.clear();
        self.selected_clash_pair = None;
        self.clash_matrix = None;
        self.clash_groups.clear();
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
        self.dirty_models = vec![false; self.meshes.len()];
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
                        self.clash_pairs.clear();
                        self.clash_contacts.clear();
                        self.selected_clash_pair = None;
                        self.clash_matrix = None;
                        self.clash_groups.clear();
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
                            self.status = "导入处理时发生内部错误（panic），已保留当前模型；详情见运行日志与 navifuse-panic.log".into();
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
                    let elapsed = started.elapsed().as_secs_f32();
                    self.status = format!("后台渐进加载中… {:.1}s", elapsed);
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

    fn export_coordination(&mut self, format: &str) {
        if format == "IFC" && !self.require_known_ir_units("IFC 导出") { return; }
        if self.pending_load.is_some() {
            self.status = "模型仍在加载，请等待加载完成后再导出".into();
            return;
        }
        if self.models.is_empty() || self.meshes.is_empty() {
            self.status = "没有可导出的三角网格".into();
            return;
        }
        let (extension, filter, filename) = match format {
            "OBJ" => ("obj", "Wavefront OBJ", "model.obj"),
            "GLB" => ("glb", "glTF Binary", "model.glb"),
            "HTML" => ("html", "HTML 模型查看器", "model.html"),
            "IFC" => ("ifc", "IFC4 模型", "model.ifc"),
            "BCF" => ("bcf", "BCF 2.1 问题包", "coordination.bcf"),
            _ => {
                self.status = format!("不支持的导出格式：{format}");
                return;
            }
        };
        let Some(path) = rfd::FileDialog::new()
            .add_filter(filter, &[extension])
            .set_file_name(filename)
            .save_file()
        else {
            return;
        };

        let views: Vec<ModelGeometry<'_>> = self.models.iter().zip(self.meshes.iter())
            .map(|(item, mesh)| ModelGeometry::from_parts(
                &item.name, &item.hierarchy_keys, item.bounds, mesh
            ))
            .collect();
        let payload: Result<Vec<u8>, String> = match format {
            "OBJ" => export_obj(&views).map(String::into_bytes),
            "GLB" => export_glb(&views),
            "HTML" => export_html(&views).map(String::into_bytes),
            "IFC" => export_ifc4(&views, "Navifuse").map(String::into_bytes),
            "BCF" => {
                let topic = BcfTopic::issue(
                    "Navifuse Coordination Review",
                    "Exported from the current Navifuse model. Component GUID mapping will be added when source importers expose stable IFC identities."
                );
                export_bcf21(&[topic], "Navifuse")
            }
            _ => unreachable!(),
        };
        let result = payload.and_then(|bytes| {
            let mut file = File::create(&path).map_err(|e| format!("无法创建导出文件：{e}"))?;
            file.write_all(&bytes).map_err(|e| format!("写入导出文件失败：{e}"))?;
            Ok(bytes.len())
        });
        match result {
            Ok(size) => {
                self.status = format!("{format} 导出完成：{} bytes", size);
                self.log(format!("{format} 导出完成：{}（{} bytes）", path.display(), size));
            }
            Err(error) => {
                self.status = format!("{format} 导出失败：{error}");
                self.log(self.status.clone());
            }
        }
    }

    /// Run a bounded, on-demand clash pass on a background thread using the
    /// selected NwcIO-compatible test type (Hard / Clearance / Duplicates /
    /// Conservative) and the configured rules. Results arrive via `poll_clash_job`;
    /// 停止 cancels the job so results are never applied.
    fn run_clash_test(&mut self) {
        if self.clash_job.is_some() {
            self.status = "碰撞检测正在运行；可点击“停止”取消".into();
            return;
        }
        if !self.require_known_ir_units("碰撞检测") { return; }
        if self.pending_load.is_some() {
            self.status = "模型仍在加载，请等待加载完成后再进行碰撞分析".into();
            return;
        }
        if self.models.len() < 2 || self.meshes.len() != self.models.len() {
            self.status = "碰撞分析至少需要两个已加载的网格模型".into();
            return;
        }
        // Owned snapshots move into the worker thread; the UI stays responsive.
        let snapshots: Vec<ModelSnapshot> = self.models.iter().zip(self.meshes.iter()).map(|(item, mesh)| ModelSnapshot {
            name: item.name.clone(),
            hierarchy_keys: item.hierarchy_keys.clone(),
            bounds: item.bounds,
            mesh: Mesh { vertices: mesh.vertices.clone(), normals: mesh.normals.clone(), indices: mesh.indices.clone(), face_ids: mesh.face_ids.clone(), colormap: mesh.colormap.clone(), edges: mesh.edges.clone() },
        }).collect();
        let metadata = self.current_clash_metadata();
        let mut selection_a = None;
        let mut selection_b = None;
        if self.clash_selected_only {
            if !self.clash_selection_a.is_empty() || !self.clash_selection_b.is_empty() {
                if !self.clash_selection_a.is_empty() { selection_a = Some(self.clash_selection_a.clone()); }
                if !self.clash_selection_b.is_empty() { selection_b = Some(self.clash_selection_b.clone()); }
            } else {
                match self.selected_model {
                    Some(index) => selection_a = Some(std::collections::BTreeSet::from([index])),
                    None => {
                        self.status = "请先用“A 选择/B 选择”或视口选择构件，再执行所选检测".into();
                        return;
                    }
                }
            }
        }
        // Mirror NwcIO Compatibility NwcClashTest: test type + tolerance + rule set.
        let mut rules = Vec::new();
        if self.clash_ignore_same_layer { rules.push(ClashRule::IgnoreSameLayer); }
        if self.clash_ignore_same_group { rules.push(ClashRule::IgnoreSameGroup); }
        if self.clash_ignore_same_model { rules.push(ClashRule::IgnoreSameModel); }
        let test_type = self.clash_test_type;
        let tolerance_mm = self.clash_tolerance_mm.max(0.0);
        let options = ClashOptions {
            test_type,
            tolerance: tolerance_mm,
            selection_a,
            selection_b,
            rules,
        };
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (sender, receiver) = std::sync::mpsc::channel::<Vec<ClashResult>>();
        let cancel_thread = cancel.clone();
        let spawn = std::thread::Builder::new().name("clash-detect".into()).spawn(move || {
            let views: Vec<ModelGeometry<'_>> = snapshots.iter()
                .map(|item| ModelGeometry::from_parts(&item.name, &item.hierarchy_keys, item.bounds, &item.mesh))
                .collect();
            let detected = detect_clashes(&views, &metadata, &options);
            // Sentinel usize::MAX marks results without an exact triangle pair
            // (Clearance / Duplicates / Conservative). It is skipped during highlight
            // lookup, so these results stay reportable without producing a false highlight.
            let clashes: Vec<ClashResult> = detected.into_iter().map(|clash| ClashResult {
                model_a: clash.model_a,
                model_b: clash.model_b,
                triangle_a: clash.triangle_a.unwrap_or(usize::MAX),
                triangle_b: clash.triangle_b.unwrap_or(usize::MAX),
                point: clash.point,
            }).collect();
            if !cancel_thread.load(std::sync::atomic::Ordering::Relaxed) {
                let _ = sender.send(clashes);
            }
        });
        if let Err(error) = spawn {
            self.status = format!("无法启动碰撞检测线程：{error}");
            self.log(self.status.clone());
            return;
        }
        self.clash_job = Some(ClashJob { receiver, cancel, tolerance_mm });
        self.clash_pair_grid.clear();
        self.status = format!("碰撞检测运行中（{test_type:?}，容差 {tolerance_mm:.3} mm）……可点击“停止”取消");
        self.log(self.status.clone());
    }

    /// Apply finished background clash results; keep the UI responsive meanwhile.
    fn poll_clash_job(&mut self) {
        let Some(job) = self.clash_job.as_ref() else { return; };
        match job.receiver.try_recv() {
            Ok(clashes) => {
                let job = self.clash_job.take().expect("clash job checked above");
                if job.cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    self.status = "碰撞检测已停止，结果未保留".into();
                    self.log(self.status.clone());
                    return;
                }
                self.clash_pairs = summarize_clash_pairs(&clashes);
                self.clash_contacts = clashes;
                self.selected_clash_pair = None;
                self.clash_pair_grid.clear();
                self.mark_all_models_dirty();
                self.geometry_dirty = true;
                self.render_dirty = true;
                let tolerance_mm = job.tolerance_mm;
                self.status = format!(
                    "碰撞分析完成：{} 个三角面接触，{} 对构件，容差 {:.3} mm",
                    self.clash_contacts.len(), self.clash_pairs.len(), tolerance_mm
                );
                self.log(self.status.clone());
                let pair_log_lines: Vec<String> = self.clash_pairs.iter().take(30).map(|pair| {
                    let a = self.models.get(pair.model_a).map_or("<构件已失效>", |m| m.name.as_str());
                    let b = self.models.get(pair.model_b).map_or("<构件已失效>", |m| m.name.as_str());
                    format!("  {} ↔ {}：{} 个接触点，{} 组唯一三角面", a, b, pair.contact_count, pair.unique_triangle_pair_count)
                }).collect();
                for line in pair_log_lines {
                    self.log(line);
                }
                if self.clash_pairs.len() > 30 {
                    self.log(format!("  另有 {} 对构件未展开", self.clash_pairs.len() - 30));
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                let cancelled = self.clash_job.as_ref()
                    .is_some_and(|job| job.cancel.load(std::sync::atomic::Ordering::Relaxed));
                self.clash_job = None;
                self.status = if cancelled {
                    "碰撞检测已停止，结果未保留".into()
                } else {
                    "碰撞检测线程异常退出，未产生结果".into()
                };
                self.log(self.status.clone());
            }
        }
    }

    /// 停止: cancel the running clash job; results are discarded on arrival.
    fn stop_clash_test(&mut self) {
        if let Some(job) = &self.clash_job {
            job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            self.status = "已请求停止碰撞检测；结果将被丢弃".into();
        } else {
            self.status = "当前没有正在运行的碰撞检测".into();
        }
        self.log(self.status.clone());
    }

    /// Capture the current selection into clash test side A or B (A 选择 / B 选择).
    fn capture_clash_selection(&mut self, side: char) {
        match self.selected_model {
            Some(index) => {
                let target = match side { 'A' => &mut self.clash_selection_a, _ => &mut self.clash_selection_b };
                target.clear();
                target.insert(index);
                let name = self.models.get(index).map_or("构件", |m| m.name.as_str());
                self.status = format!("{side} 选择 = {name}（{index}）");
            }
            None => self.status = "请先在模型树或视口中选择一个构件，再设置选择集".into(),
        }
        self.log(self.status.clone());
    }

    /// Build the standard discipline matrix without executing it (生成标准矩阵).
    fn generate_clash_matrix(&mut self) {
        if self.pending_load.is_some() || self.models.len() < 2 || self.meshes.len() != self.models.len() {
            self.status = "碰撞矩阵需要至少两个已加载的网格构件".into();
            return;
        }
        let metadata = self.current_clash_metadata();
        let discipline_names: std::collections::BTreeSet<String> = metadata.iter()
            .filter_map(|item| item.discipline.clone()).collect();
        let mut matrix = ClashMatrix::new("Navifuse Clash Matrix");
        for name in discipline_names {
            matrix.add_discipline(ClashDiscipline {
                name: name.clone(),
                model_name_contains: None,
                hierarchy_contains: None,
                discipline_contains: Some(name),
            });
        }
        matrix.populate_standard(self.clash_tolerance_mm.max(0.0), ClashTestType::Hard, true);
        if self.clash_ignore_same_layer { matrix.global_rules.push(ClashRule::IgnoreSameLayer); }
        if self.clash_ignore_same_group { matrix.global_rules.push(ClashRule::IgnoreSameGroup); }
        if self.clash_ignore_same_model { matrix.global_rules.push(ClashRule::IgnoreSameModel); }
        let tests = matrix.cells.len();
        self.clash_matrix = Some(matrix);
        self.clash_groups.clear();
        self.status = format!("标准碰撞矩阵已生成：{tests} 个检测单元；点击“执行矩阵”开始检测");
        self.log(self.status.clone());
    }

    /// Execute the stored matrix (执行) with the current views and metadata.
    fn execute_clash_matrix(&mut self) {
        if !self.require_known_ir_units("碰撞矩阵执行") { return; }
        if self.pending_load.is_some() || self.models.len() < 2 || self.meshes.len() != self.models.len() {
            self.status = "碰撞矩阵执行需要至少两个已加载的网格构件".into();
            return;
        }
        let mut matrix = match self.clash_matrix.take() {
            Some(matrix) => matrix,
            None => {
                self.status = "尚未生成或导入碰撞矩阵；请先点击“生成标准矩阵”".into();
                return;
            }
        };
        let views = self.current_model_views();
        let metadata = self.current_clash_metadata();
        matrix.execute(&views, &metadata);
        let total = matrix.total_clashes();
        let tests = matrix.cells.len();
        self.clash_matrix = Some(matrix);
        self.clash_groups.clear();
        self.status = format!("碰撞矩阵执行完成：{tests} 个检测单元，{total} 条构件碰撞结果");
        self.log(self.status.clone());
    }

    /// Clear the stored matrix and groups (清空).
    fn clear_clash_matrix(&mut self) {
        self.clash_matrix = None;
        self.clash_groups.clear();
        self.status = "已清空碰撞矩阵与分组".into();
        self.log(self.status.clone());
    }

    /// Proximity / primary-element grouping over the enabled matrix results.
    fn group_clash_matrix_results_as(&mut self, grouping: ClashGrouping) {
        if !self.require_known_ir_units("碰撞分组") { return; }
        let Some(matrix) = self.clash_matrix.as_ref() else {
            self.status = "请先执行碰撞矩阵".into();
            return;
        };
        let results: Vec<_> = matrix.cells.iter().filter(|cell| cell.enabled)
            .flat_map(|cell| cell.results.iter().cloned()).collect();
        let metadata = self.current_clash_metadata();
        let radius = self.clash_group_radius_mm.max(0.0);
        let groups = group_clashes(&results, &metadata, grouping, radius, 2);
        let count = groups.len();
        self.clash_groups = groups;
        let label = match grouping { ClashGrouping::Proximity => "邻近", ClashGrouping::PrimaryElement => "主构件", ClashGrouping::ModelPair => "模型对" };
        self.status = format!("碰撞分组完成（{label}）：{count} 个分组，{} 条原始结果", results.len());
        self.log(self.status.clone());
    }

    /// Group enabled matrix results by the layer metadata of their A-side element.
    fn group_clash_results_by_layer(&mut self) {
        let Some(matrix) = self.clash_matrix.as_ref() else {
            self.status = "请先执行碰撞矩阵".into();
            return;
        };
        let metadata = self.current_clash_metadata();
        let mut by_layer: std::collections::BTreeMap<String, Vec<(usize, Vec3)>> = Default::default();
        let mut result_index = 0usize;
        for cell in &matrix.cells {
            if !cell.enabled { continue; }
            for result in &cell.results {
                let layer = metadata.get(result.model_a).and_then(|m| m.layer.clone()).unwrap_or_default();
                let layer = if layer.is_empty() { "（无图层）".to_string() } else { layer };
                by_layer.entry(layer).or_default().push((result_index, result.point));
                result_index += 1;
            }
        }
        self.clash_groups = by_layer.into_iter().map(|(layer, members)| {
            let count = members.len() as f64;
            let center = members.iter().map(|(_, p)| *p).fold(Vec3::ZERO, |acc, p| acc + p) / count;
            ClashGroup {
                name: format!("图层 {layer}"),
                grouping: ClashGrouping::Proximity,
                result_indices: members.into_iter().map(|(index, _)| index).collect(),
                representative_point: center,
            }
        }).collect();
        let count = self.clash_groups.len();
        self.status = format!("碰撞分组完成（图层）：{count} 个图层分组");
        self.log(self.status.clone());
    }

    /// AABB query against a freshly built spatial index (盒查询).
    fn spatial_box_query(&mut self) {
        if self.pending_load.is_some() || self.models.is_empty() || self.meshes.len() != self.models.len() {
            self.status = "请先完成模型加载，再执行盒查询".into();
            return;
        }
        let views = self.current_model_views();
        let index = SpatialIndex::build(&views);
        let query = match self.selected_model.and_then(|index| views.get(index)) {
            Some(model) => match Aabb::from_model(model) {
                Some(b) => b,
                None => return,
            },
            None => {
                let mut bounds: Option<(Vec3, Vec3)> = None;
                for model in &views {
                    let Some(b) = Aabb::from_model(model) else { continue };
                    bounds = Some(match bounds {
                        None => (b.min, b.max),
                        Some((amin, amax)) => (
                            Vec3::new(amin.x.min(b.min.x), amin.y.min(b.min.y), amin.z.min(b.min.z)),
                            Vec3::new(amax.x.max(b.max.x), amax.y.max(b.max.y), amax.z.max(b.max.z)),
                        ),
                    });
                }
                match bounds { Some((min, max)) => Aabb { min, max }, None => return }
            }
        };
        let hits = index.query_aabb(query);
        self.status = match self.selected_model {
            Some(_) => format!(
                "盒查询：所选构件包围盒命中 {} 个模型（{}）",
                hits.len(),
                hits.iter().take(6).map(|hit| self.models.get(*hit).map_or("?", |m| m.name.as_str())).collect::<Vec<_>>().join("、")
            ),
            None => format!("盒查询：全场景包围盒命中 {} / {} 个模型", hits.len(), views.len()),
        };
        self.log(self.status.clone());
    }

    /// Spatial index statistics (索引统计).
    fn spatial_index_stats(&mut self) {
        if self.pending_load.is_some() || self.models.is_empty() || self.meshes.len() != self.models.len() {
            self.status = "请先完成模型加载，再统计空间索引".into();
            return;
        }
        let views = self.current_model_views();
        let index = SpatialIndex::build(&views);
        let triangles: usize = self.meshes.iter().map(|mesh| mesh.indices.len() / 3).sum();
        self.status = format!(
            "空间索引统计：{} 个模型网格，{} 个三角面，全部包围盒查询可用",
            index.mesh_count(), triangles
        );
        self.log(self.status.clone());
    }

    /// Every ray hit from the current camera (射线全部).
    fn raycast_all_from_camera(&mut self) {
        if self.pending_load.is_some() || self.models.is_empty() || self.meshes.len() != self.models.len() {
            self.status = "请先完成模型加载，再执行射线检测".into();
            return;
        }
        let views = self.current_model_views();
        let direction = self.camera.direction();
        let eye = self.camera.target + direction * self.camera.distance;
        let ray = Ray {
            origin: Vec3::new(eye.x, eye.y, eye.z),
            direction: Vec3::new(-direction.x, -direction.y, -direction.z),
        };
        let index = SpatialIndex::build(&views);
        let hits = index.raycast_all(ray, 1.0e12);
        if hits.is_empty() {
            self.status = "当前视线未命中任何模型".into();
        } else {
            self.selected_model = Some(hits[0].model_index);
            let listing: Vec<String> = hits.iter().take(20).map(|hit| format!(
                "{} @ {:.3} mm（三角面 {}）",
                self.models.get(hit.model_index).map_or("未知构件", |m| m.name.as_str()), hit.distance, hit.triangle_index
            )).collect();
            self.status = format!("射线命中 {} 个模型：{}", hits.len(), listing.join("；"));
            if hits.len() > 20 { self.log(format!("  另有 {} 个命中未展开", hits.len() - 20)); }
        }
        self.log(self.status.clone());
    }

    /// Link TimeLiner tasks to imported geometry by name/hierarchy (自动关联).
    fn auto_link_timeliner(&mut self) {
        if self.models.is_empty() {
            self.status = "请先加载模型，再执行计划自动关联".into();
            return;
        }
        let snapshots: Vec<ModelSnapshot> = self.models.iter().zip(self.meshes.iter()).map(|(item, mesh)| ModelSnapshot {
            name: item.name.clone(),
            hierarchy_keys: item.hierarchy_keys.clone(),
            bounds: item.bounds,
            mesh: Mesh { vertices: mesh.vertices.clone(), normals: mesh.normals.clone(), indices: mesh.indices.clone(), face_ids: mesh.face_ids.clone(), colormap: mesh.colormap.clone(), edges: mesh.edges.clone() },
        }).collect();
        let views: Vec<ModelGeometry<'_>> = snapshots.iter()
            .map(|item| ModelGeometry::from_parts(&item.name, &item.hierarchy_keys, item.bounds, &item.mesh))
            .collect();
        let count = self.timeliner_schedule.auto_link_by_model_name(&views);
        self.status = format!("计划自动关联完成：{count} 个任务按名称/层级绑定了构件");
        self.log(self.status.clone());
    }

    /// Clear every TimeLiner task attachment (清空关联).
    fn clear_timeliner_links(&mut self) {
        fn visit(tasks: &mut [TimeLinerTask]) {
            for task in tasks {
                task.attached_element_keys.clear();
                visit(&mut task.children);
            }
        }
        visit(&mut self.timeliner_schedule.tasks);
        self.status = "已清空全部任务的构件绑定".into();
        self.log(self.status.clone());
    }

    /// Store the current camera as a quick saved viewpoint (保存视点 on the ribbon).
    fn save_current_viewpoint(&mut self) {
        let name = format!("视点 {}", self.saved_views.len() + 1);
        self.saved_views.push((name.clone(), self.camera));
        self.status = format!("已保存 {name}");
        self.log(self.status.clone());
    }

    /// Own diff options built from the task panel parameters.
    fn revision_diff_options(&self) -> coordination::revision_diff::RevisionDiffOptions {
        let filter = self.diff_name_filter.trim();
        coordination::revision_diff::RevisionDiffOptions {
            geometric_tolerance: self.diff_tolerance_mm.max(0.0),
            transform_tolerance: 1.0e-6,
            compare_properties: self.diff_compare_properties,
            compare_transforms: self.diff_compare_transforms,
            name_filter: if filter.is_empty() { None } else { Some(filter.to_string()) },
        }
    }

    /// Log a one-line summary of the stored diff report (差异摘要).
    fn summarize_revision_diff(&mut self) {
        let Some(report) = &self.revision_diff_report else {
            self.status = "尚无差异结果；请先点击“版本比较”".into();
            self.log(self.status.clone());
            return;
        };
        self.status = format!(
            "差异摘要（{} → {}）：新增 {}，删除 {}，修改 {}，未变 {}",
            report.baseline_name, report.revision_name,
            report.added(), report.removed(), report.modified(), report.unchanged()
        );
        self.log(self.status.clone());
    }

    /// Export the currently selected clash pair as a focused BCF viewpoint.
    /// Component GUIDs are intentionally omitted until importers provide stable identities.
    fn export_selected_clash_bcf(&mut self) {
        if !self.require_known_ir_units("BCF 问题导出") { return; }
        let Some(pair_index) = self.selected_clash_pair else {
            self.status = "请先选择一条碰撞结果".into();
            return;
        };
        let Some(pair) = self.clash_pairs.get(pair_index).cloned() else {
            self.status = "所选碰撞结果已失效，请重新分析".into();
            return;
        };
        let Some(path) = rfd::FileDialog::new()
            .add_filter("BCF 2.1 问题包", &["bcf"])
            .set_file_name("clash-issue.bcf")
            .save_file()
        else { return; };
        let name_a = self.models.get(pair.model_a).map_or("构件 A", |m| m.name.as_str());
        let name_b = self.models.get(pair.model_b).map_or("构件 B", |m| m.name.as_str());
        let mut triangle_pairs = self.clash_contacts.iter()
            .filter(|contact| contact.model_a == pair.model_a && contact.model_b == pair.model_b
                && contact.triangle_a != usize::MAX && contact.triangle_b != usize::MAX)
            .map(|contact| (contact.triangle_a, contact.triangle_b))
            .collect::<Vec<_>>();
        triangle_pairs.sort_unstable();
        triangle_pairs.dedup();
        let description = format!(
            "Navifuse hard-clash review. Components: {} <-> {}. Reported triangle contacts: {}. Unique triangle pairs: {}. Contact-point centroid: ({:.3}, {:.3}, {:.3}) mm. Contact bounds are not a penetration-volume measurement. Stable component GUIDs are not available from the current importer, so component selection is not serialized.",
            name_a, name_b, pair.contact_count, pair.unique_triangle_pair_count,
            pair.centroid.x, pair.centroid.y, pair.centroid.z
        );
        let direction = self.camera.direction();
        let eye = self.camera.target + direction * self.camera.distance;
        let forward = -direction.normalize_or_zero();
        let up_axis = if forward.dot(DVec3::Z).abs() > 0.985 { DVec3::Y } else { DVec3::Z };
        let right = forward.cross(up_axis).normalize_or_zero();
        let camera_up = right.cross(forward).normalize_or_zero();
        let mut topic = BcfTopic::issue(
            format!("Hard clash: {} / {}", name_a, name_b),
            description,
        );
        let triangle_pair_sample = triangle_pairs.iter().take(200)
            .map(|(a, b)| format!("{a}:{b}"))
            .collect::<Vec<_>>()
            .join(", ");
        let omitted_pairs = triangle_pairs.len().saturating_sub(200);
        topic.comment = Some(if omitted_pairs > 0 {
            format!(
                "Triangle-pair indices (zero-based; A/B order follows the topic components): {triangle_pair_sample}. {omitted_pairs} additional unique pairs omitted from this comment; the issue description retains the total count."
            )
        } else {
            format!(
                "Triangle-pair indices (zero-based; A/B order follows the topic components): {triangle_pair_sample}"
            )
        });
        topic.camera = BcfCamera {
            viewpoint: [eye.x, eye.y, eye.z],
            direction: [forward.x, forward.y, forward.z],
            up: [camera_up.x, camera_up.y, camera_up.z],
            field_of_view: 45.0,
            aspect_ratio: if self.last_aspect.is_finite() && self.last_aspect > 0.01 { self.last_aspect as f64 } else { 16.0 / 9.0 },
            metres_per_unit: 0.001,
            orthographic: self.camera.orthographic,
            view_to_world_scale: 1.1547 * self.camera.distance,
        };
        let result = export_bcf21(&[topic], "Navifuse").and_then(|bytes| {
            let mut file = File::create(&path).map_err(|e| format!("无法创建 BCF 文件：{e}"))?;
            file.write_all(&bytes).map_err(|e| format!("写入 BCF 文件失败：{e}"))?;
            Ok(bytes.len())
        });
        match result {
            Ok(size) => {
                self.status = format!("碰撞 BCF 已导出：{} bytes", size);
                self.log(format!("碰撞问题包导出：{}（{} bytes）", path.display(), size));
            }
            Err(error) => {
                self.status = format!("碰撞 BCF 导出失败：{error}");
                self.log(self.status.clone());
            }
        }
    }


    fn classify_clash_discipline(hierarchy: &[String], name: &str) -> String {
        let labels = hierarchy.iter().map(String::as_str).chain(std::iter::once(name)).collect::<Vec<_>>();
        let text = labels.join(" ").to_ascii_lowercase();
        let categories: [(&str, &[&str]); 5] = [
            ("建筑", &["architecture", "architectural", "wall", "door", "window", "room", "facade", "建筑", "墙", "门窗", "房间"]),
            ("结构", &["structural", "structure", "steel", "beam", "column", "slab", "foundation", "frame", "结构", "钢结构", "梁", "柱", "基础"]),
            ("机电", &["mep", "mechanical", "hvac", "duct", "pipe", "plumbing", "electrical", "cable", "tray", "fire protection", "暖通", "风管", "管道", "电气", "电缆", "消防"]),
            ("土建", &["civil", "road", "terrain", "site", "earthwork", "infrastructure", "道路", "场地", "土方", "地形"]),
            ("工艺设备", &["process", "equipment", "vessel", "pump", "compressor", "工艺", "设备", "泵", "容器"]),
        ];
        for (category, tokens) in categories {
            if tokens.iter().any(|token| text.contains(*token)) {
                return category.to_string();
            }
        }
        let root = hierarchy.first().map(String::as_str).filter(|value| !value.trim().is_empty());
        root.map(|value| format!("模型：{value}")).unwrap_or_else(|| "未分类模型".to_string())
    }

    fn current_clash_metadata(&self) -> Vec<ClashElementMetadata> {
        if let Some(document) = self.ir_document.as_deref() {
            let node_ids: Option<Vec<_>> = self.ir_model_refs.iter().map(|identity| match identity {
                ConsumedModelRef::Node { node_id, .. } => Some(*node_id),
                ConsumedModelRef::Occurrence { .. } => None,
            }).collect();
            if let Some(node_ids) = node_ids {
                return coordination::ir_adapter::clash_metadata_for_nodes(document, &node_ids);
            }

            let occurrence_ids: Option<Vec<_>> = self.ir_model_refs.iter().map(|identity| match identity {
                ConsumedModelRef::Occurrence { occurrence_id, .. } => Some(*occurrence_id),
                ConsumedModelRef::Node { .. } => None,
            }).collect();
            if let Some(occurrence_ids) = occurrence_ids {
                return coordination::ir_adapter::clash_metadata_for_occurrences(document, &occurrence_ids);
            }
        }

        self.models.iter().map(|item| ClashElementMetadata {
            model_name: Some(item.hierarchy.first().cloned().unwrap_or_else(|| item.name.clone())),
            discipline: Some(Self::classify_clash_discipline(&item.hierarchy, &item.name)),
            layer: item.hierarchy.get(item.hierarchy.len().saturating_sub(2)).cloned(),
            group_key: if item.hierarchy_keys.len() > 1 {
                Some(item.hierarchy_keys[..item.hierarchy_keys.len()-1].join("/"))
            } else { None },
            element_key: if item.hierarchy_keys.is_empty() { None } else { Some(item.hierarchy_keys.join("/")) },
            ..Default::default()
        }).collect()
    }

    fn import_clash_matrix_xml(&mut self) {
        if self.models.len() < 2 || self.meshes.len() != self.models.len() {
            self.status = "导入碰撞报告前请先加载对应的模型".into();
            return;
        }
        let Some(path) = rfd::FileDialog::new().add_filter("Navisworks Clash Report XML", &["xml"]).pick_file() else { return; };
        let xml = match std::fs::read_to_string(&path) {
            Ok(value) => value,
            Err(error) => {
                self.status = format!("读取碰撞 XML 失败：{error}");
                self.log(self.status.clone());
                return;
            }
        };
        let views = self.current_model_views();
        let metadata = self.current_clash_metadata();
        match parse_navisworks_clash_report_xml(&xml, &views, &metadata) {
            Ok(matrix) => {
                let total = matrix.total_clashes();
                let tests = matrix.cells.len();
                self.clash_matrix = Some(matrix);
                self.clash_groups.clear();
                self.status = format!("已导入 Navisworks 碰撞报告：{tests} 个检测单元，{total} 条结果");
                self.log(format!("{}：{}", self.status, path.display()));
            }
            Err(error) => {
                self.status = format!("Navisworks 碰撞 XML 解析失败：{error}");
                self.log(self.status.clone());
            }
        }
    }

    fn export_clash_matrix_report(&mut self, format: &str) {
        if format == "BCF 2.1" && !self.require_known_ir_units("BCF 碰撞报告导出") { return; }
        let Some(matrix) = self.clash_matrix.as_ref() else {
            self.status = "请先执行碰撞矩阵，再导出报告".into();
            return;
        };
        let (extension, filename) = match format {
            "HTML" => ("html", "clash-report.html"),
            "Navisworks XML" => ("xml", "clash-report.xml"),
            "Collision XML" => ("xml", "collision-report.xml"),
            "BCF 2.1" => ("bcfzip", "clash-report.bcfzip"),
            _ => ("json", "clash-report.json"),
        };
        let Some(path) = rfd::FileDialog::new().add_filter(format!("{format} 报告"), &[extension])
            .set_file_name(filename).save_file() else { return; };
        let views = self.current_model_views();
        let metadata = self.current_clash_metadata();
        let content: Result<Vec<u8>, String> = match format {
            "HTML" => Ok(export_html_clash_report(matrix, &views).into_bytes()),
            "Navisworks XML" | "Collision XML" => Ok(serialize_navisworks_clash_report_xml(matrix, &views, &metadata).into_bytes()),
            "BCF 2.1" => matrix.export_bcf21_with_metadata(&views, &metadata),
            _ => Ok(matrix.to_json(&views).into_bytes()),
        };
        let result = content.and_then(|bytes| {
            std::fs::write(&path, &bytes).map_err(|error| format!("写入碰撞报告失败：{error}"))?;
            Ok(bytes.len())
        });
        match result {
            Ok(size) => {
                self.status = format!("{format} 碰撞报告已导出：{} bytes", size);
                self.log(format!("{}：{}", self.status, path.display()));
            }
            Err(error) => {
                self.status = format!("碰撞报告导出失败：{error}");
                self.log(self.status.clone());
            }
        }
    }

    fn current_model_views(&self) -> Vec<ModelGeometry<'_>> {
        self.models.iter().zip(self.meshes.iter())
            .map(|(item, mesh)| ModelGeometry::from_parts(&item.name, &item.hierarchy_keys, item.bounds, mesh))
            .collect()
    }

    fn analyze_section(&mut self) {
        if !self.require_known_ir_units("剖切分析") { return; }
        if self.pending_load.is_some() || self.models.is_empty() || self.meshes.len() != self.models.len() {
            self.status = "请先完成模型加载，再执行剖切分析".into();
            return;
        }
        let views = self.current_model_views();
        let z = views.iter().map(|m| (m.bounds.min.z + m.bounds.max.z) * 0.5).sum::<f64>() / views.len() as f64;
        let Some(plane) = SectionPlane::new(Vec3::new(0.0, 0.0, 1.0), z) else { return; };
        let results = section_models(&views, plane, 0.01);
        let contours: usize = results.iter().map(|r| r.contours.polylines.len()).sum();
        let points: usize = results.iter().map(|r| r.contours.polylines.iter().map(Vec::len).sum::<usize>()).sum();
        self.status = format!("剖切分析完成：{} 个构件，{} 条截面轮廓，{} 个轮廓点（Z={:.3} mm）", results.len(), contours, points, z);
        self.log(self.status.clone());
    }

    fn analyze_spatial_index(&mut self) {
        if self.pending_load.is_some() || self.models.is_empty() || self.meshes.len() != self.models.len() {
            self.status = "请先完成模型加载，再建立空间索引".into();
            return;
        }
        let views = self.current_model_views();
        let index = SpatialIndex::build(&views);
        let hits = views.first().and_then(|model| Aabb::from_model(model)).map(|query| index.query_aabb(query).len()).unwrap_or(0);
        self.status = format!("空间索引已建立：{} 个模型，首个构件包围盒查询命中 {} 个模型", index.mesh_count(), hits);
        self.log(self.status.clone());
    }

    fn raycast_from_camera(&mut self) {
        if self.pending_load.is_some() || self.models.is_empty() || self.meshes.len() != self.models.len() {
            self.status = "请先完成模型加载，再执行射线拾取".into();
            return;
        }
        let views = self.current_model_views();
        let direction = self.camera.direction();
        let eye = self.camera.target + direction * self.camera.distance;
        let ray = Ray {
            origin: Vec3::new(eye.x, eye.y, eye.z),
            direction: Vec3::new(-direction.x, -direction.y, -direction.z),
        };
        let index = SpatialIndex::build(&views);
        match index.raycast(ray, 1.0e12) {
            Some(hit) => {
                self.selected_model = Some(hit.model_index);
                self.status = format!("射线命中：{}，三角面 {}，距离 {:.3} mm", self.models.get(hit.model_index).map_or("未知构件", |m| m.name.as_str()), hit.triangle_index, hit.distance);
            }
            None => self.status = "当前视线未命中模型".into(),
        }
        self.log(self.status.clone());
    }

    fn measure_selected_model(&mut self) {
        if !self.require_known_ir_units("尺寸/面积/体积测量") { return; }
        if self.pending_load.is_some() || self.meshes.is_empty() || self.meshes.len() != self.models.len() {
            self.status = "请先完成模型加载，再执行测量".into();
            return;
        }
        let index = self.selected_model.unwrap_or(0).min(self.meshes.len() - 1);
        let views = self.current_model_views();
        let metrics = measure_mesh(&views[index]);
        self.status = format!("{}：表面积 {:.3} mm²，体积 {:.3} mm³，质心 ({:.3}, {:.3}, {:.3}) mm；有效三角面 {}", self.models[index].name, metrics.surface_area, metrics.volume, metrics.centroid.x, metrics.centroid.y, metrics.centroid.z, metrics.valid_triangle_count);
        self.log(self.status.clone());
    }

    fn set_revision_baseline(&mut self) {
        if self.pending_load.is_some() || self.models.is_empty() || self.meshes.len() != self.models.len() {
            self.status = "请先完成模型加载，再建立版本基线".into();
            return;
        }
        self.revision_baseline = Some(self.models.iter().zip(self.meshes.iter()).map(|(item, mesh)| ModelSnapshot {
            name: item.name.clone(),
            hierarchy_keys: item.hierarchy_keys.clone(),
            bounds: item.bounds,
            mesh: Mesh { vertices: mesh.vertices.clone(), normals: mesh.normals.clone(), indices: mesh.indices.clone(), face_ids: mesh.face_ids.clone(), colormap: mesh.colormap.clone(), edges: mesh.edges.clone() },
        }).collect());
        self.status = format!("已保存版本基线：{} 个构件。打开新版本后点击“版本比较”", self.models.len());
        self.log(self.status.clone());
    }

    fn compare_revision(&mut self) {
        let Some(baseline) = self.revision_baseline.as_ref() else {
            self.status = "尚未建立版本基线，请先点击“设为基线”".into();
            return;
        };
        if self.pending_load.is_some() || self.models.is_empty() || self.meshes.len() != self.models.len() {
            self.status = "请先加载待比较的新版本模型".into();
            return;
        }
        let old: Vec<ModelGeometry<'_>> = baseline.iter().map(|m| ModelGeometry::from_parts(&m.name, &m.hierarchy_keys, m.bounds, &m.mesh)).collect();
        let new = self.current_model_views();
        let options = self.revision_diff_options();
        let report = coordination::revision_diff::diff_models_with_metadata(
            &old, &[], &new, &[], &options, "基线", "当前版本");
        let added = report.added();
        let removed = report.removed();
        let modified = report.modified();
        let unchanged = report.unchanged();
        self.revision_diff_report = Some(report);
        self.revision_diff_view = 0;
        self.status = format!("版本比较完成：新增 {added}，删除 {removed}，修改 {modified}，未变化 {unchanged}");
        self.log(self.status.clone());
    }

    /// Export the baseline/revision difference report, mirroring NwcIO Compatibility's
    /// NwcDiffReport.SaveJson / SaveBcf. Uses the property/transform-aware diff so the
    /// exported report carries geometry, transform and property changes.
    fn export_revision_diff(&mut self, format: &str) {
        let Some(baseline) = self.revision_baseline.clone() else {
            self.status = "尚未建立版本基线，请先点击“设为基线”".into();
            return;
        };
        if self.pending_load.is_some() || self.models.is_empty() || self.meshes.len() != self.models.len() {
            self.status = "请先加载待比较的新版本模型".into();
            return;
        }
        let old_views: Vec<ModelGeometry<'_>> = baseline.iter()
            .map(|m| ModelGeometry::from_parts(&m.name, &m.hierarchy_keys, m.bounds, &m.mesh))
            .collect();
        let new_views = self.current_model_views();
        let diff_options = self.revision_diff_options();
        let report = coordination::revision_diff::diff_models_with_metadata(
            &old_views, &[], &new_views, &[], &diff_options, "基线", "当前版本");
        let (extension, filter, filename) = match format {
            "BCF" => ("bcfzip", "BCF 2.1 差异问题包", "revision-diff.bcfzip"),
            _ => ("json", "差异报告 JSON", "revision-diff.json"),
        };
        let Some(path) = rfd::FileDialog::new().add_filter(filter, &[extension])
            .set_file_name(filename).save_file() else { return; };
        let content: Result<Vec<u8>, String> = match format {
            "BCF" => report.export_bcf21(&old_views, &new_views),
            _ => Ok(report.to_json().into_bytes()),
        };
        let result = content.and_then(|bytes| {
            std::fs::write(&path, &bytes).map_err(|e| format!("写入差异报告失败：{e}"))?;
            Ok(bytes.len())
        });
        self.status = match result {
            Ok(size) => format!("差异报告（{format}）已导出：{} bytes", size),
            Err(error) => format!("差异报告导出失败：{error}"),
        };
        self.log(self.status.clone());
    }

    fn import_timeliner(&mut self) {
        let Some(path) = rfd::FileDialog::new().add_filter("TimeLiner / Project schedule", &["xml", "xer", "csv"]).pick_file() else { return; };
        let result = std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|data| {
            match path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
                "xer" => coordination::timeliner_exchange::read_primavera_xer(&data),
                "csv" => coordination::timeliner_exchange::read_timeliner_csv(&data),
                // Both Navisworks and MS Project schedules use .xml; sniff the root element
                // so an MS Project XML import is not misparsed as a Navisworks schedule.
                _ => {
                    let trimmed = data.trim_start();
                    if trimmed.contains("<Project") && trimmed.contains("schemas.microsoft.com/project") {
                        read_ms_project_xml(&data)
                    } else {
                        TimeLinerSchedule::read_navisworks_xml(&data)
                    }
                }
            }
        });
        match result {
            Ok(schedule) => {
                let count = schedule.flatten().len();
                self.timeliner_schedule = schedule;
                self.status = format!("TimeLiner 导入完成：{} 个任务", count);
            }
            Err(error) => self.status = format!("TimeLiner 导入失败：{error}"),
        }
        self.log(self.status.clone());
    }

    fn export_timeliner(&mut self, format: &str) {
        let (extension, filter, content) = match format {
            "MS Project XML" => ("xml", "MS Project XML", write_ms_project_xml(&self.timeliner_schedule)),
            "Primavera XER" => ("xer", "Primavera XER", write_primavera_xer(&self.timeliner_schedule)),
            "CSV" => ("csv", "TimeLiner CSV", write_timeliner_csv(&self.timeliner_schedule)),
            _ => ("xml", "Navisworks TimeLiner XML", self.timeliner_schedule.write_navisworks_xml()),
        };
        let Some(path) = rfd::FileDialog::new().add_filter(filter, &[extension]).set_file_name(format!("timeliner.{extension}")).save_file() else { return; };
        let result = std::fs::write(&path, content.as_bytes());
        self.status = match result {
            Ok(()) => format!("TimeLiner {} 导出完成：{}", format, path.display()),
            Err(error) => format!("TimeLiner 导出失败：{error}"),
        };
        self.log(self.status.clone());
    }

    fn save_project(&mut self) {
        let Some(source) = self.current_file.as_ref() else {
            self.status = "请先打开模型，再保存工程".into();
            return;
        };
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Navifuse 工程", &["navifuse"])
            .set_file_name("工程.navifuse")
            .save_file() else { return; };
        let project = serde_json::json!({
            "format": "NavifuseProject",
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
            "clash_tolerance_mm": self.clash_tolerance_mm,
            "clash_group_radius_mm": self.clash_group_radius_mm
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
            .add_filter("Navifuse 工程", &["navifuse"])
            .pick_file() else { return; };
        let loaded = std::fs::read(&project_path)
            .map_err(|error| format!("读取工程失败：{error}"))
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes)
                .map_err(|error| format!("工程文件格式错误：{error}")));
        let project = match loaded {
            Ok(value) if value["format"] == "NavifuseProject" && value["version"] == 1 => value,
            Ok(_) => {
                self.status = "不支持的 Navifuse 工程版本".into();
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
        self.clash_tolerance_mm = project["clash_tolerance_mm"].as_f64().unwrap_or(0.1);
        self.clash_group_radius_mm = project["clash_group_radius_mm"].as_f64().unwrap_or(100.0);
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
            self.selected_face = None;
            self.selected_edge = None;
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

    /// Center the camera on a reported clash cluster without implying that its
    /// contact-point bounds are a physical penetration volume.
    fn fit_clash_pair(&mut self, index: usize) {
        let Some(pair) = self.clash_pairs.get(index) else { return; };
        let center = DVec3::new(pair.centroid.x, pair.centroid.y, pair.centroid.z);
        let cluster_size = pair.bounds.map_or(0.0, |bounds| {
            DVec3::new(bounds.max.x - bounds.min.x,
                bounds.max.y - bounds.min.y,
                bounds.max.z - bounds.min.z).length()
        });
        let model_scale = self.model_bounds().map_or(1.0, |(min, max)| (max - min).length());
        self.camera.target = center;
        self.camera.distance = (cluster_size * 4.0).max(model_scale * 0.04).max(1.0);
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
        selected_face: Option<u64>,
        selected_edge: Option<usize>,
        clash_triangles: &[usize],
        color_override: Option<[f32; 3]>,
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
            // Appearance Profiler override (muted: preserves shading, applies to all faces of the model).
            if let Some(tint) = color_override {
                color = [tint[0], tint[1], tint[2]];
            }
            if selected_model == Some(model_index) && selected_face == Some(face_id) {
                color = [1.0, 0.58, 0.12];
            }
            if clash_triangles.binary_search(&triangle).is_ok() {
                color = [1.0, 0.18, 0.72];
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

        for model_index in 0..self.meshes.len() {
            if !self.dirty_models[model_index] {
                continue;
            }
            let mesh = &self.meshes[model_index];
            self.model_vertex_cache[model_index] = if self.models.get(model_index).is_some_and(|model| model.visible) {
                let mut clash_triangles = Vec::new();
                if let Some(pair_index) = self.selected_clash_pair {
                    if let Some(pair) = self.clash_pairs.get(pair_index) {
                        for contact in self.clash_contacts.iter().filter(|contact|
                            (contact.model_a == pair.model_a && contact.model_b == pair.model_b)
                                || (contact.model_a == pair.model_b && contact.model_b == pair.model_a)) {
                            if contact.model_a == model_index && contact.triangle_a != usize::MAX {
                                clash_triangles.push(contact.triangle_a);
                            }
                            if contact.model_b == model_index && contact.triangle_b != usize::MAX {
                                clash_triangles.push(contact.triangle_b);
                            }
                        }
                    }
                }
                clash_triangles.sort_unstable();
                clash_triangles.dedup();
                let tint = self.model_color_overrides.iter()
                    .find(|(idx, _)| *idx == model_index)
                    .map(|(_, argb)| {
                        let c = RgbaColor::from_u32(*argb, true);
                        [c.r, c.g, c.b]
                    });
                Self::build_model_vertices(mesh, model_index, self.selected_model, self.selected_face, self.selected_edge, &clash_triangles, tint)
            } else {
                (Vec::new(), Vec::new())
            };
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
        self.dirty_models.fill(false);
        self.grid_dirty = false;
        self.geometry_dirty = uploads_remaining;
        self.render_dirty = uploads_remaining;
        self.last_aspect = aspect;
    }

    /// Raycasts a screen position into the scene and returns the hit point.
    fn pick_measure_point(&self, rect: Rect, screen_pos: Pos2) -> Option<Vec3> {
        let views = self.current_model_views();
        if views.is_empty() { return None; }
        let aspect = (rect.width() / rect.height().max(1.0)).max(0.01);
        let radius = self.model_bounds()
            .map(|(min, max)| (max - min).length() * 0.5).unwrap_or(100.0).max(1.0);
        let (view_projection, _) = self.camera.matrices(aspect as f64, radius);
        let inverse = view_projection.inverse();
        let x = ((screen_pos.x - rect.left()) / rect.width()) * 2.0 - 1.0;
        let y = 1.0 - ((screen_pos.y - rect.top()) / rect.height()) * 2.0;
        let near = inverse * cadrum::glam::DVec4::new(x as f64, y as f64, 0.0, 1.0);
        let far = inverse * cadrum::glam::DVec4::new(x as f64, y as f64, 1.0, 1.0);
        let origin = near.truncate() / near.w;
        let dir = (far.truncate() / far.w - origin).normalize();
        let ray = Ray {
            origin: Vec3::new(origin.x, origin.y, origin.z),
            direction: Vec3::new(dir.x, dir.y, dir.z),
        };
        SpatialIndex::build(&views).raycast(ray, 1.0e12).map(|hit| hit.point)
    }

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
        if !self.models.get(model_index)?.visible { return None; }
        let mesh = self.meshes.get(model_index)?;
        let aspect = (rect.width() / rect.height().max(1.0)).max(0.01);
        let radius = self.model_bounds()
            .map(|(min, max)| (max - min).length() * 0.5)
            .unwrap_or(100.0).max(1.0);
        let (matrix, _) = self.camera.matrices(aspect as f64, radius);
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
        let mut previous: Option<DVec3> = None;
        let mut edge_index = 0usize;
        let mut nearest = 9.0f32;
        let mut selected = None;
        for point in &mesh.edges {
            if !point.is_finite() { previous = None; continue; }
            if let Some(last) = previous {
                if let (Some(a), Some(b)) = (project(last), project(*point)) {
                    let segment = b - a;
                    let length_sq = segment.length_sq();
                    let t = if length_sq > 1.0e-6 {
                        ((screen_pos - a).dot(segment) / length_sq).clamp(0.0, 1.0)
                    } else { 0.0 };
                    let distance = screen_pos.distance(a + segment * t);
                    if distance < nearest {
                        nearest = distance;
                        selected = Some(edge_index);
                    }
                }
                edge_index += 1;
            }
            previous = Some(*point);
        }
        selected
    }

    fn draw_viewport(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.strong("三维视口");
            ui.separator();
            ui.label(format!("三角面 {} / {}", self.visible_triangles, self.total_triangles));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("清除选择").clicked() {
                    self.selected_face = None;
                    self.selected_edge = None;
                    if let Some(index) = self.selected_model { self.mark_model_dirty(index); }
                    self.geometry_dirty = true;
                    self.render_dirty = true;
                }
                if ui.selectable_label(self.edge_selection_mode, "边选择").clicked() {
                    self.edge_selection_mode = !self.edge_selection_mode;
                    self.selected_face = None;
                    self.selected_edge = None;
                    if let Some(index) = self.selected_model { self.mark_model_dirty(index); }
                    self.geometry_dirty = true;
                    self.render_dirty = true;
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

        // Overlay clash-pair centroids in screen space. These are review markers,
        // not penetration vectors or exact contact-face outlines. Keep their screen
        // positions for direct marker picking below.
        let mut clash_marker_hits: Vec<(Pos2, usize)> = Vec::new();
        if !self.clash_pairs.is_empty() {
            let direction = self.camera.direction();
            let eye = self.camera.target + direction * self.camera.distance;
            let up_axis = if direction.dot(DVec3::Z).abs() > 0.985 { DVec3::Y } else { DVec3::Z };
            let forward = (self.camera.target - eye).normalize();
            let right = forward.cross(up_axis).normalize();
            let camera_up = right.cross(forward);
            let aspect = rect.width() as f64 / rect.height().max(1.0) as f64;
            let half_height = (self.camera.distance * 0.38).max(self.model_bounds().map_or(1.0, |(a,b)| (b-a).length() * 0.015)).max(0.001);
            let tan_half_fov = (45.0_f64.to_radians() * 0.5).tan();
            for (index, pair) in self.clash_pairs.iter().enumerate() {
                let point = DVec3::new(pair.centroid.x, pair.centroid.y, pair.centroid.z);
                let relative = point - eye;
                let depth = relative.dot(forward);
                if depth <= 0.0 { continue; }
                let (nx, ny) = if self.camera.orthographic {
                    (relative.dot(right) / (half_height * aspect), relative.dot(camera_up) / half_height)
                } else {
                    (relative.dot(right) / (depth * tan_half_fov * aspect), relative.dot(camera_up) / (depth * tan_half_fov))
                };
                if nx.abs() > 1.05 || ny.abs() > 1.05 { continue; }
                let center = rect.center();
                let screen = Pos2::new(center.x + (nx as f32) * rect.width() * 0.5,
                    center.y - (ny as f32) * rect.height() * 0.5);
                clash_marker_hits.push((screen, index));
                let selected = self.selected_clash_pair == Some(index);
                let radius = if selected { 8.0 } else { 5.0 };
                let color = if selected { Color32::YELLOW } else { Color32::from_rgb(255, 92, 72) };
                painter.circle_filled(screen, radius, color);
                painter.circle_stroke(screen, radius + 2.0, egui::Stroke::new(1.5, Color32::WHITE));
                painter.text(screen + Vec2::new(9.0, -9.0), egui::Align2::LEFT_BOTTOM,
                    pair.contact_count.to_string(), egui::FontId::proportional(11.0), Color32::WHITE);
            }
        }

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
                if self.measure_pick_mode {
                    if let Some(point) = self.pick_measure_point(rect, pos) {
                        self.measure_points.push(point);
                        self.status = format!("测量取点 #{}：({:.1}, {:.1}, {:.1}) mm",
                            self.measure_points.len(), point.x, point.y, point.z);
                    } else {
                        self.status = "未命中模型表面，取点未记录".into();
                    }
                    self.log(self.status.clone());
                    return;
                }
                let picked_clash = clash_marker_hits.iter()
                    .filter_map(|(screen, index)| {
                        let distance = pos.distance(*screen);
                        (distance <= 13.0).then_some((distance, *index))
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0))
                    .map(|(_, index)| index);
                if let Some(index) = picked_clash {
                    self.selected_clash_pair = Some(index);
                    self.mark_all_models_dirty();
                    self.geometry_dirty = true;
                    self.render_dirty = true;
                    if let Some(pair) = self.clash_pairs.get(index) {
                        let model_index = pair.model_a;
                        if self.models.get(model_index).is_some_and(|model| model.visible) {
                            self.selected_model = Some(model_index);
                            self.selected_face = None;
                            self.selected_edge = None;
                            self.fit_clash_pair(index);
                            self.status = "已选择碰撞标记并定位到碰撞区域".into();
                        } else {
                            self.status = "碰撞标记已选择，但构件 A 当前已隐藏".into();
                        }
                    }
                } else if self.edge_selection_mode {
                    self.selected_edge = self.pick_edge(rect, pos);
                    self.selected_face = None;
                    self.status = self.selected_edge
                        .map(|edge| format!("已选择 Edge #{edge}"))
                        .unwrap_or_else(|| "未选中拓扑边".into());
                } else {
                    self.selected_face = self.pick_face(rect, pos);
                    self.selected_edge = None;
                    self.status = self.selected_face
                        .map(|face| format!("已选择 Face #{face}"))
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
        egui::Area::new(egui::Id::unique("mycad_view_cube"))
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
            let topology_kind = if self.ir_document.is_some() { "Mesh" } else { "Solid" };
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
/// caption pinned at the bottom. The strip height is uniform; when the page
/// content is narrower than the viewport the panel simply shrinks (the viewport
/// moves up to fill the remaining space).
///
/// Every ribbon page must be composed from these groups. Mixing bare sliders or
/// checkboxes directly into the page-level `ui.horizontal` lets their intrinsic
/// width push the following buttons far to the right (the bug seen in 分析/校审).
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

impl eframe::App for MyCadApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_step_load(ui.ctx());
        self.poll_clash_job();
        // Four task-oriented workspaces: review, coordination and export are separated.
        egui::Panel::top("ribbon").resizable(false).show(ui, |ui| {
            egui::Frame::new()
                .fill(ui.visuals().panel_fill)
                .inner_margin(egui::Margin { left: 10, right: 10, top: 3, bottom: 0 })
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (index, label) in ["文件", "碰撞", "协同", "视图", "工具", "导出", "帮助"].iter().enumerate() {
                            let selected = self.ribbon_tab == index;
                            let color = if selected { Color32::from_rgb(112, 177, 235) } else { ui.visuals().text_color() };
                            if ui.add_sized([104.0, 29.0],
                                egui::Button::new(egui::RichText::new(*label).size(14.0).color(color).strong())
                                    .fill(if selected { Color32::from_rgb(48, 82, 119) } else { Color32::TRANSPARENT })
                                    .stroke(egui::Stroke::NONE)
                                    .corner_radius(5.0)
                            ).clicked() { self.ribbon_tab = index; }
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            egui::ComboBox::from_id_salt("mycad_theme_selector")
                                .selected_text(["深色·工业", "深色·蓝灰", "浅色·工程"][self.theme.min(2)])
                                .width(116.0)
                                .show_ui(ui, |ui| {
                                    for (value, label) in [(0, "深色·工业"), (1, "深色·蓝灰"), (2, "浅色·工程")] {
                                        if ui.selectable_value(&mut self.theme, value, label).changed() {
                                            apply_cad_theme(ui.ctx(), self.theme);
                                        }
                                    }
                                });
                            ui.separator();
                            let filename = self.current_file.as_ref()
                                .and_then(|path| path.file_name())
                                .and_then(|name| name.to_str())
                                .unwrap_or("未加载文件");
                            ui.add_sized([220.0, 26.0],
                                egui::Label::new(egui::RichText::new(filename).weak().size(11.0)).truncate());

                        });
                    });
                });
            egui::Frame::new()
                .fill(ui.visuals().panel_fill)
                .inner_margin(egui::Margin { left: 12, right: 12, top: 4, bottom: 2 })
                .show(ui, |ui| {
                    egui::ScrollArea::horizontal().auto_shrink([false, false])
                        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                        .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            // Tab order follows the NwcIO Compatibility work domains:
                            // 文件 / 碰撞 / 协同 / 视图 / 工具 / 导出 / 帮助.
                            // Only commands and a few high-frequency compact values live here;
                            // detailed parameters live in the contextual task panel on the right.
                            match self.ribbon_tab {
                                0 => {
                                    ribbon_group(ui, "文档", |ui| {
                                        ui.horizontal(|ui| {
                                            for (icon, label, action) in [
                                                ("📂", "打开模型", 0_u8),
                                                ("💾", "保存", 1),
                                                ("📑", "另存为", 2),
                                                ("🧱", "示例模型", 3),
                                            ] {
                                                if ribbon_button(ui, &format!("{icon}\n{label}"), label) {
                                                    match action {
                                                        0 => self.open_step(),
                                                        1 => self.save_step(),
                                                        2 => self.save_step_as(),
                                                        _ => self.add_demo_model(),
                                                    }
                                                }
                                            }
                                        });
                                    });
                                    ui.separator();
                                    ribbon_group(ui, "工程", |ui| {
                                        ui.horizontal(|ui| {
                                            if ribbon_button(ui, "🗂\n保存工程", "保存当前工程状态") {
                                                self.save_project();
                                            }
                                            if ribbon_button(ui, "📁\n打开工程", "打开工程文件") {
                                                self.open_project();
                                                apply_cad_theme(ui.ctx(), self.theme);
                                            }
                                        });
                                    });
                                }
                                1 => {
                                    // 碰撞 — action-only ribbon; tolerance, A/B sets and
                                    // rule editing live in the right task panel.
                                    ribbon_group_more(ui, "测试", |ui, section| match section {
                                        RibbonSection::Main => {
                                            ui.horizontal(|ui| {
                                                let run = egui::containers::menu::MenuButton::from_button(
                                                    egui::Button::new(egui::RichText::new("▶\n运行").size(11.0))
                                                        .min_size(egui::vec2(RIBBON_BUTTON_SIZE[0], RIBBON_BUTTON_SIZE[1])),
                                                );
                                                run.ui(ui, |ui| {
                                                    for (value, label, tip) in [
                                                        (ClashTestType::Hard, "硬碰撞 Hard", "三角面级相交；容差为最小穿透阈值"),
                                                        (ClashTestType::Clearance, "净距 Clearance", "网格最短距离不超过容差"),
                                                        (ClashTestType::Duplicates, "重复 Duplicates", "几何与拓扑一致的重复构件"),
                                                        (ClashTestType::Conservative, "保守 Conservative", "仅包围盒重叠，无三角面测试"),
                                                    ] {
                                                        if ui.selectable_value(&mut self.clash_test_type, value, label).on_hover_text(tip).clicked() {
                                                            self.run_clash_test();
                                                            ui.close();
                                                        }
                                                    }
                                                });
                                                if ribbon_button(ui, "⏹\n停止", "停止正在运行的碰撞检测并丢弃结果") {
                                                    self.stop_clash_test();
                                                }
                                            });
                                        }
                                        RibbonSection::More => {
                                            ui.set_min_width(120.0);
                                            ui.label(egui::RichText::new("容差快捷值（mm）").size(10.5).weak());
                                            for value in [0.0, 0.5, 1.0, 5.0, 10.0] {
                                                if ui.selectable_label(self.clash_tolerance_mm == value, format!("{value}"))
                                                    .on_hover_text(format!("容差快捷值 {value} mm")).clicked() {
                                                    self.clash_tolerance_mm = value;
                                                }
                                            }
                                        }
                                    });
                                    ui.separator();
                                    ribbon_group(ui, "选择", |ui| {
                                        ui.horizontal(|ui| {
                                            if ribbon_button(ui, "🅰\nA 选择", "将当前选中构件设为检测 A 侧") {
                                                self.capture_clash_selection('A');
                                            }
                                            if ribbon_button(ui, "🅱\nB 选择", "将当前选中构件设为检测 B 侧") {
                                                self.capture_clash_selection('B');
                                            }
                                            let only_label = if self.clash_selected_only { "✓\n仅所选" } else { " \n仅所选" };
                                            if ribbon_button(ui, only_label, "仅在 A/B 选择集之间检测") {
                                                self.clash_selected_only = !self.clash_selected_only;
                                            }
                                            if ribbon_button(ui, "🌐\n全部", "清除 A/B 选择，检测全部构件") {
                                                self.clash_selection_a.clear();
                                                self.clash_selection_b.clear();
                                                self.clash_selected_only = false;
                                            }
                                        });
                                    });
                                    ui.separator();
                                    ribbon_group(ui, "规则", |ui| {
                                        ui.horizontal(|ui| {
                                            let same_layer = if self.clash_ignore_same_layer { "✓\n忽略同层" } else { " \n忽略同层" };
                                            if ribbon_button(ui, same_layer, "忽略同一图层的构件") {
                                                self.clash_ignore_same_layer = !self.clash_ignore_same_layer;
                                            }
                                            let same_group = if self.clash_ignore_same_group { "✓\n忽略同组" } else { " \n忽略同组" };
                                            if ribbon_button(ui, same_group, "忽略同一分组的构件") {
                                                self.clash_ignore_same_group = !self.clash_ignore_same_group;
                                            }
                                            let same_model = if self.clash_ignore_same_model { "✓\n忽略同源" } else { " \n忽略同源" };
                                            if ribbon_button(ui, same_model, "忽略同一来源模型的构件") {
                                                self.clash_ignore_same_model = !self.clash_ignore_same_model;
                                            }
                                        });
                                    });
                                    ui.separator();
                                    ribbon_group_more(ui, "矩阵", |ui, section| match section {
                                        RibbonSection::Main => {
                                            ui.horizontal(|ui| {
                                                if ribbon_button(ui, "▦\n生成标准矩阵", "按当前专业生成标准检测矩阵") {
                                                    self.generate_clash_matrix();
                                                }
                                                if ribbon_button(ui, "▶\n执行矩阵", "执行已生成/导入的碰撞矩阵") {
                                                    self.execute_clash_matrix();
                                                }
                                                if ribbon_button(ui, "⚙\n专业管理", "启用/停用专业检测单元：在右侧任务面板编辑") {
                                                    self.status = "专业检测单元的启停请在右侧“碰撞矩阵与分组”面板编辑".into();
                                                    self.log(self.status.clone());
                                                }
                                                if ribbon_button(ui, "🗑\n清空", "清空碰撞矩阵与分组") {
                                                    self.clear_clash_matrix();
                                                }
                                            });
                                        }
                                        RibbonSection::More => {
                                            if ribbon_button(ui, "📥\n导入矩阵", "导入 Navisworks 碰撞矩阵 XML") {
                                                self.import_clash_matrix_xml();
                                                ui.close();
                                            }
                                        }
                                    });
                                    ui.separator();
                                    ribbon_group_more(ui, "分组", |ui, section| match section {
                                        RibbonSection::Main => {
                                            ui.horizontal(|ui| {
                                                if ribbon_button(ui, "📍\n邻近分组", "按半径对碰撞结果邻近分组") {
                                                    self.group_clash_matrix_results_as(ClashGrouping::Proximity);
                                                }
                                                if ribbon_button(ui, "🧩\n主构件", "按主构件对碰撞结果分组") {
                                                    self.group_clash_matrix_results_as(ClashGrouping::PrimaryElement);
                                                }
                                                if ribbon_button(ui, "🗺\n按图层", "按构件图层分组碰撞结果") {
                                                    self.group_clash_results_by_layer();
                                                }
                                                if ribbon_button(ui, "🧭\n网格标注", "用轴网为碰撞结果赋网格位置标签") {
                                                    self.assign_grid_locations();
                                                }
                                            });
                                        }
                                        RibbonSection::More => {
                                            if ribbon_button(ui, "✖\n取消分组", "清空碰撞分组") {
                                                self.clash_groups.clear();
                                                self.status = "已清空碰撞分组".into();
                                                self.log(self.status.clone());
                                                ui.close();
                                            }
                                        }
                                    });
                                }
                                2 => {
                                    // 协同 — baseline / version diff / TimeLiner / viewpoints.
                                    // Compare options and the four diff lists live in the task panel.
                                    ribbon_group(ui, "版本", |ui| {
                                        ui.horizontal(|ui| {
                                            if ribbon_button(ui, "📌\n设为基线", "将当前模型状态设为比较基线") {
                                                self.set_revision_baseline();
                                            }
                                            if ribbon_button(ui, "🔀\n版本比较", "与基线比较构件增删改，结果在右侧任务面板") {
                                                self.compare_revision();
                                            }
                                            if ribbon_button(ui, "📊\n差异摘要", "汇总当前差异统计并写入日志") {
                                                self.summarize_revision_diff();
                                            }
                                        });
                                    });
                                    ui.separator();
                                    ribbon_group_more(ui, "差异", |ui, section| match section {
                                        RibbonSection::Main => {
                                            ui.horizontal(|ui| {
                                                for (index, label) in [(1, "新增"), (2, "删除"), (3, "修改"), (4, "未变")] {
                                                    let icon = if self.revision_diff_view == index { "✓" } else { " " };
                                                    if ribbon_button(ui, &format!("{icon}\n{label}"), &format!("差异列表只看{label}")) {
                                                        self.revision_diff_view = if self.revision_diff_view == index { 0 } else { index };
                                                    }
                                                }
                                            });
                                        }
                                        RibbonSection::More => {
                                            if ribbon_button(ui, "🧾\n导出 JSON", "导出属性/变换级差异报告 JSON") {
                                                self.export_revision_diff("JSON");
                                                ui.close();
                                            }
                                            if ribbon_button(ui, "📮\n导出 BCF", "将差异项导出为 BCF 2.1 问题包") {
                                                self.export_revision_diff("BCF");
                                                ui.close();
                                            }
                                        }
                                    });
                                    ui.separator();
                                    ribbon_group(ui, "计划", |ui| {
                                        ui.horizontal(|ui| {
                                            if ribbon_button(ui, "📥\n导入计划", "导入 TimeLiner 计划（按文件扩展名识别格式）") {
                                                self.import_timeliner();
                                            }
                                            if ribbon_button(ui, "🔗\n自动关联", "按名称/层级将任务自动绑定到构件") {
                                                self.auto_link_timeliner();
                                            }
                                            let export = egui::containers::menu::MenuButton::from_button(
                                                egui::Button::new(egui::RichText::new("📤\n导出计划").size(11.0))
                                                    .min_size(egui::vec2(RIBBON_BUTTON_SIZE[0], RIBBON_BUTTON_SIZE[1])),
                                            );
                                            export.ui(ui, |ui| {
                                                for (format, label) in [
                                                    ("Navisworks XML", "Navisworks TimeLiner XML"),
                                                    ("MS Project XML", "MS Project XML"),
                                                    ("Primavera XER", "Primavera P6 XER"),
                                                    ("CSV", "CSV"),
                                                ] {
                                                    if ui.selectable_label(false, label).clicked() {
                                                        self.export_timeliner(format);
                                                        ui.close();
                                                    }
                                                }
                                            });
                                            if ribbon_button(ui, "❌\n清空关联", "清空全部任务的构件绑定") {
                                                self.clear_timeliner_links();
                                            }
                                        });
                                    });
                                    ui.separator();
                                    ribbon_group(ui, "视点", |ui| {
                                        ui.horizontal(|ui| {
                                            if ribbon_button(ui, "📷\n保存视点", "将当前视角保存为视点") {
                                                self.save_current_viewpoint();
                                            }
                                            if ribbon_button(ui, "🧾\n视点 XML", "导出已保存视点为 Navisworks XML") {
                                                self.export_viewpoints_xml();
                                            }
                                            if ribbon_button(ui, "📮\n视点 BCF", "导出已保存视点为 BCF 2.1") {
                                                self.export_viewpoints_bcf();
                                            }
                                        });
                                    });
                                }
                                3 => {
                                    // 视图 — walk, projection, display style, sets.
                                    ribbon_group(ui, "漫游", |ui| {
                                        let label = if self.walk_mode { "🚶\n结束漫游" } else { "🚶\n开始漫游" };
                                        if ribbon_button(ui, label, "进入/退出第一人称漫游；速度在右侧面板") {
                                            self.set_walk_mode(!self.walk_mode);
                                        }
                                    });
                                    ui.separator();
                                    ribbon_group(ui, "剖切", |ui| {
                                        if ribbon_button(ui, "🔪\n剖切分析", "按当前模型 Z 中心平面提取截面轮廓") {
                                            self.analyze_section();
                                        }
                                    });
                                    ui.separator();
                                    ribbon_group(ui, "投影", |ui| {
                                        ui.horizontal(|ui| {
                                            let ortho_icon = if self.camera.orthographic { "✓🧊" } else { "🧊" };
                                            if ribbon_button(ui, &format!("{ortho_icon}\n正交"), "正交投影（平行光线，无近大远小）") {
                                                self.camera.orthographic = true;
                                                self.render_dirty = true;
                                            }
                                            let persp_icon = if self.camera.orthographic { "📷" } else { "✓📷" };
                                            if ribbon_button(ui, &format!("{persp_icon}\n透视"), "透视投影（近大远小）") {
                                                self.camera.orthographic = false;
                                                self.render_dirty = true;
                                            }
                                            if ribbon_button(ui, "📐\n等轴测", "切换到等轴测视图") {
                                                self.set_standard_view("Iso");
                                            }
                                        });
                                    });
                                    ui.separator();
                                    ribbon_group(ui, "显示样式", |ui| {
                                        ui.horizontal(|ui| {
                                            for (label, base_icon, mode) in [
                                                ("平滑着色", "🎨", DisplayMode::Shaded),
                                                ("带边着色", "🔲", DisplayMode::ShadedWithEdges),
                                                ("线框", "▦", DisplayMode::Wireframe),
                                            ] {
                                                let icon = if self.display_mode == mode { format!("✓{base_icon}") } else { base_icon.to_string() };
                                                if ribbon_button(ui, &format!("{icon}\n{label}"), "切换显示样式") {
                                                    self.display_mode = mode;
                                                    self.render_dirty = true;
                                                }
                                            }
                                        });
                                    });
                                    ui.separator();
                                    ribbon_group(ui, "集", |ui| {
                                        ui.horizontal(|ui| {
                                            if ribbon_button(ui, "🗂\n选择集", "将当前选择/全部构件创建为选择集") {
                                                self.create_selection_set();
                                            }
                                            if ribbon_button(ui, "🔍\n新建搜索", "创建按属性条件的搜索集（XML 中编辑条件）") {
                                                self.create_search_set();
                                            }
                                            if ribbon_button(ui, "📥\n导入集", "导入 Navisworks 选择集 XML") {
                                                self.load_sets_xml();
                                            }
                                        });
                                    });
                                }
                                4 => {
                                    // 工具 — action-only ribbon; tool parameters live in the task panel.
                                    ribbon_group_more(ui, "测量", |ui, section| match section {
                                        RibbonSection::Main => {
                                            ui.horizontal(|ui| {
                                                let pick_label = if self.measure_pick_mode { "⏹\n停止取点" } else { "🖱\n取点" };
                                                if ribbon_button(ui, pick_label, "开启/关闭视口取点（点击模型表面采集测量点）") {
                                                    self.toggle_measure_pick();
                                                }
                                                if ribbon_button(ui, "📏\n距离", "前 2 点间的距离/方位/俯仰") {
                                                    self.measure_distance_points();
                                                }
                                                if ribbon_button(ui, "📐\n角度", "前 3 点的夹角（起点-顶点-终点）") {
                                                    self.measure_angle_points();
                                                }
                                                if ribbon_button(ui, "🧵\n路径", "所有取点的折线累计长度") {
                                                    self.measure_path_points();
                                                }
                                            });
                                        }
                                        RibbonSection::More => {
                                            if ribbon_button(ui, "🎯\n点到网格", "取点/选中构件到网格的最短距离") {
                                                self.measure_point_to_mesh();
                                                ui.close();
                                            }
                                            if ribbon_button(ui, "🧮\n网格到网格", "选中构件与其他网格的最短净距") {
                                                self.measure_mesh_to_mesh();
                                                ui.close();
                                            }
                                            if ribbon_button(ui, "📦\n构件测量", "测量所选构件表面积、体积和质心") {
                                                self.measure_selected_model();
                                                ui.close();
                                            }
                                        }
                                    });
                                    ui.separator();
                                    ribbon_group_more(ui, "空间", |ui, section| match section {
                                        RibbonSection::Main => {
                                            ui.horizontal(|ui| {
                                                if ribbon_button(ui, "🗂\n建立索引", "为全部构件建立空间索引") {
                                                    self.analyze_spatial_index();
                                                }
                                                if ribbon_button(ui, "📊\n索引统计", "报告索引网格与三角面统计") {
                                                    self.spatial_index_stats();
                                                }
                                                if ribbon_button(ui, "📦\n盒查询", "查询包围盒相交的构件（优先所选构件）") {
                                                    self.spatial_box_query();
                                                }
                                                if ribbon_button(ui, "🎯\n射线拾取", "从当前相机方向拾取最近构件") {
                                                    self.raycast_from_camera();
                                                }
                                            });
                                        }
                                        RibbonSection::More => {
                                            if ribbon_button(ui, "📚\n射线全部", "列出当前视线穿过的全部构件") {
                                                self.raycast_all_from_camera();
                                                ui.close();
                                            }
                                        }
                                    });
                                    ui.separator();
                                    ribbon_group(ui, "轴网", |ui| {
                                        ui.horizontal(|ui| {
                                            if ribbon_button(ui, "🧭\n提取轴网", "从名称含 Grid 的构件提取轴网线") {
                                                self.extract_grid_system();
                                            }
                                            if ribbon_button(ui, "📥\n导入 XML", "导入轴网 XML") {
                                                self.load_grid_xml();
                                            }
                                            if ribbon_button(ui, "📤\n导出 XML", "导出轴网 XML") {
                                                self.save_grid_xml();
                                            }
                                            if ribbon_button(ui, "🏷\n标注位置", "用轴网为碰撞结果赋网格位置标签") {
                                                self.assign_grid_locations();
                                            }
                                        });
                                    });
                                    ui.separator();
                                    ribbon_group(ui, "规则", |ui| {
                                        ui.horizontal(|ui| {
                                            if ribbon_button(ui, "🎨\n应用规则", "按属性条件着色构件（规则表在右侧面板）") {
                                                self.apply_appearance_profiler();
                                            }
                                            if ribbon_button(ui, "🧹\n清除着色", "清除外观规则产生着色") {
                                                self.model_color_overrides.clear();
                                                self.geometry_dirty = true;
                                                self.render_dirty = true;
                                                self.status = "已清除外观规则着色".into();
                                                self.log(self.status.clone());
                                            }
                                            if ribbon_button(ui, "📥\n导入规则", "导入外观 Profiler 规则 XML") {
                                                self.load_appearance_xml();
                                            }
                                            if ribbon_button(ui, "📤\n导出规则", "导出外观 Profiler 规则 XML") {
                                                self.save_appearance_xml();
                                            }
                                        });
                                    });
                                }
                                5 => {
                                    // 导出 — grouped by purpose, not by file format.
                                    ribbon_group(ui, "模型导出", |ui| {
                                        ui.horizontal(|ui| {
                                            if ribbon_button(ui, "🧊\nOBJ", "导出 Wavefront OBJ") {
                                                self.export_coordination("OBJ");
                                            }
                                            if ribbon_button(ui, "🧊\nGLB", "导出 glTF Binary") {
                                                self.export_coordination("GLB");
                                            }
                                            if ribbon_button(ui, "🧊\nIFC4", "导出 IFC4 模型") {
                                                self.export_coordination("IFC");
                                            }
                                            if ribbon_button(ui, "🧊\nSTEP", "导出 STEP（IR B-Rep 实体）") {
                                                self.save_step_as();
                                            }
                                        });
                                    });
                                    ui.separator();
                                    ribbon_group_more(ui, "报告", |ui, section| match section {
                                        RibbonSection::Main => {
                                            ui.horizontal(|ui| {
                                                if ribbon_button(ui, "🧾\n碰撞 XML", "导出碰撞矩阵 XML 报告") {
                                                    self.export_clash_matrix_report("Collision XML");
                                                }
                                                if ribbon_button(ui, "🧾\nNW XML", "导出 Navisworks Clash Report XML") {
                                                    self.export_clash_matrix_report("Navisworks XML");
                                                }
                                                if ribbon_button(ui, "📮\n碰撞 BCF", "将碰撞矩阵导出为 BCF 2.1 问题包") {
                                                    self.export_clash_matrix_report("BCF 2.1");
                                                }
                                                if ribbon_button(ui, "📝\nHTML 报告", "导出碰撞矩阵 HTML 报告") {
                                                    self.export_clash_matrix_report("HTML");
                                                }
                                            });
                                        }
                                        RibbonSection::More => {
                                            if ribbon_button(ui, "🧾\n矩阵 JSON", "导出碰撞矩阵 JSON") {
                                                self.export_clash_matrix_report("JSON");
                                                ui.close();
                                            }
                                            if ribbon_button(ui, "🧾\n差异 JSON", "导出版本差异报告 JSON") {
                                                self.export_revision_diff("JSON");
                                                ui.close();
                                            }
                                        }
                                    });
                                    ui.separator();
                                    ribbon_group(ui, "视点", |ui| {
                                        ui.horizontal(|ui| {
                                            if ribbon_button(ui, "🧾\n视点 XML", "导出已保存视点为 Navisworks XML") {
                                                self.export_viewpoints_xml();
                                            }
                                            if ribbon_button(ui, "📮\n视点 BCF", "导出已保存视点为 BCF 2.1") {
                                                self.export_viewpoints_bcf();
                                            }
                                        });
                                    });
                                    ui.separator();
                                    ribbon_group(ui, "Web", |ui| {
                                        if ribbon_button(ui, "🌐\nHTML 查看器", "导出独立 HTML 模型查看器") {
                                            self.export_coordination("HTML");
                                        }
                                    });
                                    ui.separator();
                                    ribbon_group(ui, "设置", |ui| {
                                        ui.horizontal(|ui| {
                                            if ribbon_button(ui, "🎨\n外观规则", "导出外观规则 XML") {
                                                self.save_appearance_xml();
                                            }
                                            if ribbon_button(ui, "🗂\n选择集", "导出选择集/搜索集 XML") {
                                                self.save_sets_xml();
                                            }
                                        });
                                    });
                                }
                                6 => {
                                    ribbon_group(ui, "关于", |ui| {
                                        ui.horizontal(|ui| {
                                            if ribbon_button(ui, "❓\n帮助", "帮助文档") {
                                                self.show_help_dialog = true;
                                            }
                                            if ribbon_button(ui, "💡\n关于", "关于 RAi") {
                                                self.show_about_dialog = true;
                                            }
                                            if ribbon_button(ui, "📋\n运行日志", "显示/隐藏运行日志") {
                                                self.show_console = !self.show_console;
                                            }
                                        });
                                    });
                                }
                                _ => {}
                            }
                        });
                    });
                });
        });

        egui::Panel::bottom("status").exact_size(24.0).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("RAi · Navifuse AI Assistant");
                ui.separator();
                ui.label(&self.status);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(format!("{} / {} 个实体可见", self.visible_model_count, self.models.len()));
                    ui.separator();
                    ui.label("单位：mm");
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
                        ui.label(egui::RichText::new(format!("Navifuse V{}", env!("CARGO_PKG_VERSION"))).strong());
                    });
                });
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
                    egui::ScrollArea::vertical()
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
                            self.geometry_dirty = true;
                            self.render_dirty = true;
                        }
                        ModelTreeAction::Focus(index) if self.models.get(index).is_some_and(|model| model.visible) => {
                            self.selected_model = Some(index);
                            self.selected_face = None;
                            self.selected_edge = None;
                            self.fit_selected();
                        }
                        ModelTreeAction::Select(_) | ModelTreeAction::Focus(_) => {}
                    }
                }
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    ui.separator();
                    ui.label(format!("可见实体：{} / {}", self.visible_model_count, self.models.len()));
                });
            });

        egui::Panel::right("properties")
            .default_size(330.0)
            .min_size(270.0)
            .resizable(true)
            .show(ui, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    // Contextual task panel: parameters follow the active ribbon tab so the
                    // ribbon stays action-only and no control is pushed off-screen.
                    match self.ribbon_tab {
                        1 => {
                            // 碰撞 task panel: parameters, test tree, result review.
                            egui::CollapsingHeader::new("碰撞参数与规则").default_open(true).show(ui, |ui| {
                                ui.add_sized([ui.available_width() - 4.0, 18.0],
                                    egui::Slider::new(&mut self.clash_tolerance_mm, 0.0..=10.0).text("最小穿透").suffix(" mm"));
                                ui.add_sized([ui.available_width() - 4.0, 18.0],
                                    egui::Slider::new(&mut self.clash_group_radius_mm, 1.0..=2000.0).text("分组半径").suffix(" mm"));
                                ui.checkbox(&mut self.clash_selected_only, "仅检测 A/B 所选构件");
                                ui.checkbox(&mut self.clash_ignore_same_layer, "忽略同层");
                                ui.checkbox(&mut self.clash_ignore_same_group, "忽略同组");
                                ui.checkbox(&mut self.clash_ignore_same_model, "忽略同源模型");
                                let side_a = self.clash_selection_a.iter()
                                    .map(|i| self.models.get(*i).map_or("?", |m| m.name.as_str())).collect::<Vec<_>>().join("、");
                                let side_b = self.clash_selection_b.iter()
                                    .map(|i| self.models.get(*i).map_or("?", |m| m.name.as_str())).collect::<Vec<_>>().join("、");
                                ui.label(egui::RichText::new(format!("A：{}", if side_a.is_empty() { "未设置" } else { side_a.as_str() })).size(10.5));
                                ui.label(egui::RichText::new(format!("B：{}", if side_b.is_empty() { "未设置" } else { side_b.as_str() })).size(10.5));
                            });
                            ui.separator();
                            egui::CollapsingHeader::new("碰撞测试树").default_open(true).show(ui, |ui| {
                                if let Some(job) = &self.clash_job {
                                    ui.label(format!("● 测试 1：{:?}（容差 {:.3} mm）—— 运行中", self.clash_test_type, job.tolerance_mm));
                                } else if !self.clash_pairs.is_empty() {
                                    ui.label(format!("● 测试 1：{:?}（容差 {:.3} mm）—— 完成，{} 对结果",
                                        self.clash_test_type, self.clash_tolerance_mm, self.clash_pairs.len()));
                                } else {
                                    ui.label("● 测试 1：未运行");
                                }
                                if let Some(matrix) = &self.clash_matrix {
                                    ui.label(format!("● 碰撞矩阵：{} 个检测单元，{} 条结果",
                                        matrix.cells.len(), matrix.total_clashes()));
                                }
                            });
                            ui.separator();
                            egui::CollapsingHeader::new("结果审核").default_open(true).show(ui, |ui| {
                                if let Some(index) = self.selected_clash_pair {
                                    let mut status_value = self.clash_pair_status.get(&index).cloned()
                                        .unwrap_or_else(|| "New".into());
                                    ui.horizontal(|ui| {
                                        ui.label("状态");
                                        egui::ComboBox::from_id_salt("clash_pair_status")
                                            .selected_text(status_value.clone())
                                            .width(110.0)
                                            .show_ui(ui, |ui| {
                                                for option in ["New", "Active", "Reviewed", "Approved", "Resolved"] {
                                                    if ui.selectable_label(status_value == option, option).clicked() {
                                                        status_value = option.to_string();
                                                    }
                                                }
                                            });
                                    });
                                    self.clash_pair_status.insert(index, status_value);
                                    let owner = self.clash_pair_owner.entry(index).or_default();
                                    ui.add_sized([ui.available_width(), 18.0],
                                        egui::TextEdit::singleline(owner).hint_text("责任人"));
                                    let reviewer = self.clash_pair_reviewer.entry(index).or_default();
                                    ui.add_sized([ui.available_width(), 18.0],
                                        egui::TextEdit::singleline(reviewer).hint_text("审核人"));
                                    let comment = self.clash_pair_comment.entry(index).or_default();
                                    ui.add_sized([ui.available_width(), 42.0],
                                        egui::TextEdit::multiline(comment).hint_text("评论"));
                                    let grid_label = self.clash_pair_grid.get(index).cloned().unwrap_or_default();
                                    ui.label(egui::RichText::new(format!("Grid location：{}",
                                        if grid_label.is_empty() { "未标注（碰撞 → 网格标注）" } else { grid_label.as_str() })).size(10.5));
                                    if let Some(name) = self.clash_pair_viewpoint.get(&index) {
                                        ui.label(egui::RichText::new(format!("关联视点：{name}")).size(10.5));
                                    }
                                    ui.horizontal(|ui| {
                                        if ui.small_button("📷 记录当前视点到该结果").on_hover_text("保存当前视角并与所选碰撞关联").clicked() {
                                            let name = format!("碰撞{}视点 {}", index + 1, self.saved_views.len() + 1);
                                            self.saved_views.push((name.clone(), self.camera));
                                            self.clash_pair_viewpoint.insert(index, name);
                                        }
                                    });
                                } else {
                                    ui.label(egui::RichText::new("在结果列表中选择一条碰撞后，可填写状态、责任人、审核人与评论").weak());
                                }
                            });
                            ui.separator();
                        }
                        2 => {
                            // 协同 task panel: compare options, diff lists, TimeLiner table.
                            egui::CollapsingHeader::new("版本比较参数").default_open(true).show(ui, |ui| {
                                let baseline = if self.revision_baseline.is_some() { "已设置" } else { "未设置" };
                                ui.label(format!("比较基线：{baseline}"));
                                ui.add_sized([ui.available_width() - 4.0, 18.0],
                                    egui::Slider::new(&mut self.diff_tolerance_mm, 0.0..=10.0).text("几何容差").suffix(" mm"));
                                ui.checkbox(&mut self.diff_compare_properties, "比较属性");
                                ui.checkbox(&mut self.diff_compare_transforms, "比较变换");
                                ui.add_sized([ui.available_width(), 18.0],
                                    egui::TextEdit::singleline(&mut self.diff_name_filter).hint_text("名称过滤（留空 = 全部）"));
                            });
                            ui.separator();
                            egui::CollapsingHeader::new("差异结果").default_open(true).show(ui, |ui| {
                                if let Some(report) = &self.revision_diff_report {
                                    ui.label(format!("{} → {}：新增 {}，删除 {}，修改 {}，未变 {}",
                                        report.baseline_name, report.revision_name,
                                        report.added(), report.removed(), report.modified(), report.unchanged()));
                                    let view = self.revision_diff_view;
                                    let kind_label = |kind: &DiffKind| match kind {
                                        DiffKind::Added => "新增",
                                        DiffKind::Removed => "删除",
                                        DiffKind::Modified => "修改",
                                        DiffKind::Unchanged => "未变",
                                    };
                                    let matches_view = |kind: &DiffKind| match view {
                                        1 => kind == &DiffKind::Added,
                                        2 => kind == &DiffKind::Removed,
                                        3 => kind == &DiffKind::Modified,
                                        4 => kind == &DiffKind::Unchanged,
                                        _ => true,
                                    };
                                    egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                                        for item in report.items.iter().filter(|item| matches_view(&item.kind)).take(200) {
                                            let mut flags: Vec<String> = Vec::new();
                                            if item.geometry_changed { flags.push("几何".into()); }
                                            if item.transform_changed { flags.push("变换".into()); }
                                            if !item.property_changes.is_empty() { flags.push(format!("属性×{}", item.property_changes.len())); }
                                            ui.label(egui::RichText::new(format!(
                                                "[{}] {}{}",
                                                kind_label(&item.kind), item.name,
                                                if flags.is_empty() { String::new() } else { format!("（{}）", flags.join("，")) }
                                            )).size(10.5));
                                        }
                                    });
                                    if self.revision_diff_view != 0 {
                                        if ui.small_button("显示全部").clicked() { self.revision_diff_view = 0; }
                                    }
                                } else {
                                    ui.label(egui::RichText::new("尚未比较；请先设为基线，加载新版本后点击“版本比较”").weak());
                                }
                            });
                            ui.separator();
                            egui::CollapsingHeader::new("TimeLiner 任务").default_open(true).show(ui, |ui| {
                                let tasks = self.timeliner_schedule.flatten();
                                ui.label(format!("任务 {} 个；构件绑定 {}", tasks.len(),
                                    tasks.iter().map(|task| task.attached_element_keys.len()).sum::<usize>()));
                                egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
                                    for task in tasks.iter().take(300) {
                                        ui.horizontal(|ui| {
                                            ui.label(egui::RichText::new(task.id.as_str()).weak().size(10.0));
                                            ui.label(task.name.as_str());
                                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                                ui.label(egui::RichText::new(format!("绑定 {}", task.attached_element_keys.len())).weak().size(10.0));
                                            });
                                        });
                                    }
                                });
                                for warning in self.timeliner_schedule.warnings.iter().take(5) {
                                    ui.label(egui::RichText::new(format!("⚠ {warning}")).weak().size(10.0));
                                }
                            });
                            ui.separator();
                        }
                        3 => {
                            egui::CollapsingHeader::new("漫游参数").default_open(true).show(ui, |ui| {
                                ui.add_sized([ui.available_width() - 4.0, 18.0],
                                    egui::Slider::new(&mut self.walk_speed, 100.0..=6000.0).text("移动速度").suffix(" mm/s"));
                                ui.label(egui::RichText::new("W/S 前后 · A/D 左右 · Q/E 升降 · Shift 加速 · Esc 退出").weak().size(10.0));
                            });
                            ui.separator();
                        }
                        4 => {
                            // 工具 task panel: appearance rule table, rule editor, measure points.
                            egui::CollapsingHeader::new("外观规则表").default_open(true).show(ui, |ui| {
                                if self.appearance_profiler.rules.is_empty() {
                                    ui.label(egui::RichText::new("暂无规则；可在下方新建或导入规则 XML").weak());
                                }
                                let mut remove_rule = None;
                                for (index, rule) in self.appearance_profiler.rules.iter_mut().enumerate() {
                                    ui.horizontal(|ui| {
                                        let swatch = Color32::from_rgb(
                                            (rule.color.r * 255.0).clamp(0.0, 255.0) as u8,
                                            (rule.color.g * 255.0).clamp(0.0, 255.0) as u8,
                                            (rule.color.b * 255.0).clamp(0.0, 255.0) as u8);
                                        if ui.button(if rule.enabled { "◼" } else { "◻" }).on_hover_text("启用/停用规则").clicked() {
                                            rule.enabled = !rule.enabled;
                                        }
                                        ui.label(egui::RichText::new(rule.name.as_str()).color(swatch).size(10.5));
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            if ui.small_button("×").clicked() { remove_rule = Some(index); }
                                        });
                                    });
                                    ui.add_sized([ui.available_width() - 4.0, 16.0],
                                        egui::Slider::new(&mut rule.transparency, 0.0..=1.0).text("透明度"));
                                    ui.label(egui::RichText::new(format!("  条件：{} · {} · 值 {}", 
                                        rule.condition.category, rule.condition.property, rule.condition.value)).weak().size(10.0));
                                }
                                if let Some(index) = remove_rule {
                                    self.appearance_profiler.rules.remove(index);
                                }
                            });
                            ui.separator();
                            egui::CollapsingHeader::new("新建外观规则").default_open(false).show(ui, |ui| {
                                ui.add_sized([ui.available_width(), 18.0],
                                    egui::TextEdit::singleline(&mut self.appearance_edit.name).hint_text("规则名称（可留空）"));
                                ui.horizontal(|ui| {
                                    ui.label("分类");
                                    ui.add_sized([ui.available_width() - 34.0, 18.0],
                                        egui::TextEdit::singleline(&mut self.appearance_edit.category));
                                });
                                ui.horizontal(|ui| {
                                    ui.label("属性");
                                    ui.add_sized([ui.available_width() - 34.0, 18.0],
                                        egui::TextEdit::singleline(&mut self.appearance_edit.property));
                                });
                                ui.horizontal(|ui| {
                                    ui.label("条件");
                                    const OP_LABELS: [&str; 10] = ["等于", "不等于", "包含", "开头为", "结尾为", "通配符", "大于", "小于", "大于等于", "小于等于"];
                                    let op = (self.appearance_edit.operator as usize).min(OP_LABELS.len() - 1);
                                    egui::ComboBox::from_id_salt("appearance_edit_op")
                                        .selected_text(OP_LABELS[op])
                                        .width(90.0)
                                        .show_ui(ui, |ui| {
                                            for (value, label) in OP_LABELS.iter().enumerate() {
                                                ui.selectable_value(&mut self.appearance_edit.operator, value, *label);
                                            }
                                        });
                                    ui.add_sized([ui.available_width() - 4.0, 18.0],
                                        egui::TextEdit::singleline(&mut self.appearance_edit.value).hint_text("值"));
                                });
                                ui.horizontal(|ui| {
                                    ui.label("颜色");
                                    for color in [[0.85, 0.25, 0.25], [0.25, 0.55, 0.85], [0.3, 0.75, 0.4], [0.95, 0.7, 0.2], [0.75, 0.75, 0.75]] {
                                        let swatch = Color32::from_rgb((color[0] * 255.0) as u8, (color[1] * 255.0) as u8, (color[2] * 255.0) as u8);
                                        if ui.add(egui::Button::new("  ").fill(swatch).min_size(egui::vec2(20.0, 16.0))).clicked() {
                                            self.appearance_edit.color = color;
                                        }
                                    }
                                });
                                ui.add_sized([ui.available_width() - 4.0, 16.0],
                                    egui::Slider::new(&mut self.appearance_edit.transparency, 0.0..=1.0).text("透明度"));
                                if ui.button("➕ 添加规则").clicked() {
                                    self.add_appearance_rule_from_editor();
                                }
                            });
                            ui.separator();
                            egui::CollapsingHeader::new(format!("测量点（{}）", self.measure_points.len())).default_open(true).show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    if ui.button(if self.measure_pick_mode { "停止取点" } else { "开始取点" }).clicked() {
                                        self.toggle_measure_pick();
                                    }
                                    if ui.button("清空取点").clicked() {
                                        self.measure_points.clear();
                                    }
                                });
                                for (index, point) in self.measure_points.iter().take(20).enumerate() {
                                    ui.label(egui::RichText::new(format!("P{}：{:.2}, {:.2}, {:.2}", index + 1, point.x, point.y, point.z)).size(10.5));
                                }
                                if self.measure_points.len() > 20 {
                                    ui.label(egui::RichText::new(format!("另有 {} 个点未显示", self.measure_points.len() - 20)).weak().size(10.0));
                                }
                            });
                            ui.separator();
                        }
                        _ => {}
                    }
                    egui::CollapsingHeader::new("构件属性").default_open(true).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(if self.selected_model.is_some() { "已选择构件" } else { "未选择构件" });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("×").on_hover_text("清除选择").clicked() {
                                    self.selected_model = None;
                                    self.selected_face = None;
                                    self.selected_edge = None;
                                    self.geometry_dirty = true;
                                    self.render_dirty = true;
                                }
                            });
                        });
                        ui.separator();
                        self.draw_properties(ui);
                        egui::CollapsingHeader::new("IR 精确几何 / OCCT").default_open(true).show(ui, |ui| {
                            let exact = self.selected_model.and_then(|model_index| {
                                self.ir_exact_geometries.iter().find(|item| {
                                    item.viewport_model_index == Some(model_index)
                                })
                            });
                            if let Some(exact) = exact {
                                ui.label(format!("表示类型：{:?}", exact.kind));
                                ui.label(format!("Geometry ID：{}", exact.geometry_id.0));
                                ui.label(format!(
                                    "拓扑：{} 顶点 / {} 边 / {} 面 / {} 壳 / {} 实体",
                                    exact.topology.vertices,
                                    exact.topology.edges,
                                    exact.topology.faces,
                                    exact.topology.shells,
                                    exact.topology.solids,
                                ));
                                ui.label(format!(
                                    "OCCT 精确实体：{} 个已恢复 Solid / {} 个前端绑定 Solid",
                                    exact.occt_solids.len(),
                                    self.ir_model_solids.get(exact.viewport_model_index.unwrap_or(usize::MAX))
                                        .map_or(0, Vec::len)
                                ));
                                if let Some(scale) = exact.unit_scale_to_mm {
                                    ui.label(format!("源单位换算：1 单位 = {:.9} mm", scale));
                                } else {
                                    ui.label("源单位：未知（禁止假定为 mm）");
                                }
                                let matrix = exact.world_transform.matrix;
                                ui.label(format!(
                                    "实例平移：({:.3}, {:.3}, {:.3})",
                                    matrix[12], matrix[13], matrix[14]
                                ));
                                if let Some(mapping) = exact.hybrid_mapping {
                                    ui.label(format!(
                                        "Hybrid 映射：三角面 {}/{}，顶点 {}/{}，边 {}/{}",
                                        mapping.mapped_triangles,
                                        mapping.mapped_triangles + mapping.unmapped_triangles,
                                        mapping.mapped_vertices,
                                        mapping.mapped_vertices + mapping.unmapped_vertices,
                                        mapping.mapped_edges,
                                        mapping.mapped_edges + mapping.unmapped_edges,
                                    ));
                                }
                                if let Some(model_index) = exact.viewport_model_index {
                                    ui.label(format!("视口模型索引：{}", model_index));
                                    if self.selected_model == Some(model_index) {
                                        if let Some(selected_face_id) = self.selected_face {
                                            let mut mapped_topology_faces = Vec::new();
                                            if let Some(document) = self.ir_document.as_deref() {
                                                if let Some(geometry) = document.geometries.get(&exact.geometry_id) {
                                                    if let cad_ir::GeometryData::Hybrid {
                                                        triangle_face_map, ..
                                                    } = &geometry.data
                                                    {
                                                        if let Some(viewport_mesh) = self.meshes.get(model_index) {
                                                            for (triangle_index, viewport_face_id) in viewport_mesh.face_ids.iter().enumerate() {
                                                                if *viewport_face_id == selected_face_id {
                                                                    if let Some(Some(topology_id)) = triangle_face_map.get(triangle_index) {
                                                                        mapped_topology_faces.push(*topology_id);
                                                                    }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                            mapped_topology_faces.sort_unstable();
                                            mapped_topology_faces.dedup();
                                            if mapped_topology_faces.is_empty() {
                                                ui.label(format!(
                                                    "当前网格面 {}：没有可靠的 IR B-Rep 面映射",
                                                    selected_face_id
                                                ));
                                            } else {
                                                ui.label(format!(
                                                    "当前网格面 {} → IR B-Rep 面：{}",
                                                    selected_face_id,
                                                    mapped_topology_faces.iter()
                                                        .map(|id| id.0.to_string())
                                                        .collect::<Vec<_>>()
                                                        .join(", ")
                                                ));
                                                if let Some(document) = self.ir_document.as_deref() {
                                                    if let Some(geometry) = document.geometries.get(&exact.geometry_id) {
                                                        let brep = match &geometry.data {
                                                            cad_ir::GeometryData::BRep(brep)
                                                            | cad_ir::GeometryData::Hybrid { brep, .. } => Some(brep),
                                                            _ => None,
                                                        };
                                                        if let Some(brep) = brep {
                                                            for topology_id in &mapped_topology_faces {
                                                                if let Some(face) = brep.faces.iter().find(|face| face.id == *topology_id) {
                                                                    let surface_name = match &face.surface {
                                                                        cad_ir::topology::SurfaceGeometry::Plane { .. } => "平面",
                                                                        cad_ir::topology::SurfaceGeometry::Cylinder { .. } => "圆柱面",
                                                                        cad_ir::topology::SurfaceGeometry::Cone { .. } => "圆锥面",
                                                                        cad_ir::topology::SurfaceGeometry::Sphere { .. } => "球面",
                                                                        cad_ir::topology::SurfaceGeometry::Torus { .. } => "圆环面",
                                                                        cad_ir::topology::SurfaceGeometry::BSpline(_) => "NURBS 曲面",
                                                                        cad_ir::topology::SurfaceGeometry::Other { .. } => "其他曲面",
                                                                    };
                                                                    ui.label(format!(
                                                                        "面 {}：{}；边界环 {}；面内曲线 {}；方向 {:?}；容差 {:.6}",
                                                                        topology_id.0,
                                                                        surface_name,
                                                                        face.wires.len(),
                                                                        face.edge_curves.len(),
                                                                        face.orientation,
                                                                        face.tolerance,
                                                                    ));
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                if let Some(document) = self.ir_document.as_deref() {
                                    if let Some(geometry) = document.geometries.get(&exact.geometry_id) {
                                        match &geometry.data {
                                                cad_ir::GeometryData::BRep(brep)
                                                | cad_ir::GeometryData::Hybrid { brep, .. } => {
                                                    egui::CollapsingHeader::new(format!("IR B-Rep 面明细（{}）", brep.faces.len()))
                                                        .default_open(false)
                                                        .show(ui, |ui| {
                                                            egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                                                                for face in brep.faces.iter().take(80) {
                                                                    let surface_name = match &face.surface {
                                                                        cad_ir::topology::SurfaceGeometry::Plane { .. } => "平面",
                                                                        cad_ir::topology::SurfaceGeometry::Cylinder { .. } => "圆柱面",
                                                                        cad_ir::topology::SurfaceGeometry::Cone { .. } => "圆锥面",
                                                                        cad_ir::topology::SurfaceGeometry::Sphere { .. } => "球面",
                                                                        cad_ir::topology::SurfaceGeometry::Torus { .. } => "圆环面",
                                                                        cad_ir::topology::SurfaceGeometry::BSpline(_) => "NURBS 曲面",
                                                                        cad_ir::topology::SurfaceGeometry::Other { type_name } => type_name.as_str(),
                                                                    };
                                                                    ui.label(format!(
                                                                        "Face {} | {} | wires {} | p-curves {} | {:?} | tol {:.6}（源单位）",
                                                                        face.id.0, surface_name, face.wires.len(),
                                                                        face.edge_curves.len(), face.orientation, face.tolerance
                                                                    ));
                                                                }
                                                                if brep.faces.len() > 80 {
                                                                    ui.label(format!("其余 {} 个面未展开显示", brep.faces.len() - 80));
                                                                }
                                                            });
                                                        });
                                                    egui::CollapsingHeader::new(format!("IR B-Rep 边明细（{}）", brep.edges.len()))
                                                        .default_open(false)
                                                        .show(ui, |ui| {
                                                            egui::ScrollArea::vertical().max_height(150.0).show(ui, |ui| {
                                                                for edge in brep.edges.iter().take(80) {
                                                                    let curve_name = match &edge.curve {
                                                                        cad_ir::topology::CurveGeometry::Line { .. } => "直线",
                                                                        cad_ir::topology::CurveGeometry::Circle { .. } => "圆弧",
                                                                        cad_ir::topology::CurveGeometry::Ellipse { .. } => "椭圆",
                                                                        cad_ir::topology::CurveGeometry::BSpline(_) => "NURBS 曲线",
                                                                        cad_ir::topology::CurveGeometry::Other { type_name } => type_name.as_str(),
                                                                    };
                                                                    ui.label(format!(
                                                                        "Edge {} | {} | vertices {} | range [{:.4}, {:.4}] | closed {} | tol {:.6}",
                                                                        edge.id.0, curve_name, edge.vertices.len(),
                                                                        edge.range.start, edge.range.end, edge.is_closed, edge.tolerance
                                                                    ));
                                                                }
                                                                if brep.edges.len() > 80 {
                                                                    ui.label(format!("其余 {} 条边未展开显示", brep.edges.len() - 80));
                                                                }
                                                            });
                                                        });
                                                }
                                                cad_ir::GeometryData::Parametric(parametric) => {
                                                    egui::CollapsingHeader::new("IR 参数化几何")
                                                        .default_open(false)
                                                        .show(ui, |ui| {
                                                            ui.label(format!("类型：{:?}", parametric.kind));
                                                            ui.label(format!(
                                                                "原点：{:.4}, {:.4}, {:.4}",
                                                                parametric.origin[0], parametric.origin[1], parametric.origin[2]
                                                            ));
                                                            ui.label(format!(
                                                                "轴向：{:.4}, {:.4}, {:.4}",
                                                                parametric.axis[0], parametric.axis[1], parametric.axis[2]
                                                            ));
                                                            if let Some(depth) = parametric.depth {
                                                                ui.label(format!("深度：{:.6}（源单位）", depth));
                                                            }
                                                            if let Some(angle) = parametric.angle_radians {
                                                                ui.label(format!("角度：{:.6} rad", angle));
                                                            }
                                                            for (name, value) in &parametric.parameters {
                                                                ui.label(format!("{name}：{value:.6}（源单位/参数值）"));
                                                            }
                                                            ui.label(format!("轮廓路径点：{}；扫掠路径点：{}", 
                                                                parametric.profile.as_ref().map_or(0, |profile| profile.outer.len()),
                                                                parametric.path.len()
                                                            ));
                                                        });
                                                }
                                                _ => {}
                                        }
                                    }
                                }
                            } else if self.selected_model.is_some() && self.ir_document.is_some() {
                                ui.label(egui::RichText::new(
                                    "当前构件没有独立的 B-Rep / Hybrid / Parametric 精确几何记录"
                                ).weak());
                            } else {
                                ui.label(egui::RichText::new(
                                    "选择一个由统一 IR Consumer 导入的构件以查看精确几何信息"
                                ).weak());
                            }
                        });
                    });
                    ui.separator();
                    if self.ribbon_tab == 1 {
                    egui::CollapsingHeader::new(format!("碰撞结果（{} 对）", self.clash_pairs.len())).default_open(true).show(ui, |ui| {
                        if self.clash_pairs.is_empty() {
                            ui.label(egui::RichText::new("暂无结果；请在“碰撞”页执行碰撞检测").weak());
                        } else {
                            ui.horizontal(|ui| {
                                ui.label(format!("构件对：{}；接触点：{}", self.clash_pairs.len(),
                                    self.clash_pairs.iter().map(|pair| pair.contact_count).sum::<usize>()));
                                if ui.small_button("清除").clicked() {
                                    self.clash_pairs.clear();
                                    self.clash_contacts.clear();
                                    self.selected_clash_pair = None;
                                    self.mark_all_models_dirty();
                                    self.geometry_dirty = true;
                                    self.render_dirty = true;
                                }
                            });
                            if self.selected_clash_pair.is_some() {
                                if ui.button("导出选中碰撞为 BCF").on_hover_text("导出当前视点、构件名称和三角面接触索引").clicked() {
                                    self.export_selected_clash_bcf();
                                }
                            }
                            let mut focus_model = None;
                            let mut clash_selection_changed = false;
                            egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                                for (index, pair) in self.clash_pairs.iter().enumerate() {
                                    let a = self.models.get(pair.model_a).map_or("构件 A", |m| m.name.as_str());
                                    let b = self.models.get(pair.model_b).map_or("构件 B", |m| m.name.as_str());
                                    let label = format!("{}. {} ↔ {}\n{} 接触点 / {} 唯一面组",
                                        index + 1, a, b, pair.contact_count, pair.unique_triangle_pair_count);
                                    ui.horizontal(|ui| {
                                        if ui.selectable_label(self.selected_clash_pair == Some(index), label)
                                            .on_hover_text("选择该构件对的碰撞标记").clicked() {
                                            self.selected_clash_pair = Some(index);
                                            clash_selection_changed = true;
                                            focus_model = Some(pair.model_a);
                                        }
                                        if ui.small_button("A").on_hover_text("定位到构件 A").clicked() {
                                            self.selected_clash_pair = Some(index);
                                            clash_selection_changed = true;
                                            focus_model = Some(pair.model_a);
                                        }
                                        if ui.small_button("B").on_hover_text("定位到构件 B").clicked() {
                                            self.selected_clash_pair = Some(index);
                                            clash_selection_changed = true;
                                            focus_model = Some(pair.model_b);
                                        }
                                    });
                                }
                            });
                            if clash_selection_changed {
                                self.mark_all_models_dirty();
                                self.geometry_dirty = true;
                                self.render_dirty = true;
                            }
                            if let Some(pair_index) = self.selected_clash_pair {
                                if let Some(pair) = self.clash_pairs.get(pair_index).cloned() {
                                    let name_a = self.models.get(pair.model_a).map_or("构件 A", |model| model.name.as_str()).to_string();
                                    let name_b = self.models.get(pair.model_b).map_or("构件 B", |model| model.name.as_str()).to_string();
                                    let mut triangle_pairs = self.clash_contacts.iter()
                                        .filter(|contact|
                                            ((contact.model_a == pair.model_a && contact.model_b == pair.model_b)
                                                || (contact.model_a == pair.model_b && contact.model_b == pair.model_a))
                                                && contact.triangle_a != usize::MAX && contact.triangle_b != usize::MAX)
                                        .map(|contact| {
                                            if contact.model_a == pair.model_a {
                                                (contact.triangle_a, contact.triangle_b)
                                            } else {
                                                (contact.triangle_b, contact.triangle_a)
                                            }
                                        })
                                        .collect::<Vec<_>>();
                                    triangle_pairs.sort_unstable();
                                    triangle_pairs.dedup();
                                    ui.separator();
                                    ui.label(egui::RichText::new(format!("当前碰撞：{} ↔ {}", name_a, name_b)).strong());
                                    ui.label(format!("接触点 {}；唯一三角面组合 {}", pair.contact_count, pair.unique_triangle_pair_count));
                                    ui.label(format!("接触点中心（mm）：{:.3}, {:.3}, {:.3}",
                                        pair.centroid.x, pair.centroid.y, pair.centroid.z));
                                    ui.label(format!("A/B 三角面组合：{} 组", triangle_pairs.len()));
                                    if !triangle_pairs.is_empty() {
                                        let samples = triangle_pairs.iter().take(12)
                                            .map(|(a, b)| format!("{a}/{b}"))
                                            .collect::<Vec<_>>()
                                            .join("，");
                                        ui.label(egui::RichText::new(format!("索引样例（0 起始）：{samples}")).small());
                                        if triangle_pairs.len() > 12 {
                                            ui.label(egui::RichText::new(format!("另有 {} 组未显示", triangle_pairs.len() - 12)).weak().small());
                                        }
                                    }
                                    ui.label(egui::RichText::new("三角面索引仅对应当前导入网格，不是 IFC GUID 或永久构件 ID。").weak().small());
                                }
                            }
                            if let Some(index) = focus_model {
                                if self.models.get(index).is_some_and(|model| model.visible) {
                                    self.selected_model = Some(index);
                                    self.selected_face = None;
                                    self.selected_edge = None;
                                    self.fit_selected();
                                } else if self.models.get(index).is_some() {
                                    self.status = "碰撞结果中的第一构件当前已隐藏".into();
                                }
                            }
                        }
                    });
                    egui::CollapsingHeader::new("碰撞矩阵与分组").default_open(false).show(ui, |ui| {
                        if let Some(matrix) = &mut self.clash_matrix {
                            let enabled_count = matrix.cells.iter().filter(|cell| cell.enabled).count();
                            let enabled_results: usize = matrix.cells.iter().filter(|cell| cell.enabled).map(|cell| cell.results.len()).sum();
                            ui.label(format!("检测单元：{}（启用 {}）; 启用结果：{}", matrix.cells.len(), enabled_count, enabled_results));
                            for cell in &mut matrix.cells {
                                ui.horizontal(|ui| {
                                    ui.checkbox(&mut cell.enabled, format!("{} ↔ {}", cell.discipline_a, cell.discipline_b));
                                    ui.label(format!("{:?} | {} 条", cell.test_type, cell.results.len()));
                                });
                            }
                        } else {
                            ui.label(egui::RichText::new("尚未执行碰撞矩阵").weak());
                        }
                        ui.separator();
                        ui.label(format!("邻近分组：{}", self.clash_groups.len()));
                        for (index, group) in self.clash_groups.iter().enumerate() {
                            ui.label(format!("{}. {:?}：{} 条结果，中心 ({:.1}, {:.1}, {:.1})",
                                index + 1, group.grouping, group.result_indices.len(),
                                group.representative_point.x, group.representative_point.y, group.representative_point.z));
                        }
                    });
                    ui.separator();
                    }
                    egui::CollapsingHeader::new("视点").default_open(true).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.add_sized([ui.available_width() - 78.0, 25.0],
                                egui::TextEdit::singleline(&mut self.saved_view_name).hint_text("视点名称"));
                            if ui.button("保存视点").clicked() {
                                let name = self.saved_view_name.trim();
                                if !name.is_empty() {
                                    self.saved_views.push((name.to_string(), self.camera));
                                    self.saved_view_name.clear();
                                }
                            }
                        });
                        if self.saved_views.is_empty() {
                            ui.label(egui::RichText::new("暂无视点").weak());
                        } else {
                            let mut remove = None;
                            for (index, (name, camera)) in self.saved_views.iter().enumerate() {
                                ui.horizontal(|ui| {
                                    if ui.selectable_label(false, name).clicked() {
                                        self.camera = *camera;
                                        self.render_dirty = true;
                                    }
                                    if ui.small_button("×").clicked() { remove = Some(index); }
                                });
                            }
                            if let Some(index) = remove { self.saved_views.remove(index); }
                        }
                    });
                    ui.separator();
                    egui::CollapsingHeader::new("校审意见").default_open(true).show(ui, |ui| {
                        ui.label("查看分类");
                        ui.horizontal_wrapped(|ui| {
                            for (index, label) in ["校核", "审核", "业主", "全部意见"].iter().enumerate() {
                                if ui.selectable_label(self.review_category == index, *label).clicked() {
                                    self.review_category = index;
                                }
                            }
                        });
                        ui.label("记录视点");
                        egui::ComboBox::from_id_salt("review_viewpoint")
                            .selected_text("当前画面（新视点）")
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut self.review_target, "当前画面（新视点）".into(), "当前画面（新视点）");
                                for (name, _) in &self.saved_views {
                                    ui.selectable_value(&mut self.review_target, name.clone(), name);
                                }
                            });
                        ui.label("意见内容");
                        ui.add_sized([ui.available_width(), 58.0],
                            egui::TextEdit::multiline(&mut self.review_content).hint_text("输入意见内容"));
                        ui.label("备注（可选）");
                        ui.text_edit_singleline(&mut self.review_remark);
                        if ui.button("▦  添加意见").clicked() && !self.review_content.trim().is_empty() {
                            let category = ["校核", "审核", "业主", "全部意见"][self.review_category];
                            let target = if self.review_target.is_empty() { "当前画面（新视点）" } else { &self.review_target };
                            let remark = if self.review_remark.trim().is_empty() { String::new() } else { format!("；备注：{}", self.review_remark.trim()) };
                            self.review_items.push(format!("[{category}] {target}：{}{remark}", self.review_content.trim()));
                            self.review_content.clear();
                            self.review_remark.clear();
                        }
                        ui.separator();
                        if self.review_items.is_empty() {
                            ui.label(egui::RichText::new("暂无意见").weak());
                        } else {
                            for item in self.review_items.iter().rev() {
                                ui.label(item);
                                ui.separator();
                            }
                        }
                    });
                });
            });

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
    fn clash_discipline_classifier_recognizes_common_model_labels() {
        assert_eq!(MyCadApp::classify_clash_discipline(&["project.rvt".into(), "Structural Framing".into()], "Beam 01"), "结构");
        assert_eq!(MyCadApp::classify_clash_discipline(&["project.rvt".into(), "HVAC Ducts".into()], "Duct 01"), "机电");
        assert_eq!(MyCadApp::classify_clash_discipline(&["project.rvt".into(), "Architectural Walls".into()], "Wall 01"), "建筑");
    }

    #[test]
    fn clash_discipline_classifier_falls_back_to_source_model_not_fake_discipline() {
        assert_eq!(MyCadApp::classify_clash_discipline(&["plant.rvm".into(), "Unit A".into()], "Geometry 01"), "模型：plant.rvm");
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
