//! OCCT-resolved GD&T attachment layout and independent sheet audit.
use std::collections::{BTreeMap, BTreeSet};
use serde::{Deserialize, Serialize};
use crate::cad::TopologyReference;
use super::{DrawingPlan, DrawingProblem, DrawingProblemCode, DrawingSpec};
use super::gdt::{DatumModifier, GdtCharacteristic, GdtIntent, ToleranceZone};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GdtAttachment {
    pub item_id: String,
    pub view_id: String,
    /// Exact topology reference resolved by the OCCT projection stage.
    pub reference: TopologyReference,
    /// Sheet-space point in millimeters; must be produced by projection, not UI picking.
    pub anchor_mm: [f64; 2],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedDatumSymbol {
    pub datum_id: String,
    pub label: String,
    pub view_id: String,
    pub sheet_number: u8,
    pub reference: TopologyReference,
    pub anchor_mm: [f64; 2],
    pub center_mm: [f64; 2],
    pub bounds_mm: [f64; 4],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedFeatureControlFrame {
    pub frame_id: String,
    pub view_id: String,
    pub sheet_number: u8,
    pub reference: TopologyReference,
    pub anchor_mm: [f64; 2],
    pub origin_mm: [f64; 2],
    pub cells: Vec<String>,
    pub bounds_mm: [f64; 4],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PlannedGdtAnnotations {
    #[serde(default)]
    pub attachments: Vec<GdtAttachment>,
    pub datums: Vec<PlannedDatumSymbol>,
    pub frames: Vec<PlannedFeatureControlFrame>,
}

fn characteristic_code(value: GdtCharacteristic) -> &'static str {
    match value {
        GdtCharacteristic::Straightness => "⏤",
        GdtCharacteristic::Flatness => "⏥",
        GdtCharacteristic::Circularity => "○",
        GdtCharacteristic::Cylindricity => "⌭",
        GdtCharacteristic::ProfileOfLine => "⌒",
        GdtCharacteristic::ProfileOfSurface => "⌓",
        GdtCharacteristic::Parallelism => "∥",
        GdtCharacteristic::Perpendicularity => "⟂",
        GdtCharacteristic::Angularity => "∠",
        GdtCharacteristic::Position => "⌖",
        GdtCharacteristic::Concentricity => "◎",
        GdtCharacteristic::Symmetry => "≡",
        GdtCharacteristic::CircularRunout => "↗",
        GdtCharacteristic::TotalRunout => "↗↗",
    }
}

fn modifier_text(value: Option<DatumModifier>) -> &'static str {
    match value {
        Some(DatumModifier::MaximumMaterial) => "(M)",
        Some(DatumModifier::LeastMaterial) => "(L)",
        Some(DatumModifier::RegardlessOfMaterial) => "",
        None => "",
    }
}

fn frame_cells(frame: &super::gdt::FeatureControlFrameIntent) -> Vec<String> {
    let mut cells = vec![characteristic_code(frame.characteristic).to_owned()];
    let zone = match frame.zone {
        ToleranceZone::None => "",
        ToleranceZone::Diameter => "⌀",
        ToleranceZone::SphericalDiameter => "S⌀",
        ToleranceZone::Projected => "P",
    };
    let tolerance = format!("{}{:.*}{}", zone, 3, frame.tolerance, modifier_text(frame.material_condition));
    cells.push(tolerance);
    cells.extend(frame.datums.iter().map(|datum| format!("{}{}", datum.datum_label, modifier_text(datum.modifier))));
    cells
}

/// Plan annotations only from exact OCCT-projected topology attachments.
/// Every authoring datum/frame must have exactly one matching attachment.
pub fn plan_gdt_annotations(
    spec: &DrawingSpec,
    plan: &DrawingPlan,
    gdt: &GdtIntent,
    attachments: &[GdtAttachment],
) -> Result<PlannedGdtAnnotations, String> {
    let known_views = spec.views.iter().map(|view| view.id.clone()).collect::<BTreeSet<_>>();
    let problems = gdt.validate(&known_views);
    if !problems.is_empty() {
        return Err(format!("invalid GD&T intent: {}", problems.iter().map(|p| p.message.as_str()).collect::<Vec<_>>().join("; ")));
    }
    if spec.id != plan.drawing_id || spec.model_document_id != plan.model_document_id || spec.model_revision != plan.model_revision {
        return Err("GD&T layout requires matching drawing and plan identity/revision".into());
    }
    if !plan.is_complete() {
        return Err("GD&T layout requires a complete base drawing plan".into());
    }
    let base_findings = spec.validate_for_model(&plan.model_document_id, plan.model_revision);
    if base_findings.iter().any(|finding| finding.severity == super::ProblemSeverity::Error) {
        return Err("GD&T layout requires valid base drawing intent".into());
    }
    let mut by_id = BTreeMap::new();
    for attachment in attachments {
        if attachment.item_id.trim().is_empty() || by_id.insert(attachment.item_id.as_str(), attachment).is_some() {
            return Err(format!("GD&T attachment ID '{}' is empty or duplicated", attachment.item_id));
        }
    }
    let mut output = PlannedGdtAnnotations::default();
    output.attachments = attachments.to_vec();
    output.attachments.sort_by(|a,b| a.item_id.cmp(&b.item_id));
    let mut required = BTreeSet::new();
    let mut ordered_datums = gdt.datums.iter().collect::<Vec<_>>();
    ordered_datums.sort_by(|left, right| left.id.cmp(&right.id));
    for datum in ordered_datums {
        required.insert(datum.id.as_str());
        let attachment = by_id.get(datum.id.as_str()).ok_or_else(|| format!("datum '{}' has no OCCT-projected attachment", datum.id))?;
        if attachment.view_id != datum.view_id || attachment.reference != datum.reference {
            return Err(format!("datum '{}' attachment does not match its authored view/topology", datum.id));
        }
        let view = plan.views.iter().find(|view| view.view_id == datum.view_id).ok_or_else(|| format!("datum '{}' view is not placed", datum.id))?;
        if !attachment.anchor_mm.iter().all(|v| v.is_finite()) {
            return Err(format!("datum '{}' has a non-finite projected anchor", datum.id));
        }
        let index = output.datums.len() as f64;
        let center = [attachment.anchor_mm[0] + 10.0, attachment.anchor_mm[1] + 8.0 + index * 5.0];
        output.datums.push(PlannedDatumSymbol {
            datum_id: datum.id.clone(), label: datum.label.clone(), view_id: datum.view_id.clone(),
            sheet_number: view.sheet_number, reference: datum.reference.clone(), anchor_mm: attachment.anchor_mm, center_mm: center,
            bounds_mm: [center[0]-3.0, center[1]-3.0, center[0]+3.0, center[1]+3.0],
        });
    }
    let mut ordered_frames = gdt.frames.iter().collect::<Vec<_>>();
    ordered_frames.sort_by(|left, right| left.id.cmp(&right.id));
    for frame in ordered_frames {
        required.insert(frame.id.as_str());
        let attachment = by_id.get(frame.id.as_str()).ok_or_else(|| format!("feature control frame '{}' has no OCCT-projected attachment", frame.id))?;
        if attachment.view_id != frame.view_id || attachment.reference != frame.controlled_feature {
            return Err(format!("feature control frame '{}' attachment does not match its authored view/topology", frame.id));
        }
        let view = plan.views.iter().find(|view| view.view_id == frame.view_id).ok_or_else(|| format!("frame '{}' view is not placed", frame.id))?;
        if !attachment.anchor_mm.iter().all(|v| v.is_finite()) {
            return Err(format!("frame '{}' has a non-finite projected anchor", frame.id));
        }
        let cells = frame_cells(frame);
        let width = cells.iter().map(|cell| cell.chars().count() as f64 * 1.8 + 4.0).sum::<f64>();
        let index = output.frames.len() as f64;
        let origin = [attachment.anchor_mm[0] + 10.0, attachment.anchor_mm[1] - 9.0 - index * 7.0];
        output.frames.push(PlannedFeatureControlFrame {
            frame_id: frame.id.clone(), view_id: frame.view_id.clone(), sheet_number: view.sheet_number,
            reference: frame.controlled_feature.clone(), anchor_mm: attachment.anchor_mm, origin_mm: origin, cells,
            bounds_mm: [origin[0], origin[1]-3.5, origin[0]+width, origin[1]+3.5],
        });
    }
    if by_id.keys().any(|id| !required.contains(*id)) {
        return Err("GD&T attachment set contains an item with no matching authored datum/frame".into());
    }
    Ok(output)
}

fn overlap(a: [f64;4], b: [f64;4]) -> bool {
    a[0] < b[2]-1.0e-6 && b[0] < a[2]-1.0e-6 && a[1] < b[3]-1.0e-6 && b[1] < a[3]-1.0e-6
}

const ANNOTATION_EPS: f64 = 1.0e-6;

fn segment_intersects_segment(a: [f64;2], b: [f64;2], c: [f64;2], d: [f64;2]) -> bool {
    let orient = |p:[f64;2], q:[f64;2], r:[f64;2]| {
        (q[0]-p[0])*(r[1]-p[1])-(q[1]-p[1])*(r[0]-p[0])
    };
    let on_segment = |p:[f64;2], q:[f64;2], r:[f64;2]| {
        q[0] >= p[0].min(r[0])-ANNOTATION_EPS && q[0] <= p[0].max(r[0])+ANNOTATION_EPS
            && q[1] >= p[1].min(r[1])-ANNOTATION_EPS && q[1] <= p[1].max(r[1])+ANNOTATION_EPS
    };
    let (o1,o2,o3,o4)=(orient(a,b,c),orient(a,b,d),orient(c,d,a),orient(c,d,b));
    if ((o1>ANNOTATION_EPS && o2< -ANNOTATION_EPS)||(o1< -ANNOTATION_EPS && o2>ANNOTATION_EPS))
        && ((o3>ANNOTATION_EPS && o4< -ANNOTATION_EPS)||(o3< -ANNOTATION_EPS && o4>ANNOTATION_EPS)) { return true; }
    (o1.abs()<=ANNOTATION_EPS && on_segment(a,c,b))
        || (o2.abs()<=ANNOTATION_EPS && on_segment(a,d,b))
        || (o3.abs()<=ANNOTATION_EPS && on_segment(c,a,d))
        || (o4.abs()<=ANNOTATION_EPS && on_segment(c,b,d))
}

fn segment_intersects_rect(a:[f64;2], b:[f64;2], rect:[f64;4]) -> bool {
    let inside=|p:[f64;2]| p[0]>=rect[0]-ANNOTATION_EPS && p[0]<=rect[2]+ANNOTATION_EPS
        && p[1]>=rect[1]-ANNOTATION_EPS && p[1]<=rect[3]+ANNOTATION_EPS;
    if inside(a)||inside(b) { return true; }
    let corners=[[rect[0],rect[1]],[rect[2],rect[1]],[rect[2],rect[3]],[rect[0],rect[3]]];
    (0..4).any(|i| segment_intersects_segment(a,b,corners[i],corners[(i+1)%4]))
}

fn dimension_geometry_segments(dimension:&super::PlannedDimension)->Vec<[[f64;2];2]> {
    if let Some(arc)=&dimension.angle_geometry {
        let mut segments=Vec::with_capacity(24);
        let mut previous=[arc.center_mm[0]+arc.radius_mm*arc.start_angle_rad.cos(),
            arc.center_mm[1]+arc.radius_mm*arc.start_angle_rad.sin()];
        for i in 1..=24 {
            let angle=arc.start_angle_rad+arc.sweep_rad*i as f64/24.0;
            let next=[arc.center_mm[0]+arc.radius_mm*angle.cos(),arc.center_mm[1]+arc.radius_mm*angle.sin()];
            segments.push([previous,next]); previous=next;
        }
        return segments;
    }
    let [a,b]=dimension.witness_points_mm;
    let midpoint=[(a[0]+b[0])*0.5,(a[1]+b[1])*0.5];
    let offset=[dimension.anchor_mm[0]-midpoint[0],dimension.anchor_mm[1]-midpoint[1]];
    let p0=[a[0]+offset[0],a[1]+offset[1]];
    let p1=[b[0]+offset[0],b[1]+offset[1]];
    vec![[a,p0],[b,p1],[p0,p1]]
}

/// Audit serialized GD&T placements against sheet limits, views, dimensions,
/// title block and reserved note band before rendering/release.
pub fn audit_gdt_annotations(
    spec: &DrawingSpec,
    plan: &DrawingPlan,
    gdt: &GdtIntent,
    placed: &PlannedGdtAnnotations,
) -> Vec<DrawingProblem> {
    let mut out = spec.validate_for_model_with_gdt(&plan.model_document_id, plan.model_revision, gdt);
    let mut ids = BTreeSet::new();
    let mut occupied: BTreeMap<u8, Vec<(String,[f64;4])>> = BTreeMap::new();
    for datum in &placed.datums {
        if !ids.insert(datum.datum_id.as_str()) {
            out.push(DrawingProblem::error(DrawingProblemCode::DuplicateIdentifier, Some(&datum.datum_id), "duplicate planned datum ID"));
        }
        let intent = gdt.datums.iter().find(|d| d.id == datum.datum_id && d.label == datum.label && d.view_id == datum.view_id);
        if intent.is_none() {
            out.push(DrawingProblem::error(DrawingProblemCode::InvalidGdtIntent, Some(&datum.datum_id), "planned datum has no matching authored datum symbol"));
        }
        let attachment = placed.attachments.iter().find(|a| a.item_id == datum.datum_id);
        if intent.map_or(true, |d| d.reference != datum.reference)
            || attachment.map_or(true, |a| a.view_id != datum.view_id || a.reference != datum.reference || a.anchor_mm != datum.anchor_mm) {
            out.push(DrawingProblem::error(DrawingProblemCode::InvalidGdtIntent, Some(&datum.datum_id), "planned datum no longer matches its exact OCCT attachment evidence"));
        }
        if !plan.views.iter().any(|v| v.view_id == datum.view_id && v.sheet_number == datum.sheet_number) {
            out.push(DrawingProblem::error(DrawingProblemCode::MissingView, Some(&datum.datum_id), "planned datum view/sheet placement does not match the drawing plan"));
        }
        if let Some(sheet) = plan.sheets.iter().find(|s| s.number == datum.sheet_number) {
            if datum.anchor_mm[0] < 10.0 || datum.anchor_mm[0] > sheet.width_mm-10.0
                || datum.anchor_mm[1] < 42.0 || datum.anchor_mm[1] > sheet.height_mm-10.0 {
                out.push(DrawingProblem::error(DrawingProblemCode::LayoutOverflow, Some(&datum.datum_id), "datum leader anchor is outside the printable sheet"));
            }
        }
        let [cx,cy] = datum.center_mm;
        let expected = [cx-3.0,cy-3.0,cx+3.0,cy+3.0];
        if datum.anchor_mm.iter().chain(datum.center_mm.iter()).any(|v| !v.is_finite())
            || datum.bounds_mm.iter().zip(expected).any(|(a,b)| (*a-b).abs()>1.0e-6) {
            out.push(DrawingProblem::error(DrawingProblemCode::LayoutOverflow, Some(&datum.datum_id), "planned datum symbol geometry is inconsistent or non-finite"));
        }
        occupied.entry(datum.sheet_number).or_default().push((datum.datum_id.clone(), datum.bounds_mm));
    }
    for frame in &placed.frames {
        if !ids.insert(frame.frame_id.as_str()) {
            out.push(DrawingProblem::error(DrawingProblemCode::DuplicateIdentifier, Some(&frame.frame_id), "duplicate planned feature-control-frame ID"));
        }
        let intent = gdt.frames.iter().find(|f| f.id == frame.frame_id && f.view_id == frame.view_id);
        if intent.is_none() {
            out.push(DrawingProblem::error(DrawingProblemCode::InvalidGdtIntent, Some(&frame.frame_id), "planned frame has no matching authored feature control frame"));
        }
        let attachment = placed.attachments.iter().find(|a| a.item_id == frame.frame_id);
        if intent.map_or(true, |f| f.controlled_feature != frame.reference)
            || attachment.map_or(true, |a| a.view_id != frame.view_id || a.reference != frame.reference || a.anchor_mm != frame.anchor_mm) {
            out.push(DrawingProblem::error(DrawingProblemCode::InvalidGdtIntent, Some(&frame.frame_id), "planned frame no longer matches its exact OCCT attachment evidence"));
        }
        if !plan.views.iter().any(|v| v.view_id == frame.view_id && v.sheet_number == frame.sheet_number) {
            out.push(DrawingProblem::error(DrawingProblemCode::MissingView, Some(&frame.frame_id), "planned frame view/sheet placement does not match the drawing plan"));
        }
        if let Some(sheet) = plan.sheets.iter().find(|s| s.number == frame.sheet_number) {
            if frame.anchor_mm[0] < 10.0 || frame.anchor_mm[0] > sheet.width_mm-10.0
                || frame.anchor_mm[1] < 42.0 || frame.anchor_mm[1] > sheet.height_mm-10.0 {
                out.push(DrawingProblem::error(DrawingProblemCode::LayoutOverflow, Some(&frame.frame_id), "feature-control-frame leader anchor is outside the printable sheet"));
            }
        }
        let expected_cells = intent.map(frame_cells).unwrap_or_default();
        let expected_width = expected_cells.iter().map(|cell| cell.chars().count() as f64*1.8+4.0).sum::<f64>();
        let expected = [frame.origin_mm[0],frame.origin_mm[1]-3.5,frame.origin_mm[0]+expected_width,frame.origin_mm[1]+3.5];
        if frame.anchor_mm.iter().chain(frame.origin_mm.iter()).any(|v| !v.is_finite())
            || frame.cells != expected_cells
            || frame.bounds_mm.iter().zip(expected).any(|(a,b)| (*a-b).abs()>1.0e-6) {
            out.push(DrawingProblem::error(DrawingProblemCode::LayoutOverflow, Some(&frame.frame_id), "planned feature-control-frame geometry/cells are inconsistent or non-finite"));
        }
        occupied.entry(frame.sheet_number).or_default().push((frame.frame_id.clone(), frame.bounds_mm));
    }
    let mut attachment_ids = BTreeSet::new();
    for attachment in &placed.attachments {
        if !attachment_ids.insert(attachment.item_id.as_str()) {
            out.push(DrawingProblem::error(DrawingProblemCode::DuplicateIdentifier, Some(&attachment.item_id), "duplicate serialized GD&T attachment ID"));
        }
        if !gdt.datums.iter().any(|d| d.id == attachment.item_id)
            && !gdt.frames.iter().any(|f| f.id == attachment.item_id) {
            out.push(DrawingProblem::error(DrawingProblemCode::InvalidGdtIntent, Some(&attachment.item_id), "serialized GD&T attachment has no authored datum/frame"));
        }
        if !attachment.anchor_mm.iter().all(|v| v.is_finite()) {
            out.push(DrawingProblem::error(DrawingProblemCode::LayoutOverflow, Some(&attachment.item_id), "serialized OCCT attachment anchor is non-finite"));
        }
    }
    if placed.attachments.len() != gdt.datums.len() + gdt.frames.len()
        || placed.datums.len() != gdt.datums.len() || placed.frames.len() != gdt.frames.len() {
        out.push(DrawingProblem::error(DrawingProblemCode::InvalidGdtIntent, Some(&spec.id), "planned GD&T annotation/attachment coverage differs from authored intent"));
    }
    for (sheet_number, items) in &occupied {
        let Some(sheet) = plan.sheets.iter().find(|s| s.number == *sheet_number) else {
            out.push(DrawingProblem::error(DrawingProblemCode::MissingView, Some(&spec.id), "GD&T annotation references a missing sheet"));
            continue;
        };
        let title_x = (sheet.width_mm-160.0).max(12.0);
        let reserved = [title_x,10.0,title_x+150.0,38.0];
        for (id, rect) in items {
            if rect.iter().any(|v| !v.is_finite()) || rect[0] < 10.0 || rect[1] < 42.0 || rect[2] > sheet.width_mm-10.0 || rect[3] > sheet.height_mm-10.0 {
                out.push(DrawingProblem::error(DrawingProblemCode::LayoutOverflow, Some(id), "GD&T annotation exceeds printable sheet bounds"));
            }
            if overlap(*rect,reserved) {
                out.push(DrawingProblem::error(DrawingProblemCode::AnnotationCollision, Some(id), "GD&T annotation collides with title block"));
            }
            for view in plan.views.iter().filter(|v| v.sheet_number == *sheet_number) {
                if overlap(*rect,view.bounds_mm) {
                    out.push(DrawingProblem::error(DrawingProblemCode::AnnotationCollision, Some(id), format!("GD&T annotation overlaps view '{}'",view.view_id)));
                }
            }
            for dimension in plan.dimensions.iter().filter(|d| d.sheet_number == *sheet_number) {
                let width = (dimension.formatted_text.chars().count().max(1) as f64*1.5).max(4.0);
                let label = [dimension.anchor_mm[0]-width/2.0,dimension.anchor_mm[1]-1.5,dimension.anchor_mm[0]+width/2.0,dimension.anchor_mm[1]+1.5];
                if overlap(*rect,label) {
                    out.push(DrawingProblem::error(DrawingProblemCode::AnnotationCollision, Some(id), format!("GD&T annotation overlaps dimension '{}'",dimension.dimension_id)));
                }
            }
            // Rectangles alone miss crossing leaders and extension lines. Check the
            // complete dimension geometry against the GD&T symbol/frame and leader.
            let gdt_leader = placed.datums.iter().find(|item| item.datum_id == *id)
                .map(|item| [item.anchor_mm,item.center_mm])
                .or_else(|| placed.frames.iter().find(|item| item.frame_id == *id)
                    .map(|item| [item.anchor_mm,item.origin_mm]));
            for dimension in plan.dimensions.iter().filter(|d| d.sheet_number == *sheet_number) {
                let width=(dimension.formatted_text.chars().count().max(1) as f64*1.5).max(4.0);
                let label=[dimension.anchor_mm[0]-width/2.0,dimension.anchor_mm[1]-1.5,
                    dimension.anchor_mm[0]+width/2.0,dimension.anchor_mm[1]+1.5];
                let geometry=dimension_geometry_segments(dimension);
                if geometry.iter().any(|segment| segment_intersects_rect(segment[0],segment[1],*rect)) {
                    out.push(DrawingProblem::error(DrawingProblemCode::AnnotationCollision,Some(id),
                        format!("GD&T annotation '{}' is crossed by dimension '{}' geometry",id,dimension.dimension_id)));
                }
                if let Some([leader_start,leader_end])=gdt_leader {
                    if segment_intersects_rect(leader_start,leader_end,label) {
                        out.push(DrawingProblem::error(DrawingProblemCode::AnnotationCollision,Some(id),
                            format!("GD&T leader '{}' crosses dimension '{}' text",id,dimension.dimension_id)));
                    }
                    if geometry.iter().any(|segment|
                        segment_intersects_segment(leader_start,leader_end,segment[0],segment[1])) {
                        out.push(DrawingProblem::error(DrawingProblemCode::AnnotationCollision,Some(id),
                            format!("GD&T leader '{}' crosses dimension '{}' lines",id,dimension.dimension_id)));
                    }
                }
            }
        }
        for i in 0..items.len() { for j in i+1..items.len() {
            if overlap(items[i].1,items[j].1) {
                out.push(DrawingProblem::error(DrawingProblemCode::AnnotationCollision, Some(&items[j].0), format!("GD&T annotation overlaps '{}'",items[i].0)));
            }
        }}
    }
    out
}


fn xml_escape(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
        .replace('"', "&quot;").replace('\'', "&apos;")
}

/// Render the audited GD&T overlay into an already-rendered sheet SVG.
/// Coordinates remain in sheet millimeters; text is escaped as XML.
pub fn write_gdt_svg_overlay(
    base_svg: &str,
    sheet: &super::PlannedSheet,
    placed: &PlannedGdtAnnotations,
) -> Result<String, String> {
    if !base_svg.ends_with("</svg>") {
        return Err("base SVG is missing its closing root element".into());
    }
    let mut out = base_svg[..base_svg.len()-6].to_owned();
    use std::fmt::Write as _;
    let h = sheet.height_mm;
    for datum in placed.datums.iter().filter(|item| item.sheet_number == sheet.number) {
        let [ax,ay] = datum.anchor_mm;
        let [cx,cy] = datum.center_mm;
        let _ = writeln!(out, "<g class=\"gdt-datum\" data-id=\"{}\"><path d=\"M {:.3} {:.3} L {:.3} {:.3}\" fill=\"none\" stroke=\"#111\" stroke-width=\"0.25\"/><circle cx=\"{:.3}\" cy=\"{:.3}\" r=\"3\" fill=\"white\" stroke=\"#111\" stroke-width=\"0.25\"/><text x=\"{:.3}\" y=\"{:.3}\" text-anchor=\"middle\" dominant-baseline=\"central\" font-family=\"sans-serif\" font-size=\"3\">{}</text></g>",
            xml_escape(&datum.datum_id), ax,h-ay,cx,h-cy,cx,h-cy,cx,h-cy,xml_escape(&datum.label));
    }
    for frame in placed.frames.iter().filter(|item| item.sheet_number == sheet.number) {
        let [x,y] = frame.origin_mm;
        let mut cursor=x;
        let _ = writeln!(out, "<g class=\"gdt-frame\" data-id=\"{}\" fill=\"white\" stroke=\"#111\" stroke-width=\"0.25\"><path d=\"M {:.3} {:.3} L {:.3} {:.3}\" fill=\"none\"/>",
            xml_escape(&frame.frame_id),frame.anchor_mm[0],h-frame.anchor_mm[1],x,h-y);
        for cell in &frame.cells {
            let width=cell.chars().count() as f64*1.8+4.0;
            let _=writeln!(out,"<rect x=\"{:.3}\" y=\"{:.3}\" width=\"{:.3}\" height=\"7\"/>",cursor,h-(y+3.5),width);
            let _=writeln!(out,"<text x=\"{:.3}\" y=\"{:.3}\" text-anchor=\"middle\" dominant-baseline=\"central\" stroke=\"none\" fill=\"#111\" font-family=\"sans-serif\" font-size=\"2.5\">{}</text>",cursor+width/2.0,h-y,xml_escape(cell));
            cursor+=width;
        }
        out.push_str("</g>\\n");
    }
    out.push_str("</svg>");
    Ok(out)
}

/// Full SVG export path with topology-resolved GD&T. The ordinary drawing
/// audit runs first, then GD&T receives its own independent collision audit.
pub fn write_sheet_svg_with_gdt(
    spec: &DrawingSpec,
    plan: &DrawingPlan,
    projections: &[super::projection::ProjectionResult],
    sheet_number: u8,
    options: super::svg::SvgExportOptions,
    gdt: &GdtIntent,
    placed: &PlannedGdtAnnotations,
) -> Result<String, String> {
    let findings = audit_gdt_annotations(spec,plan,gdt,placed);
    if !findings.is_empty() {
        return Err(format!("GD&T pre-export audit failed: {}",findings.iter().map(|p|p.message.as_str()).collect::<Vec<_>>().join("; ")));
    }
    let base = super::svg_sheet::write_sheet_svg(spec,plan,projections,sheet_number,options)?;
    let sheet = plan.sheets.iter().find(|sheet|sheet.number==sheet_number)
        .ok_or_else(||format!("sheet {} does not exist",sheet_number))?;
    write_gdt_svg_overlay(&base,sheet,placed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cad::{FeatureId,TopologyReferenceKind};
    use crate::drawing::{DrawingStandard,DrawingUnits,SheetPolicy,SheetSize,SheetOrientation,TitleBlock,ViewIntent,ViewKind,PlannedSheet,PlannedView};

    fn reference(name:&str)->TopologyReference {
        TopologyReference { source_feature:FeatureId::new("pad"), kind:TopologyReferenceKind::Face, persistent_name:name.into() }
    }
    fn fixture()->(DrawingSpec,DrawingPlan,GdtIntent,Vec<GdtAttachment>) {
        let spec=DrawingSpec {
            schema_version:1,id:"D-GDT".into(),model_document_id:"M-GDT".into(),model_revision:4,
            standard:DrawingStandard::Iso,units:DrawingUnits::Millimeter,sheet:SheetPolicy::default(),
            title_block:TitleBlock::default(),
            views:vec![ViewIntent{id:"front".into(),kind:ViewKind::Front,scale:None}],
            dimensions:vec![],notes:vec![],
        };
        let plan=DrawingPlan {
            drawing_id:"D-GDT".into(),model_document_id:"M-GDT".into(),model_revision:4,
            sheets:vec![PlannedSheet{number:1,size:SheetSize::A3,orientation:SheetOrientation::Landscape,width_mm:420.0,height_mm:297.0}],
            views:vec![PlannedView{view_id:"front".into(),sheet_number:1,center_mm:[75.0,75.0],bounds_mm:[50.0,50.0,100.0,100.0],scale:crate::drawing::DrawingScale::FULL_SIZE,basis:"OCCT HLR".into()}],
            dimensions:vec![],problems:vec![],
        };
        let gdt=GdtIntent {
            datums:vec![crate::drawing::gdt::DatumFeatureIntent{id:"datum-A".into(),label:"A".into(),view_id:"front".into(),reference:reference("face-A")}],
            frames:vec![crate::drawing::gdt::FeatureControlFrameIntent{id:"frame-1".into(),view_id:"front".into(),characteristic:GdtCharacteristic::Position,tolerance:0.1,zone:ToleranceZone::Diameter,material_condition:None,datums:vec![crate::drawing::gdt::DatumReferenceIntent{datum_label:"A".into(),modifier:None}],controlled_feature:reference("face-B")}],
        };
        let attachments=vec![
            GdtAttachment{item_id:"datum-A".into(),view_id:"front".into(),reference:reference("face-A"),anchor_mm:[120.0,120.0]},
            GdtAttachment{item_id:"frame-1".into(),view_id:"front".into(),reference:reference("face-B"),anchor_mm:[120.0,105.0]},
        ];
        (spec,plan,gdt,attachments)
    }

    #[test]
    fn plans_topology_matched_gdt_and_audits_sheet_clearance() {
        let (spec,plan,gdt,attachments)=fixture();
        let placed=plan_gdt_annotations(&spec,&plan,&gdt,&attachments).unwrap();
        assert_eq!(placed.datums.len(),1);
        assert_eq!(placed.frames.len(),1);
        assert!(audit_gdt_annotations(&spec,&plan,&gdt,&placed).is_empty());
        let svg=write_gdt_svg_overlay("<svg></svg>",&plan.sheets[0],&placed).unwrap();
        assert!(svg.contains("class=\"gdt-datum\""));
        assert!(svg.contains("class=\"gdt-frame\""));
        assert!(svg.contains(">⌖</text>"));
    }


    #[test]
    fn gdt_layout_is_deterministic_under_authored_item_reordering() {
        let (spec,plan,mut gdt,mut attachments)=fixture();
        gdt.datums.push(crate::drawing::gdt::DatumFeatureIntent {
            id:"datum-B".into(),label:"B".into(),view_id:"front".into(),reference:reference("face-C"),
        });
        attachments.push(GdtAttachment {
            item_id:"datum-B".into(),view_id:"front".into(),reference:reference("face-C"),anchor_mm:[145.0,120.0],
        });
        let original=plan_gdt_annotations(&spec,&plan,&gdt,&attachments).unwrap();
        gdt.datums.reverse();
        gdt.frames.reverse();
        attachments.reverse();
        let reordered=plan_gdt_annotations(&spec,&plan,&gdt,&attachments).unwrap();
        assert_eq!(original,reordered);
        assert_eq!(reordered.datums[0].datum_id,"datum-A");
        assert_eq!(reordered.datums[1].datum_id,"datum-B");
    }

    #[test]
    fn refuses_unresolved_or_mismatched_occt_attachment() {
        let (spec,plan,gdt,mut attachments)=fixture();
        attachments[0].reference=reference("different-face");
        assert!(plan_gdt_annotations(&spec,&plan,&gdt,&attachments).unwrap_err().contains("does not match"));
        attachments[0].reference=reference("face-A");
        attachments.pop();
        assert!(plan_gdt_annotations(&spec,&plan,&gdt,&attachments).unwrap_err().contains("no OCCT-projected attachment"));
    }

    #[test]
    fn independent_audit_rejects_annotation_overlap_with_view() {
        let (spec,plan,gdt,attachments)=fixture();
        let mut placed=plan_gdt_annotations(&spec,&plan,&gdt,&attachments).unwrap();
        placed.datums[0].bounds_mm=[60.0,60.0,66.0,66.0];
        assert!(audit_gdt_annotations(&spec,&plan,&gdt,&placed).iter()
            .any(|problem|problem.code==DrawingProblemCode::AnnotationCollision));
    }

    #[test]
    fn native_pdf_and_dxf_export_include_gdt_without_rasterization() {
        use crate::drawing::projection::{Curve2,CurveRole,CurveVisibility,Point2,Point3,ProjectedCurve,ProjectionFrame,ProjectionResult};
        let (spec,plan,gdt,attachments)=fixture();
        let placed=plan_gdt_annotations(&spec,&plan,&gdt,&attachments).unwrap();
        let projection=ProjectionResult {
            schema_version:1,model_document_id:"M-GDT".into(),model_revision:4,view_id:"front".into(),
            frame:ProjectionFrame{
                origin:Point3{x:0.0,y:0.0,z:0.0},right:Point3{x:1.0,y:0.0,z:0.0},
                up:Point3{x:0.0,y:1.0,z:0.0},direction:Point3{x:0.0,y:0.0,z:1.0},
            },tolerance:1.0e-6,
            curves:vec![ProjectedCurve{id:"edge-1".into(),visibility:CurveVisibility::Visible,role:CurveRole::SharpEdge,
                geometry:Curve2::Line{start:Point2{x:-20.0,y:-10.0},end:Point2{x:20.0,y:10.0}},source_edges:Vec::new()}],
        };
        let projections=[projection];
        let pdf=crate::drawing::pdf::write_drawing_pdf_with_gdt(
            &spec,&plan,&projections,crate::drawing::pdf::PdfExportOptions::default(),&gdt,&placed
        ).unwrap();
        let pdf_text=String::from_utf8_lossy(&pdf);
        assert!(pdf_text.contains("POS"));
        assert!(pdf_text.contains("DIA0.100"));
        assert!(pdf_text.contains("BT /F1"));
        let dxf=crate::drawing::dxf::write_sheet_dxf_with_gdt(&spec,&plan,&projections,1,&gdt,&placed).unwrap();
        assert!(dxf.contains("GDT"));
        assert!(dxf.contains("POS"));
        assert!(dxf.contains("DIA0.100"));
        let batch=crate::drawing::dxf::write_drawing_dxf_sheets_with_gdt(&spec,&plan,&projections,&gdt,&placed).unwrap();
        assert_eq!(batch.len(),1);
        assert_eq!(batch[0].0,1);
        assert!(dxf.contains("0\nCIRCLE\n"));
        assert!(dxf.ends_with("0\nEOF\n"));
    }


    #[test]
    fn audit_rejects_dimension_extension_line_crossing_gdt_symbol() {
        use crate::cad::{FeatureId,TopologyReference,TopologyReferenceKind};
        use crate::drawing::{DimensionIntent,DimensionKind,PlacementPreference,PlannedDimension};
        let (mut spec,mut plan,gdt,attachments)=fixture();
        spec.dimensions.push(DimensionIntent {
            id:"width".into(),view_id:"front".into(),kind:DimensionKind::Linear,
            references:vec![
                TopologyReference{source_feature:FeatureId::new("pad"),kind:TopologyReferenceKind::Vertex,persistent_name:"v-a".into()},
                TopologyReference{source_feature:FeatureId::new("pad"),kind:TopologyReferenceKind::Vertex,persistent_name:"v-b".into()},
            ],
            placement:PlacementPreference::Automatic,prefix:None,suffix:None,
        });
        plan.dimensions.push(PlannedDimension {
            dimension_id:"width".into(),view_id:"front".into(),sheet_number:1,
            value_mm:20.0,formatted_text:"20.00 mm".into(),anchor_mm:[141.0,130.0],
            witness_points_mm:[[132.0,120.0],[150.0,120.0]],angle_geometry:None,
            kind:DimensionKind::Linear,basis:"OCCT exact vertex distance".into(),
        });
        let placed=plan_gdt_annotations(&spec,&plan,&gdt,&attachments).unwrap();
        let findings=audit_gdt_annotations(&spec,&plan,&gdt,&placed);
        assert!(findings.iter().any(|problem|
            problem.code==DrawingProblemCode::AnnotationCollision
                && problem.message.contains("dimension 'width' geometry")));
    }

    #[test]
    fn full_gdt_svg_export_runs_both_drawing_and_gdt_audits() {
        use crate::drawing::projection::{Curve2,CurveRole,CurveVisibility,Point2,Point3,ProjectedCurve,ProjectionFrame,ProjectionResult};
        let (spec,plan,gdt,attachments)=fixture();
        let placed=plan_gdt_annotations(&spec,&plan,&gdt,&attachments).unwrap();
        let projection=ProjectionResult {
            schema_version:1,model_document_id:"M-GDT".into(),model_revision:4,view_id:"front".into(),
            frame:ProjectionFrame{
                origin:Point3{x:0.0,y:0.0,z:0.0},right:Point3{x:1.0,y:0.0,z:0.0},
                up:Point3{x:0.0,y:1.0,z:0.0},direction:Point3{x:0.0,y:0.0,z:1.0},
            },
            tolerance:1.0e-6,
            curves:vec![ProjectedCurve{
                id:"edge-1".into(),visibility:CurveVisibility::Visible,role:CurveRole::SharpEdge,
                geometry:Curve2::Line{start:Point2{x:-20.0,y:-10.0},end:Point2{x:20.0,y:10.0}},
                source_edges:Vec::new(),
            }],
        };
        let svg=write_sheet_svg_with_gdt(&spec,&plan,&[projection],1,super::super::svg::SvgExportOptions::default(),&gdt,&placed).unwrap();
        assert!(svg.contains("class=\"gdt-datum\""));
        assert!(svg.contains("class=\"gdt-frame\""));
        assert!(svg.ends_with("</svg>"));
    }

}

/// Export every sheet with the same validated GD&T overlay. Any sheet failure
/// aborts the batch rather than returning a partial drawing set.
pub fn write_drawing_svg_sheets_with_gdt(
    spec: &DrawingSpec,
    plan: &DrawingPlan,
    projections: &[super::projection::ProjectionResult],
    options: super::svg::SvgExportOptions,
    gdt: &GdtIntent,
    placed: &PlannedGdtAnnotations,
) -> Result<Vec<(u8,String)>,String> {
    let mut sheets=plan.sheets.iter().collect::<Vec<_>>();
    sheets.sort_by_key(|sheet|sheet.number);
    let mut outputs=Vec::with_capacity(sheets.len());
    for sheet in sheets {
        outputs.push((sheet.number,write_sheet_svg_with_gdt(spec,plan,projections,sheet.number,options,gdt,placed)?));
    }
    if outputs.is_empty() { return Err("drawing plan contains no sheets".into()); }
    Ok(outputs)
}

