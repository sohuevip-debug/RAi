//! Saved viewpoints: cameras, section planes, section boxes and redlines,
//! serialized to Autodesk Navisworks viewpoints XML and to BCF 2.1.
//! Ported from NwcIO Compatibility `NwcXmlViewpointSerializer` /
//! `NwcViewpointBcfExporter`. BCF writing reuses `crate::bcf`.
use crate::bcf::{BcfCamera, BcfClippingPlane, BcfLine, BcfTopic, export_bcf21};
use crate::Vec3;

/// Camera projection mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Projection { Perspective, Orthographic }
impl Projection {
    fn from_xml(s: Option<&str>) -> Self {
        match s.unwrap_or("").to_ascii_lowercase().as_str() {
            "ortho" | "orthographic" => Self::Orthographic,
            _ => Self::Perspective,
        }
    }
    fn xml(self) -> &'static str { match self { Self::Orthographic => "ortho", Self::Perspective => "persp" } }
}

/// Camera with quaternion rotation (x, y, z, w).
#[derive(Clone, Debug, PartialEq)]
pub struct SavedCamera {
    pub projection: Projection,
    pub field_of_view: f64,
    pub aspect_ratio: f64,
    pub near_distance: f64,
    pub far_distance: f64,
    /// View height in world units for orthographic projection (BCF ViewToWorldScale
    /// after unit conversion). Ignored for perspective cameras.
    pub view_to_world_scale: f64,
    pub position: Vec3,
    /// (x, y, z, w) quaternion.
    pub rotation: [f64; 4],
}
impl Default for SavedCamera {
    fn default() -> Self {
        Self {
            projection: Projection::Perspective, field_of_view: 60.0, aspect_ratio: 16.0 / 9.0,
            near_distance: 1.0, far_distance: 1_000_000.0, view_to_world_scale: 10.0,
            position: Vec3::ZERO,
            rotation: [0.0, 0.0, 0.0, 1.0],
        }
    }
}

/// Clipping/section plane attached to a viewpoint.
#[derive(Clone, Debug, PartialEq)]
pub struct SectionPlane {
    pub index: i32,
    pub enabled: bool,
    pub distance: f64,
    pub alignment: String,
    pub normal: Vec3,
}

/// Axis-aligned section box.
#[derive(Clone, Debug, PartialEq)]
pub struct SectionBox {
    pub enabled: bool,
    pub min: Vec3,
    pub max: Vec3,
}

/// Redline markup polyline.
#[derive(Clone, Debug, PartialEq)]
pub struct Redline {
    pub name: String,
    pub color: [u8; 3],
    pub points: Vec<Vec3>,
}

/// A saved viewpoint with optional clipping and markup.
#[derive(Clone, Debug, PartialEq)]
pub struct SavedViewpoint {
    pub name: String,
    pub guid: Option<String>,
    pub camera: SavedCamera,
    pub section_planes: Vec<SectionPlane>,
    pub section_box: Option<SectionBox>,
    pub redlines: Vec<Redline>,
}
impl SavedViewpoint {
    pub fn new(name: impl Into<String>, camera: SavedCamera) -> Self {
        Self { name: name.into(), guid: None, camera, section_planes: Vec::new(), section_box: None, redlines: Vec::new() }
    }
}

fn f(v: f64) -> String { format!("{}", v) } // "R" equivalent: shortest round-trip representation
fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
        .replace('"', "&quot;").replace('\'', "&apos;")
}

