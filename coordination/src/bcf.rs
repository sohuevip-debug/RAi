//! Building Collaboration Format (BCF) 2.1 issue-package writer.

use std::io::{Cursor, Write};
use chrono::{SecondsFormat, Utc};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

#[derive(Clone, Debug)]
pub struct BcfCamera {
    pub viewpoint: [f64; 3],
    pub direction: [f64; 3],
    pub up: [f64; 3],
    pub field_of_view: f64,
    pub aspect_ratio: f64,
    /// Scale from model coordinates to BCF camera metres (MYcad defaults to millimetres).
    pub metres_per_unit: f64,
    /// BCF 2.1 distinguishes `<PerspectiveCamera>` (FieldOfView) from
    /// `<OrthographicCamera>` (ViewToWorldScale); keep the projection type.
    pub orthographic: bool,
    /// View height in metres for orthographic cameras (BCF ViewToWorldScale).
    pub view_to_world_scale: f64,
}
impl Default for BcfCamera {
    fn default() -> Self {
        Self {
            viewpoint: [10.0, 10.0, 10.0],
            direction: [-1.0, -1.0, -1.0],
            up: [0.0, 0.0, 1.0],
            field_of_view: 60.0,
            aspect_ratio: 1.777_777_8,
            metres_per_unit: 0.001,
            orthographic: false,
            view_to_world_scale: 10.0,
        }
    }
}

/// One BCF 2.1 `<ClippingPlane>` (metres): keep the half-space the direction points into.
#[derive(Clone, Debug)]
pub struct BcfClippingPlane {
    pub location: [f64; 3],
    pub direction: [f64; 3],
    pub up: [f64; 3],
}

/// One redline stroke mapped to BCF 2.1 `<Lines>` geometry (metres, one segment).
#[derive(Clone, Debug)]
pub struct BcfLine {
    pub start: [f64; 3],
    pub end: [f64; 3],
}

#[derive(Clone, Debug)]
pub struct BcfComponent {
    pub ifc_guid: String,
    pub originating_system: Option<String>,
    pub authoring_tool_id: Option<String>,
    pub color: Option<[u8; 3]>,
}

#[derive(Clone, Debug)]
pub struct BcfTopic {
    pub title: String,
    pub description: String,
    pub topic_type: String,
    pub topic_status: String,
    pub author: String,
    pub comment: Option<String>,
    pub camera: BcfCamera,
    pub components: Vec<BcfComponent>,
    pub clipping_planes: Vec<BcfClippingPlane>,
    pub lines: Vec<BcfLine>,
}

impl BcfTopic {
    pub fn issue(title: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            description: description.into(),
            topic_type: "Issue".to_string(),
            topic_status: "Open".to_string(),
            author: "MYcad".to_string(),
            comment: None,
            camera: BcfCamera::default(),
            components: Vec::new(),
            clipping_planes: Vec::new(),
            lines: Vec::new(),
        }
    }
}

fn valid_ifc_guid(value: &str) -> bool {
    value.len() == 22 && value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'$')
}

fn xml_escape(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        let valid_xml_char = matches!(ch, '\u{9}' | '\u{A}' | '\u{D}')
            || matches!(ch, '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}');
        if !valid_xml_char {
            continue;
        }
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            _ => escaped.push(ch),
        }
    }
    escaped
}

fn guid(index: u128) -> String {
    const ALPHABET: &[u8; 64] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz_$";
    let value = 0x4d594341440000000000000000000000u128.wrapping_add(index);
    let mut out = String::with_capacity(22);
    out.push(ALPHABET[((value >> 126) & 0x03) as usize] as char);
    for group in 0..21 {
        let shift = 120 - group * 6;
        out.push(ALPHABET[((value >> shift) & 0x3f) as usize] as char);
    }
    out
}

fn vector_xml(tag: &str, value: [f64; 3]) -> String {
    format!(
        "<{tag}><X>{:.9}</X><Y>{:.9}</Y><Z>{:.9}</Z></{tag}>",
        value[0], value[1], value[2]
    )
}

fn add_file(zip: &mut ZipWriter<Cursor<Vec<u8>>>, name: &str, content: &str) -> Result<(), String> {
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    zip.start_file(name, options).map_err(|e| format!("BCF ZIP 创建文件失败: {e}"))?;
    zip.write_all(content.as_bytes()).map_err(|e| format!("BCF ZIP 写入失败: {e}"))
}

