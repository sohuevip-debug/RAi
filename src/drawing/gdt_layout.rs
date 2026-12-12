//! OCCT-resolved GD&T attachment layout and independent sheet audit.
use std::collections::{BTreeMap, BTreeSet};
use serde::{Deserialize, Serialize};
use crate::cad::TopologyReference;
use super::{DrawingPlan, DrawingProblem, DrawingProblemCode, DrawingSpec, ProblemSeverity};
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
    pub anchor_mm: [f64; 2],
    pub center_mm: [f64; 2],
    pub bounds_mm: [f64; 4],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedFeatureControlFrame {
    pub frame_id: String,
    pub view_id: String,
    pub sheet_number: u8,
    pub anchor_mm: [f64; 2],
    pub origin_mm: [f64; 2],
    pub cells: Vec<String>,
    pub bounds_mm: [f64; 4],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PlannedGdtAnnotations {
    pub datums: Vec<PlannedDatumSymbol>,
    pub frames: Vec<PlannedFeatureControlFrame>,
}

fn characteristic_code(value: GdtCharacteristic) -> &'static str {
    match value {
        GdtCharacteristic::Straightness => "STR",
        GdtCharacteristic::Flatness => "FLT",
        GdtCharacteristic::Circularity => "CIR",
        GdtCharacteristic::Cylindricity => "CYL",
        GdtCharacteristic::ProfileOfLine => "PROF-L",
        GdtCharacteristic::ProfileOfSurface => "PROF-S",
        GdtCharacteristic::Parallelism => "PAR",
        GdtCharacteristic::Perpendicularity => "PER",
        GdtCharacteristic::Angularity => "ANG",
        GdtCharacteristic::Position => "POS",
        GdtCharacteristic::Concentricity => "CON",
        GdtCharacteristic::Symmetry => "SYM",
        GdtCharacteristic::CircularRunout => "RUN",
        GdtCharacteristic::TotalRunout => "TRUN",
    }
}

fn modifier_text(value: Option<DatumModifier>) -> &'static str {
    match value {
        Some(DatumModifier::MaximumMaterial) => "(M)",
        Some(DatumModifier::LeastMaterial) => "(L)",
        Some(DatumModifier::RegardlessOfMaterial) => "(R)",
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
    let mut by_id = BTreeMap::new();
    for attachment in attachments {
        if attachment.item_id.trim().is_empty() || by_id.insert(attachment.item_id.as_str(), attachment).is_some() {
            return Err(format!("GD&T attachment ID '{}' is empty or duplicated", attachment.item_id));
        }
    }
    let mut output = PlannedGdtAnnotations::default();
    let mut required = BTreeSet::new();
    for datum in &gdt.datums {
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
            sheet_number: view.sheet_number, anchor_mm: attachment.anchor_mm, center_mm: center,
            bounds_mm: [center[0]-3.0, center[1]-3.0, center[0]+3.0, center[1]+3.0],
        });
    }
    for frame in &gdt.frames {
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
            anchor_mm: attachment.anchor_mm, origin_mm: origin, cells,
            bounds_mm: [origin[0], origin[1]-3.5, origin[0]+width, origin[1]+3.5],
        });
    }
    if by_id.keys().any(|id| !required.contains(id)) {
        return Err("GD&T attachment set contains an item with no matching authored datum/frame".into());
    }
    Ok(output)
}

fn overlap(a: [f64;4], b: [f64;4]) -> bool {
    a[0] < b[2]-1.0e-6 && b[0] < a[2]-1.0e-6 && a[1] < b[3]-1.0e-6 && b[1] < a[3]-1.0e-6
}

/// Audit serialized GD&T placements against sheet limits, views, dimensions,
/// title block and reserved note band before rendering/release.
pub fn audit_gdt_annotations(
    spec: &DrawingSpec,
    plan: &DrawingPlan,
    gdt: &GdtIntent,
    placed: &PlannedGdtAnnotations,
) -> Vec<DrawingProblem> {
    let mut out = Vec::new();
    let known = spec.views.iter().map(|v| v.id.clone()).collect::<BTreeSet<_>>();
    for problem in gdt.validate(&known) {
        out.push(DrawingProblem::error(DrawingProblemCode::InvalidGdtIntent, Some(&problem.item_id), problem.message));
    }
    let mut ids = BTreeSet::new();
    let mut occupied: BTreeMap<u8, Vec<(String,[f64;4])>> = BTreeMap::new();
    for datum in &placed.datums {
        if !ids.insert(datum.datum_id.as_str()) {
            out.push(DrawingProblem::error(DrawingProblemCode::DuplicateIdentifier, Some(&datum.datum_id), "duplicate planned datum ID"));
        }
        if !gdt.datums.iter().any(|d| d.id == datum.datum_id && d.label == datum.label && d.view_id == datum.view_id) {
            out.push(DrawingProblem::error(DrawingProblemCode::InvalidGdtIntent, Some(&datum.datum_id), "planned datum has no matching authored datum symbol"));
        }
        occupied.entry(datum.sheet_number).or_default().push((datum.datum_id.clone(), datum.bounds_mm));
    }
    for frame in &placed.frames {
        if !ids.insert(frame.frame_id.as_str()) {
            out.push(DrawingProblem::error(DrawingProblemCode::DuplicateIdentifier, Some(&frame.frame_id), "duplicate planned feature-control-frame ID"));
        }
        if !gdt.frames.iter().any(|f| f.id == frame.frame_id && f.view_id == frame.view_id) {
            out.push(DrawingProblem::error(DrawingProblemCode::InvalidGdtIntent, Some(&frame.frame_id), "planned frame has no matching authored feature control frame"));
        }
        occupied.entry(frame.sheet_number).or_default().push((frame.frame_id.clone(), frame.bounds_mm));
    }
    if placed.datums.len() != gdt.datums.len() || placed.frames.len() != gdt.frames.len() {
        out.push(DrawingProblem::error(DrawingProblemCode::InvalidGdtIntent, Some(&spec.id), "planned GD&T annotation coverage differs from authored intent"));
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