/// Serializes viewpoints to Navisworks exchange XML (`.xml`).
pub fn serialize_xml(viewpoints: &[SavedViewpoint], units: &str) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
    out.push_str(&format!("<exchange units=\"{}\">\n  <viewpoints>\n", esc(units)));
    for vp in viewpoints {
        let guid_attr = vp.guid.as_ref().map(|g| format!(" guid=\"{}\"", esc(g))).unwrap_or_default();
        out.push_str(&format!("    <viewpoint name=\"{}\"{}>\n", esc(&vp.name), guid_attr));
        let c = &vp.camera;
        let r = c.rotation;
        out.push_str(&format!("      <camera projection=\"{}\" fov=\"{}\" aspect=\"{}\" near=\"{}\" far=\"{}\" orthoscale=\"{}\">\n",
            c.projection.xml(), f(c.field_of_view), f(c.aspect_ratio), f(c.near_distance), f(c.far_distance), f(c.view_to_world_scale)));
        out.push_str(&format!("        <position><pos3f x=\"{}\" y=\"{}\" z=\"{}\" /></position>\n",
            f(c.position.x), f(c.position.y), f(c.position.z)));
        out.push_str(&format!("        <rotation><quaternion a=\"{}\" b=\"{}\" c=\"{}\" d=\"{}\" /></rotation>\n",
            f(r[0]), f(r[1]), f(r[2]), f(r[3])));
        out.push_str("      </camera>\n");
        if !vp.section_planes.is_empty() {
            out.push_str("      <clip_planes>\n");
            for p in &vp.section_planes {
                out.push_str(&format!("        <clip_plane index=\"{}\" enabled=\"{}\" distance=\"{}\" alignment=\"{}\">\n",
                    p.index, if p.enabled { 1 } else { 0 }, f(p.distance), esc(&p.alignment)));
                out.push_str(&format!("          <plane><vec3f x=\"{}\" y=\"{}\" z=\"{}\" /></plane>\n",
                    f(p.normal.x), f(p.normal.y), f(p.normal.z)));
                out.push_str("        </clip_plane>\n");
            }
            out.push_str("      </clip_planes>\n");
        }
        if let Some(b) = &vp.section_box {
            out.push_str(&format!("      <section_box enabled=\"{}\">\n", if b.enabled { 1 } else { 0 }));
            out.push_str(&format!("        <min x=\"{}\" y=\"{}\" z=\"{}\" />\n", f(b.min.x), f(b.min.y), f(b.min.z)));
            out.push_str(&format!("        <max x=\"{}\" y=\"{}\" z=\"{}\" />\n", f(b.max.x), f(b.max.y), f(b.max.z)));
            out.push_str("      </section_box>\n");
        }
        if !vp.redlines.is_empty() {
            out.push_str("      <redlines>\n");
            for red in &vp.redlines {
                out.push_str(&format!("        <redline name=\"{}\" color=\"{:02X}{:02X}{:02X}\">\n",
                    esc(&red.name), red.color[0], red.color[1], red.color[2]));
                out.push_str("          <points>\n");
                for p in &red.points {
                    out.push_str(&format!("            <point x=\"{}\" y=\"{}\" z=\"{}\" />\n", f(p.x), f(p.y), f(p.z)));
                }
                out.push_str("          </points>\n        </redline>\n");
            }
            out.push_str("      </redlines>\n");
        }
        out.push_str("    </viewpoint>\n");
    }
    out.push_str("  </viewpoints>\n</exchange>\n");
    out
}