fn topic_xml(topic: &BcfTopic, topic_guid: &str, viewpoint_guid: &str, comment_guid: &str, timestamp: &str) -> String {
    let title = xml_escape(&topic.title);
    let description = xml_escape(&topic.description);
    let author = xml_escape(&topic.author);
    let topic_type = xml_escape(&topic.topic_type);
    let topic_status = xml_escape(&topic.topic_status);
    let mut xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<Markup xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xsd="http://www.w3.org/2001/XMLSchema">
  <Header />
  <Topic Guid="{topic_guid}" TopicType="{topic_type}" TopicStatus="{topic_status}">
    <Title>{title}</Title>
    <Index>0</Index>
    <CreationDate>{timestamp}</CreationDate>
    <CreationAuthor>{author}</CreationAuthor>
    <Description>{description}</Description>
  </Topic>
  <Viewpoints Guid="{viewpoint_guid}"><Viewpoint>viewpoint.bcfv</Viewpoint></Viewpoints>
"#,
    );
    if let Some(comment) = &topic.comment {
        xml.push_str(&format!(
            "  <Comment Guid=\"{}\"><Date>{timestamp}</Date><Author>{author}</Author><Comment>{}</Comment></Comment>\n",
            comment_guid,
            xml_escape(comment)
        ));
    }
    xml.push_str("</Markup>\n");
    xml
}

fn viewpoint_xml(topic: &BcfTopic, viewpoint_guid: &str) -> Result<String, String> {
    let c = &topic.camera;
    let normalize = |v: [f64; 3]| -> Option<[f64; 3]> {
        if v.iter().any(|x| !x.is_finite()) { return None; }
        let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        (length > 1.0e-12).then_some([v[0] / length, v[1] / length, v[2] / length])
    };
    let direction = normalize(c.direction);
    let up = match (direction, normalize(c.up)) {
        (Some(d), Some(u)) => normalize([
            u[0] - d[0] * (u[0] * d[0] + u[1] * d[1] + u[2] * d[2]),
            u[1] - d[1] * (u[0] * d[0] + u[1] * d[1] + u[2] * d[2]),
            u[2] - d[2] * (u[0] * d[0] + u[1] * d[1] + u[2] * d[2]),
        ]),
        _ => None,
    };
    let valid_frame = direction.is_some() && up.is_some();
    if c.viewpoint.iter().any(|v| !v.is_finite()) || !valid_frame
        || !c.field_of_view.is_finite() || !c.aspect_ratio.is_finite() || !c.metres_per_unit.is_finite()
        || c.field_of_view <= 0.0 || c.field_of_view >= 180.0 || c.aspect_ratio <= 0.0 || c.metres_per_unit <= 0.0
    {
        return Err(format!("BCF 视点 '{}' 的相机参数无效", topic.title));
    }
    if c.orthographic && (!c.view_to_world_scale.is_finite() || c.view_to_world_scale <= 0.0) {
        return Err(format!("BCF 视点 '{}' 的正交视图比例无效", topic.title));
    }
    let direction = direction.expect("validated direction");
    let up = up.expect("validated up");
    let component_xml = |c:&BcfComponent| {
        let mut attrs = format!(" IfcGuid=\"{}\"", xml_escape(&c.ifc_guid));
        if let Some(system) = &c.originating_system { attrs.push_str(&format!(" OriginatingSystem=\"{}\"", xml_escape(system))); }
        if let Some(tool) = &c.authoring_tool_id { attrs.push_str(&format!(" AuthoringToolId=\"{}\"", xml_escape(tool))); }
        format!("<Component{attrs} />")
    };
    let selection = topic.components.iter().filter(|c| valid_ifc_guid(&c.ifc_guid)).map(component_xml).collect::<String>();
    let coloring = topic.components.iter().filter(|c| valid_ifc_guid(&c.ifc_guid)).filter_map(|c| {
        let [r,g,b]=c.color?;let component=component_xml(c);
        Some(format!("<Color Color=\"{r:02X}{g:02X}{b:02X}\">{component}</Color>"))
    }).collect::<String>();
    let viewpoint = vector_xml("CameraViewPoint", c.viewpoint.map(|v| v * c.metres_per_unit));
    let direction_xml = vector_xml("CameraDirection", direction);
    let up_xml = vector_xml("CameraUpVector", up);
    let camera_xml = if c.orthographic {
        format!(
            r#"  <OrthographicCamera>
    {viewpoint}
    {direction}
    {up}
    <ViewToWorldScale>{scale:.6}</ViewToWorldScale>
    <AspectRatio>{aspect:.6}</AspectRatio>
  </OrthographicCamera>"#,
            viewpoint = viewpoint,
            direction = direction_xml,
            up = up_xml,
            scale = c.view_to_world_scale,
            aspect = c.aspect_ratio,
        )
    } else {
        format!(
            r#"  <PerspectiveCamera>
    {viewpoint}
    {direction}
    {up}
    <FieldOfView>{fov:.6}</FieldOfView>
    <AspectRatio>{aspect:.6}</AspectRatio>
  </PerspectiveCamera>"#,
            viewpoint = viewpoint,
            direction = direction_xml,
            up = up_xml,
            fov = c.field_of_view,
            aspect = c.aspect_ratio,
        )
    };
    let clipping_xml = if topic.clipping_planes.is_empty() { String::new() } else {
        let planes = topic.clipping_planes.iter().filter_map(|p| {
            if p.location.iter().any(|v| !v.is_finite()) { return None; }
            let dir = normalize(p.direction)?;
            let up = normalize(p.up)?;
            Some(format!("    <ClippingPlane>{}{}{}</ClippingPlane>",
                vector_xml("Location", p.location.map(|v| v * c.metres_per_unit)),
                vector_xml("Direction", dir),
                vector_xml("UpVector", up)))
        }).collect::<String>();
        if planes.is_empty() { String::new() } else { format!("  <ClippingPlanes>{planes}</ClippingPlanes>\n") }
    };
    let lines_xml = if topic.lines.is_empty() { String::new() } else {
        let lines = topic.lines.iter().filter_map(|l| {
            if l.start.iter().any(|v| !v.is_finite()) || l.end.iter().any(|v| !v.is_finite()) { return None; }
            Some(format!("<Line>{}{}</Line>",
                vector_xml("StartPoint", l.start.map(|v| v * c.metres_per_unit)),
                vector_xml("EndPoint", l.end.map(|v| v * c.metres_per_unit))))
        }).collect::<String>();
        if lines.is_empty() { String::new() } else { format!("  <Lines>{lines}</Lines>\n") }
    };
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<VisualizationInfo xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xsd="http://www.w3.org/2001/XMLSchema" Guid="{viewpoint_guid}">
  <Components><Selection>{selection}</Selection><Visibility DefaultVisibility="true" /><Coloring>{coloring}</Coloring></Components>
{camera_xml}
{clipping_xml}{lines_xml}</VisualizationInfo>
"#,
        selection = selection,
        coloring = coloring,
        camera_xml = camera_xml,
        clipping_xml = clipping_xml,
        lines_xml = lines_xml,
    ))
}