/// Parses viewpoints from Navisworks exchange XML.
pub fn deserialize_xml(xml: &str) -> Result<Vec<SavedViewpoint>, String> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| e.to_string())?;
    let mut result = Vec::new();
    for vp_elem in doc.descendants().filter(|n| n.tag_name().name().eq_ignore_ascii_case("viewpoint")) {
        let name = vp_elem.attribute("name").unwrap_or("").to_string();
        let guid = vp_elem.attribute("guid").map(|s| s.to_string());
        let mut camera = SavedCamera::default();
        if let Some(cam) = vp_elem.children().find(|n| n.has_tag_name("camera")) {
            camera.projection = Projection::from_xml(cam.attribute("projection"));
            let attr_f = |a: &str, default: f64| cam.attribute(a).and_then(|v| v.parse().ok()).unwrap_or(default);
            camera.field_of_view = attr_f("fov", camera.field_of_view);
            camera.aspect_ratio = attr_f("aspect", camera.aspect_ratio);
            camera.near_distance = attr_f("near", camera.near_distance);
            camera.far_distance = attr_f("far", camera.far_distance);
            camera.view_to_world_scale = attr_f("orthoscale", camera.view_to_world_scale);
            if let Some(pos) = cam.descendants().find(|n| n.has_tag_name("pos3f")) {
                let pf = |a: &str| pos.attribute(a).and_then(|v| v.parse().ok()).unwrap_or(0.0);
                camera.position = Vec3::new(pf("x"), pf("y"), pf("z"));
            }
            if let Some(q) = cam.descendants().find(|n| n.has_tag_name("quaternion")) {
                let qf = |a: &str| q.attribute(a).and_then(|v| v.parse().ok()).unwrap_or(0.0);
                camera.rotation = [qf("a"), qf("b"), qf("c"), qf("d")];
            }
        }
        let mut vp = SavedViewpoint::new(name, camera);
        vp.guid = guid;
        if let Some(planes) = vp_elem.children().find(|n| n.has_tag_name("clip_planes")) {
            for p in planes.children().filter(|n| n.has_tag_name("clip_plane")) {
                let nf = |elem: roxmltree::Node<'_, '_>, a: &str| elem.attribute(a).and_then(|v| v.parse().ok()).unwrap_or(0.0);
                let normal = p.descendants().find(|n| n.has_tag_name("vec3f"))
                    .map(|v| Vec3::new(nf(v, "x"), nf(v, "y"), nf(v, "z"))).unwrap_or(Vec3::ZERO);
                vp.section_planes.push(SectionPlane {
                    index: nf(p, "index") as i32,
                    enabled: p.attribute("enabled").map(|s| s == "1" || s.eq_ignore_ascii_case("true")).unwrap_or(true),
                    distance: nf(p, "distance"),
                    alignment: p.attribute("alignment").unwrap_or("").to_string(),
                    normal,
                });
            }
        }
        if let Some(box_elem) = vp_elem.children().find(|n| n.has_tag_name("section_box")) {
            let pt = |tag: &str| box_elem.children().find(|n| n.has_tag_name(tag)).map(|e| {
                let g = |a: &str| e.attribute(a).and_then(|v| v.parse().ok()).unwrap_or(0.0);
                Vec3::new(g("x"), g("y"), g("z"))
            }).unwrap_or(Vec3::ZERO);
            vp.section_box = Some(SectionBox {
                enabled: box_elem.attribute("enabled").map(|s| s == "1" || s.eq_ignore_ascii_case("true")).unwrap_or(true),
                min: pt("min"), max: pt("max"),
            });
        }
        if let Some(redlines) = vp_elem.children().find(|n| n.has_tag_name("redlines")) {
            for red in redlines.children().filter(|n| n.has_tag_name("redline")) {
                let mut color = [255u8, 255, 255];
                if let Some(hex) = red.attribute("color") {
                    let bytes = hex.as_bytes();
                    if bytes.len() >= 6 {
                        let parse = |s: &[u8]| std::str::from_utf8(s).ok().and_then(|v| u8::from_str_radix(v, 16).ok());
                        if let (Some(r), Some(g), Some(b)) = (parse(&bytes[0..2]), parse(&bytes[2..4]), parse(&bytes[4..6])) {
                            color = [r, g, b];
                        }
                    }
                }
                let mut points = Vec::new();
                if let Some(pts) = red.children().find(|n| n.has_tag_name("points")) {
                    for p in pts.children().filter(|n| n.has_tag_name("point")) {
                        let g = |a: &str| p.attribute(a).and_then(|v| v.parse().ok()).unwrap_or(0.0);
                        points.push(Vec3::new(g("x"), g("y"), g("z")));
                    }
                }
                vp.redlines.push(Redline { name: red.attribute("name").unwrap_or("").to_string(), color, points });
            }
        }
        result.push(vp);
    }
    Ok(result)
}

/// Exports saved viewpoints as a BCF 2.1 topic package (one topic per viewpoint).
/// `metres_per_unit` converts model coordinates to BCF metres (mm -> 0.001).
pub fn export_viewpoints_bcf(viewpoints: &[SavedViewpoint], project_name: &str, metres_per_unit: f64) -> Result<Vec<u8>, String> {
    let topics: Vec<BcfTopic> = viewpoints.iter().enumerate().map(|(i, vp)| {
        let mut topic = BcfTopic::issue(vp.name.clone(), format!("Saved viewpoint {}", i + 1));
        // Quaternion-rotated default camera direction; BcfCamera holds position/direction/up.
        let q = vp.camera.rotation;
        let dir = rotate_q([0.0, 0.0, -1.0], q);
        let up = rotate_q([0.0, 1.0, 0.0], q);
        topic.camera = BcfCamera {
            viewpoint: [vp.camera.position.x, vp.camera.position.y, vp.camera.position.z],
            direction: dir,
            up,
            field_of_view: vp.camera.field_of_view,
            aspect_ratio: vp.camera.aspect_ratio,
            metres_per_unit,
            orthographic: vp.camera.projection == Projection::Orthographic,
            view_to_world_scale: vp.camera.view_to_world_scale,
        };
        // Section planes become BCF clipping planes; the clip keeps the side the
        // direction (negative plane normal) points into, matching Navisworks.
        topic.clipping_planes = vp.section_planes.iter().filter(|p| p.enabled).map(|p| {
            let location = [p.normal.x * p.distance, p.normal.y * p.distance, p.normal.z * p.distance];
            let direction = [-p.normal.x, -p.normal.y, -p.normal.z];
            // Any unit vector perpendicular to the plane normal serves as UpVector.
            let helper = if p.normal.z.abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] };
            let dot = direction[0] * helper[0] + direction[1] * helper[1] + direction[2] * helper[2];
            let up_vec = [helper[0] - direction[0] * dot, helper[1] - direction[1] * dot, helper[2] - direction[2] * dot];
            BcfClippingPlane { location, direction, up: up_vec }
        }).collect();
        // Redline polylines map to consecutive BCF line segments.
        topic.lines = vp.redlines.iter().flat_map(|r| r.points.windows(2).filter_map(|w| {
            let (a, b) = (&w[0], &w[1]);
            if !a.finite() || !b.finite() { return None; }
            Some(BcfLine { start: [a.x, a.y, a.z], end: [b.x, b.y, b.z] })
        })).collect();
        topic
    }).collect();
    export_bcf21(&topics, project_name)
}

/// Rotates a vector by a quaternion (x, y, z, w).
fn rotate_q(v: [f64; 3], q: [f64; 4]) -> [f64; 3] {
    let [x, y, z] = v;
    let (qx, qy, qz, qw) = (q[0], q[1], q[2], q[3]);
    // t = 2 * cross(q.xyz, v)
    let tx = 2.0 * (qy * z - qz * y);
    let ty = 2.0 * (qz * x - qx * z);
    let tz = 2.0 * (qx * y - qy * x);
    [x + qw * tx + qy * tz - qz * ty,
     y + qw * ty + qz * tx - qx * tz,
     z + qw * tz + qx * ty - qy * tx]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn viewpoint_xml_roundtrip() {
        let mut cam = SavedCamera::default();
        cam.position = Vec3::new(1.0, 2.0, 3.0);
        cam.rotation = [0.0, 0.0, 0.3826834, 0.9238795];
        let mut vp = SavedViewpoint::new("Iso", cam);
        vp.section_planes.push(SectionPlane { index: 0, enabled: true, distance: 5.0,
            alignment: "xyplane".into(), normal: Vec3::new(0.0, 0.0, 1.0) });
        vp.section_box = Some(SectionBox { enabled: true, min: Vec3::ZERO, max: Vec3::new(10.0, 10.0, 10.0) });
        let xml = serialize_xml(&[vp], "m");
        let back = deserialize_xml(&xml).unwrap();
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].name, "Iso");
        assert!((back[0].camera.position.x - 1.0).abs() < 1e-9);
        assert_eq!(back[0].section_planes.len(), 1);
        assert!(back[0].section_box.is_some());
    }
    #[test]
    fn quaternion_rotation() {
        // 90 deg about Z maps +X to +Y
        let r = rotate_q([1.0, 0.0, 0.0], [0.0, 0.0, 0.70710678, 0.70710678]);
        assert!(r[0].abs() < 1e-6 && (r[1] - 1.0).abs() < 1e-6);
    }
    #[test]
    fn viewpoint_bcf_is_zip() {
        let vp = SavedViewpoint::new("Top", SavedCamera::default());
        let bytes = export_viewpoints_bcf(&[vp], "Test", 0.001).unwrap();
        assert_eq!(&bytes[0..2], b"PK");
    }
}