/// Create a BCF 2.1 ZIP package containing issue markup and camera viewpoints.
/// Component selection is emitted only for valid IFC compressed GlobalIds.
pub fn export_bcf21(topics: &[BcfTopic], _project_name: &str) -> Result<Vec<u8>, String> {
    let cursor = Cursor::new(Vec::new());
    let mut zip = ZipWriter::new(cursor);
    add_file(&mut zip, "bcf.version",
        r#"<?xml version="1.0" encoding="UTF-8"?><Version VersionId="2.1" />"#)?;
    // ProjectId is an IFC-style compressed GUID, not a display name such as "MYcad".
    // A fixed exporter identity keeps packages from this MYcad writer interoperable.
    let project = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><ProjectExtension ProjectId="{}" />"#,
        guid(0)
    );
    let timestamp = Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true);
    add_file(&mut zip, "project.bcfp", &project)?;

    for (index, topic) in topics.iter().enumerate() {
        let topic_guid = guid(100 + index as u128);
        let viewpoint_guid = guid(10_000 + index as u128);
        let comment_guid = guid(20_000 + index as u128);
        let folder = format!("{topic_guid}/");
        let markup = topic_xml(topic, &topic_guid, &viewpoint_guid, &comment_guid, &timestamp);
        let viewpoint = viewpoint_xml(topic, &viewpoint_guid)?;
        add_file(&mut zip, &format!("{folder}markup.bcf"), &markup)?;
        add_file(&mut zip, &format!("{folder}viewpoint.bcfv"), &viewpoint)?;
    }

    zip.finish()
        .map(|cursor| cursor.into_inner())
        .map_err(|e| format!("BCF ZIP 完成失败: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_references_viewpoint_file_using_bcf21_structure() {
        let topic = BcfTopic::issue("Review", "Description");
        let xml = topic_xml(&topic, "topic-guid", "view-guid", "comment-guid", "2026-12-08T00:00:00Z");
        assert!(xml.contains("<Viewpoints Guid=\"view-guid\"><Viewpoint>viewpoint.bcfv</Viewpoint></Viewpoints>"));
        assert!(!xml.contains("buildingsmart-tech.org/bcf/markup"));
    }

    #[test]
    fn bcf_guid_uses_the_22_character_compressed_form() {
        let value = guid(0);
        assert_eq!(value.len(), 22);
        assert!(value.bytes().all(|byte| b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz_$".contains(&byte)));
    }

    #[test]
    fn xml_escape_removes_xml_10_control_characters() {
        assert_eq!(xml_escape(&format!("A{}<&>", '\u{1}')), "A&lt;&amp;&gt;");
    }
    #[test]
    fn bcf_viewpoint_exports_selected_components() {
        let mut topic = BcfTopic::issue("Clash", "Two selected elements");
        topic.components.push(BcfComponent {
            ifc_guid: "0123456789ABCDEFGHIJKL".into(),
            originating_system: Some("MYcad".into()),
            authoring_tool_id: Some("element-42".into()),
            color: Some([225,29,72]),
        });
        let xml = viewpoint_xml(&topic, "viewpoint-guid").unwrap();
        assert!(xml.contains("<X>0.010000000</X>")); // default model millimetres -> BCF metres
        assert!(xml.contains(r#"<Selection><Component IfcGuid="0123456789ABCDEFGHIJKL""#));
        assert!(xml.contains(r#"OriginatingSystem="MYcad""#));
        assert!(xml.contains(r#"Color="E11D48""#));
    }

}
