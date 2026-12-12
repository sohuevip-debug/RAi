//! Minimal DXF R2013 writer for exact engineering-drawing projections.
//!
//! Curves are emitted as native DXF LINE/CIRCLE/ARC/ELLIPSE/SPLINE entities.
//! NURBS control nets, weights and expanded knot vectors are retained; no
//! tessellation or polyline conversion is performed.
use std::fmt::Write as _;

use super::projection::{Curve2, CurveRole, CurveVisibility, ProjectionResult};

fn gdt_cell_ascii(value:&str)->String{
    value.replace("S⌀","SDIA").replace("⌀","DIA")
        .replace("⏤","STR").replace("⏥","FLAT").replace("○","CIRC")
        .replace("⌭","CYL").replace("⌒","PROF-L").replace("⌓","PROF-S")
        .replace("∥","PAR").replace("⟂","PERP").replace("∠","ANG")
        .replace("⌖","POS").replace("◎","CONC").replace("≡","SYM")
        .replace("↗↗","TRUN").replace("↗","RUN")
}
fn pair(out: &mut String, code: i32, value: impl std::fmt::Display) {
    let _ = writeln!(out, "{code}\n{value}");
}

fn layer(curve: &super::projection::ProjectedCurve) -> &'static str {
    if curve.visibility == CurveVisibility::Hidden {
        "HIDDEN"
    } else if curve.visibility == CurveVisibility::Section || curve.role == CurveRole::SectionBoundary {
        "SECTION"
    } else if curve.role == CurveRole::Silhouette {
        "SILHOUETTE"
    } else {
        "VISIBLE"
    }
}

fn entity_header(out: &mut String, kind: &str, layer: &str) {
    pair(out, 0, kind);
    pair(out, 100, "AcDbEntity");
    pair(out, 8, layer);
}

fn point(out: &mut String, x_code: i32, y_code: i32, z_code: i32, x: f64, y: f64) {
    pair(out, x_code, format!("{x:.12}"));
    pair(out, y_code, format!("{y:.12}"));
    pair(out, z_code, "0.0");
}

fn write_curve(out: &mut String, curve: &super::projection::ProjectedCurve) -> Result<(), String> {
    let layer = layer(curve);
    match &curve.geometry {
        Curve2::Line { start, end } => {
            entity_header(out, "LINE", layer);
            pair(out, 100, "AcDbLine");
            point(out, 10, 20, 30, start.x, start.y);
            point(out, 11, 21, 31, end.x, end.y);
        }
        Curve2::Circle { center, radius } => {
            entity_header(out, "CIRCLE", layer);
            pair(out, 100, "AcDbCircle");
            point(out, 10, 20, 30, center.x, center.y);
            pair(out, 40, format!("{radius:.12}"));
        }
        Curve2::CircularArc { center, radius, start_angle, end_angle, clockwise } => {
            entity_header(out, "ARC", layer);
            pair(out, 100, "AcDbCircle");
            point(out, 10, 20, 30, center.x, center.y);
            pair(out, 40, format!("{radius:.12}"));
            pair(out, 100, "AcDbArc");
            let (start, end) = if *clockwise { (*end_angle, *start_angle) } else { (*start_angle, *end_angle) };
            pair(out, 50, format!("{:.12}", start.to_degrees()));
            pair(out, 51, format!("{:.12}", end.to_degrees()));
        }
        Curve2::Ellipse { center, major_axis, major_radius, minor_radius } => {
            entity_header(out, "ELLIPSE", layer);
            pair(out, 100, "AcDbEllipse");
            point(out, 10, 20, 30, center.x, center.y);
            pair(out, 11, format!("{:.12}", major_axis.x * major_radius));
            pair(out, 21, format!("{:.12}", major_axis.y * major_radius));
            pair(out, 31, "0.0");
            pair(out, 40, format!("{:.12}", minor_radius / major_radius));
            pair(out, 41, "0.0");
            pair(out, 42, format!("{:.12}", std::f64::consts::TAU));
        }
        Curve2::Nurbs { degree, rational, periodic, reversed, poles, weights, knots, multiplicities, .. } => {
            if *periodic {
                return Err(format!("curve '{}' uses a periodic NURBS basis that is not yet representable as a standards-safe DXF SPLINE", curve.id));
            }
            if knots.len() != multiplicities.len() || poles.len() < 2 {
                return Err(format!("curve '{}' has an incomplete NURBS basis", curve.id));
            }
            let knot_count: usize = multiplicities.iter().map(|value| *value as usize).sum();
            if knot_count != poles.len() + *degree as usize + 1 {
                return Err(format!("curve '{}' has an inconsistent expanded knot count", curve.id));
            }
            if *rational && weights.len() != poles.len() {
                return Err(format!("curve '{}' has an inconsistent rational weight count", curve.id));
            }
            let mut ordered_poles = poles.clone();
            let mut ordered_weights = weights.clone();
            let mut ordered_knots = Vec::with_capacity(knot_count);
            for (knot, multiplicity) in knots.iter().zip(multiplicities) {
                for _ in 0..*multiplicity { ordered_knots.push(*knot); }
            }
            if *reversed {
                ordered_poles.reverse();
                ordered_weights.reverse();
                let sum = ordered_knots.first().copied().unwrap_or(0.0)
                    + ordered_knots.last().copied().unwrap_or(0.0);
                ordered_knots = ordered_knots.into_iter().rev().map(|value| sum - value).collect();
            }
            entity_header(out, "SPLINE", layer);
            pair(out, 100, "AcDbSpline");
            let mut flags = 8; // planar spline in the drawing XY plane
            if *rational { flags |= 4; }
            if *periodic { flags |= 1 | 2; }
            pair(out, 70, flags);
            pair(out, 71, degree);
            pair(out, 72, ordered_knots.len());
            pair(out, 73, ordered_poles.len());
            pair(out, 74, 0);
            pair(out, 42, "1.0e-9");
            pair(out, 43, "1.0e-9");
            pair(out, 44, "1.0e-9");
            for knot in ordered_knots { pair(out, 40, format!("{knot:.12}")); }
            if *rational {
                for weight in ordered_weights { pair(out, 41, format!("{weight:.12}")); }
            }
            for pole in ordered_poles {
                point(out, 10, 20, 30, pole.x, pole.y);
            }
        }
    }
    Ok(())
}

/// Export a validated projection as an ASCII DXF R2013 document.
pub fn write_projection_dxf(projection: &ProjectionResult) -> Result<String, String> {
    let errors = projection.validate_for_model(
        &projection.model_document_id,
        projection.model_revision,
        &projection.view_id,
    );
    if !errors.is_empty() {
        return Err(format!("cannot export invalid projection: {}", errors.join("; ")));
    }

    let mut out = String::new();
    pair(&mut out, 0, "SECTION");
    pair(&mut out, 2, "HEADER");
    pair(&mut out, 9, "$ACADVER");
    pair(&mut out, 1, "AC1027");
    pair(&mut out, 9, "$INSBASE");
    pair(&mut out, 10, "0.0");
    pair(&mut out, 20, "0.0");
    pair(&mut out, 30, "0.0");
    pair(&mut out, 0, "ENDSEC");

    pair(&mut out, 0, "SECTION");
    pair(&mut out, 2, "TABLES");
    pair(&mut out, 0, "TABLE");
    pair(&mut out, 2, "LTYPE");
    pair(&mut out, 70, 2);
    pair(&mut out, 0, "LTYPE");
    pair(&mut out, 100, "AcDbSymbolTableRecord");
    pair(&mut out, 100, "AcDbLinetypeTableRecord");
    pair(&mut out, 2, "CONTINUOUS");
    pair(&mut out, 70, 0);
    pair(&mut out, 3, "Solid line");
    pair(&mut out, 72, 65);
    pair(&mut out, 73, 0);
    pair(&mut out, 40, "0.0");
    pair(&mut out, 0, "LTYPE");
    pair(&mut out, 100, "AcDbSymbolTableRecord");
    pair(&mut out, 100, "AcDbLinetypeTableRecord");
    pair(&mut out, 2, "HIDDEN");
    pair(&mut out, 70, 0);
    pair(&mut out, 3, "Hidden __ __");
    pair(&mut out, 72, 65);
    pair(&mut out, 73, 2);
    pair(&mut out, 40, "0.75");
    pair(&mut out, 49, "0.5");
    pair(&mut out, 74, 0);
    pair(&mut out, 49, "-0.25");
    pair(&mut out, 74, 0);
    pair(&mut out, 0, "ENDTAB");

    pair(&mut out, 0, "TABLE");
    pair(&mut out, 2, "LAYER");
    pair(&mut out, 70, 6);
    for (name, color, ltype) in [
        ("VISIBLE", 7, "CONTINUOUS"),
        ("HIDDEN", 8, "HIDDEN"),
        ("SILHOUETTE", 7, "CONTINUOUS"),
        ("SECTION", 3, "CONTINUOUS"),
        ("DIMENSIONS", 2, "CONTINUOUS"),
        ("GDT", 4, "CONTINUOUS"),
    ] {
        pair(&mut out, 0, "LAYER");
        pair(&mut out, 100, "AcDbSymbolTableRecord");
        pair(&mut out, 100, "AcDbLayerTableRecord");
        pair(&mut out, 2, name);
        pair(&mut out, 70, 0);
        pair(&mut out, 62, color);
        pair(&mut out, 6, ltype);
    }
    pair(&mut out, 0, "ENDTAB");
    pair(&mut out, 0, "ENDSEC");

    pair(&mut out, 0, "SECTION");
    pair(&mut out, 2, "ENTITIES");
    for curve in &projection.curves { write_curve(&mut out, curve)?; }
    pair(&mut out, 0, "ENDSEC");
    pair(&mut out, 0, "EOF");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drawing::projection::{Point2, Point3, ProjectedCurve, ProjectionFrame};

    fn projection(geometry: Curve2) -> ProjectionResult {
        ProjectionResult {
            schema_version: 1,
            model_document_id: "part-1".into(),
            model_revision: 3,
            view_id: "front".into(),
            frame: ProjectionFrame {
                origin: Point3 { x: 0.0, y: 0.0, z: 0.0 },
                right: Point3 { x: 1.0, y: 0.0, z: 0.0 },
                up: Point3 { x: 0.0, y: 1.0, z: 0.0 },
                direction: Point3 { x: 0.0, y: 0.0, z: 1.0 },
            },
            tolerance: 1.0e-6,
            curves: vec![ProjectedCurve {
                id: "curve-1".into(),
                visibility: CurveVisibility::Visible,
                role: CurveRole::SharpEdge,
                geometry,
                source_edges: Vec::new(),
            }],
        }
    }

    #[test]
    fn exports_exact_nurbs_as_native_dxf_spline() {
        let projection = projection(Curve2::Nurbs {
            degree: 1, rational: false, periodic: false, reversed: false,
            first: 0.0, last: 1.0,
            poles: vec![Point2 { x: 0.0, y: 0.0 }, Point2 { x: 10.0, y: 5.0 }],
            weights: vec![], knots: vec![0.0, 1.0], multiplicities: vec![2, 2],
        });
        let dxf = write_projection_dxf(&projection).unwrap();
        assert!(dxf.contains("AC1027"));
        assert!(dxf.contains("SPLINE"));
        assert!(dxf.contains("VISIBLE"));
        assert!(dxf.contains("10.000000000000"));
        assert!(dxf.ends_with("0\nEOF\n"));
    }

    #[test]
    fn rejects_periodic_nurbs_instead_of_emitting_invalid_dxf() {
        let projection = projection(Curve2::Nurbs {
            degree: 2, rational: true, periodic: true, reversed: false,
            first: 0.0, last: 1.0,
            poles: vec![
                Point2 { x: 0.0, y: 0.0 },
                Point2 { x: 1.0, y: 0.0 },
                Point2 { x: 1.0, y: 1.0 },
            ],
            weights: vec![1.0, 1.0, 1.0],
            knots: vec![0.0, 1.0],
            multiplicities: vec![2, 1],
        });
        assert!(write_projection_dxf(&projection).is_err());
    }

    #[test]
    fn rejects_invalid_projection_before_export() {
        let mut projection = projection(Curve2::Line {
            start: Point2 { x: 1.0, y: 1.0 },
            end: Point2 { x: 1.0, y: 1.0 },
        });
        assert!(write_projection_dxf(&projection).is_err());
        projection.curves.clear();
        assert!(write_projection_dxf(&projection).is_ok());
    }
}


/// Export one planned drawing sheet with multiple placed exact OCCT views.
/// Geometry is transformed analytically into sheet coordinates; NURBS remain
/// native SPLINE entities. Unsupported annotations fail explicitly rather than
/// being silently omitted.
pub fn write_sheet_dxf(
    spec: &super::DrawingSpec,
    plan: &super::DrawingPlan,
    projections: &[ProjectionResult],
    sheet_number: u8,
) -> Result<String, String> {
    if spec.model_document_id != plan.model_document_id
        || spec.model_revision != plan.model_revision
        || spec.id != plan.drawing_id {
        return Err("drawing specification and layout plan do not share the same identity/revision".into());
    }
    if !plan.is_complete() {
        return Err("cannot export an incomplete drawing layout".into());
    }
    let sheet = plan.sheets.iter().find(|sheet| sheet.number == sheet_number)
        .ok_or_else(|| format!("drawing sheet {sheet_number} does not exist"))?;
    for planned in plan.dimensions.iter().filter(|dimension| dimension.sheet_number == sheet_number) {
        let intent = spec.dimensions.iter().find(|intent| intent.id == planned.dimension_id)
            .ok_or_else(|| format!("planned dimension '{}' has no matching drawing intent", planned.dimension_id))?;
        let placed_view = plan.views.iter().find(|view| view.view_id == planned.view_id)
            .ok_or_else(|| format!("dimension '{}' references an unplaced view", planned.dimension_id))?;
        if intent.view_id != planned.view_id || intent.kind != planned.kind
            || placed_view.sheet_number != planned.sheet_number {
            return Err(format!("planned dimension '{}' does not match its drawing intent/view placement", planned.dimension_id));
        }
    }
    for intent in &spec.dimensions {
        if !plan.dimensions.iter().any(|planned| planned.dimension_id == intent.id) {
            return Err(format!("drawing dimension '{}' has not been resolved from OCCT topology", intent.id));
        }
    }

    let mut curves = Vec::new();
    let mut labels = Vec::new();
    let mut tolerance = None;
    let mut frame = None;
    for placement in plan.views.iter().filter(|view| view.sheet_number == sheet_number) {
        let projection = projections.iter().find(|projection| projection.view_id == placement.view_id)
            .ok_or_else(|| format!("missing exact projection for view '{}'", placement.view_id))?;
        let errors = projection.validate_for_model(
            &spec.model_document_id, spec.model_revision, &placement.view_id,
        );
        if !errors.is_empty() {
            return Err(format!("view '{}' has an invalid or stale projection: {}", placement.view_id, errors.join("; ")));
        }
        let bounds = projection_curve_bounds(projection)
            .ok_or_else(|| format!("view '{}' has no drawable geometry", placement.view_id))?;
        let source_center = [(bounds[0] + bounds[2]) * 0.5, (bounds[1] + bounds[3]) * 0.5];
        let scale = placement.scale.factor();
        let target_center = placement.center_mm;
        let map_point = |point: super::projection::Point2| super::projection::Point2 {
            x: (point.x - source_center[0]) * scale + target_center[0],
            y: (point.y - source_center[1]) * scale + target_center[1],
        };
        for source in &projection.curves {
            let mut curve = source.clone();
            curve.id = format!("{}::{}", placement.view_id, source.id);
            curve.geometry = match &source.geometry {
                Curve2::Line { start, end } => Curve2::Line { start: map_point(*start), end: map_point(*end) },
                Curve2::Circle { center, radius } => Curve2::Circle { center: map_point(*center), radius: radius * scale },
                Curve2::CircularArc { center, radius, start_angle, end_angle, clockwise } =>
                    Curve2::CircularArc { center: map_point(*center), radius: radius * scale,
                        start_angle: *start_angle, end_angle: *end_angle, clockwise: *clockwise },
                Curve2::Ellipse { center, major_axis, major_radius, minor_radius } =>
                    Curve2::Ellipse { center: map_point(*center), major_axis: *major_axis,
                        major_radius: major_radius * scale, minor_radius: minor_radius * scale },
                Curve2::Nurbs { degree, rational, periodic, reversed, first, last, poles, weights, knots, multiplicities } =>
                    Curve2::Nurbs { degree: *degree, rational: *rational, periodic: *periodic,
                        reversed: *reversed, first: *first, last: *last,
                        poles: poles.iter().copied().map(map_point).collect(), weights: weights.clone(),
                        knots: knots.clone(), multiplicities: multiplicities.clone() },
            };
            curve.geometry.validate().map_err(|error|
                format!("transformed curve '{}' is invalid: {error}", curve.id))?;
            curves.push(curve);
        }
        labels.push((placement.view_id.clone(), placement.bounds_mm, placement.scale));
        tolerance = Some(tolerance.map_or(projection.tolerance, |value: f64| value.min(projection.tolerance)));
        frame = Some(projection.frame);
    }

    let frame = frame.ok_or_else(|| format!("sheet {sheet_number} contains no placed views"))?;
    let combined = ProjectionResult {
        schema_version: 1,
        model_document_id: spec.model_document_id.clone(),
        model_revision: spec.model_revision,
        view_id: format!("sheet-{sheet_number}"),
        frame,
        tolerance: tolerance.unwrap_or(1.0e-6),
        curves,
    };
    let mut output = write_projection_dxf(&combined)?;

    let mut annotations = String::new();
    for (index, dimension) in plan.dimensions.iter()
        .filter(|dimension| dimension.sheet_number == sheet_number).enumerate() {
        if dimension.kind == super::DimensionKind::Angle && dimension.angle_geometry.is_none() {
            return Err(format!("angle dimension '{}' has no resolved arc geometry", dimension.dimension_id));
        }
        if (dimension.kind == super::DimensionKind::Angle) != dimension.angle_geometry.is_some() {
            return Err(format!("dimension '{}' has inconsistent angular geometry", dimension.dimension_id));
        }
        if !matches!(dimension.kind, super::DimensionKind::Linear | super::DimensionKind::Coordinate | super::DimensionKind::Radius | super::DimensionKind::Diameter | super::DimensionKind::HoleCallout | super::DimensionKind::Angle) {
            return Err(format!("dimension '{}' has no supported DXF dimension entity mapping", dimension.dimension_id));
        }
        let [first, second] = dimension.witness_points_mm;
        let dx = second[0] - first[0];
        let dy = second[1] - first[1];
        let rotation = dy.atan2(dx).to_degrees();
        pair(&mut annotations, 0, "DIMENSION");
        pair(&mut annotations, 100, "AcDbEntity");
        pair(&mut annotations, 8, "DIMENSIONS");
        pair(&mut annotations, 100, "AcDbDimension");
        pair(&mut annotations, 2, format!("*D{}", index + 1));
        let dimension_type = match dimension.kind {
            super::DimensionKind::Linear => 1,
            super::DimensionKind::Coordinate => 6,
            super::DimensionKind::Diameter | super::DimensionKind::HoleCallout => 3,
            super::DimensionKind::Radius => 4,
            super::DimensionKind::Angle => 2,
            _ => unreachable!("dimension kinds were filtered above"),
        };
        pair(&mut annotations, 70, dimension_type | 32);
        let dxf_label = dimension.formatted_text.replace("⌀", "%%c").replace("°", "%%d").replace("−", "-").replace("×", "x");
        pair(&mut annotations, 1, dxf_label);
        pair(&mut annotations, 3, "STANDARD");
        point(&mut annotations, 11, 21, 31, dimension.anchor_mm[0], dimension.anchor_mm[1]);
        match dimension.kind {
            super::DimensionKind::Angle => {
                let arc = dimension.angle_geometry.as_ref().ok_or_else(||format!("angle dimension '{}' has no arc geometry",dimension.dimension_id))?;
                let start=arc.start_angle_rad;
                let end=start+arc.sweep_rad;
                let arc_point=[
                    arc.center_mm[0]+arc.radius_mm*((start+end)*0.5).cos(),
                    arc.center_mm[1]+arc.radius_mm*((start+end)*0.5).sin(),
                ];
                point(&mut annotations,10,20,30,arc_point[0],arc_point[1]);
                pair(&mut annotations,100,"AcDb2LineAngularDimension");
                point(&mut annotations,13,23,33,first[0],first[1]);
                point(&mut annotations,14,24,34,arc.center_mm[0],arc.center_mm[1]);
                point(&mut annotations,15,25,35,second[0],second[1]);
                point(&mut annotations,16,26,36,arc.center_mm[0],arc.center_mm[1]);
            }
            super::DimensionKind::Coordinate => {
                point(&mut annotations, 10, 20, 30, 0.0, 0.0);
                pair(&mut annotations, 100, "AcDbOrdinateDimension");
                point(&mut annotations, 13, 23, 33, second[0], second[1]);
                point(&mut annotations, 14, 24, 34, dimension.anchor_mm[0], dimension.anchor_mm[1]);
                pair(&mut annotations, 71, 0); // X ordinate
            }
            super::DimensionKind::Linear => {
                point(&mut annotations, 10, 20, 30, dimension.anchor_mm[0], dimension.anchor_mm[1]);
                pair(&mut annotations, 100, "AcDbAlignedDimension");
                point(&mut annotations, 13, 23, 33, first[0], first[1]);
                point(&mut annotations, 14, 24, 34, second[0], second[1]);
                pair(&mut annotations, 50, format!("{rotation:.12}"));
            }
            super::DimensionKind::Radius => {
                // For radial dimensions, group 10 is the circle center and
                // group 15 is the chord point on the circumference.
                point(&mut annotations, 10, 20, 30, first[0], first[1]);
                point(&mut annotations, 15, 25, 35, second[0], second[1]);
                pair(&mut annotations, 100, "AcDbRadialDimension");
                pair(&mut annotations, 40, format!("{:.12}", (dimension.anchor_mm[0]-second[0]).hypot(dimension.anchor_mm[1]-second[1])));
            }
            super::DimensionKind::Diameter | super::DimensionKind::HoleCallout => {
                // Group 10 is the opposite diameter endpoint; group 15 is
                // the first endpoint on the circle.
                point(&mut annotations, 10, 20, 30, first[0], first[1]);
                point(&mut annotations, 15, 25, 35, second[0], second[1]);
                pair(&mut annotations, 100, "AcDbDiametricDimension");
                pair(&mut annotations, 40, format!("{:.12}", (dimension.anchor_mm[0]-second[0]).hypot(dimension.anchor_mm[1]-second[1])));
            }
            _ => unreachable!("dimension kinds were filtered above"),
        }
    }
    // ISO-style printable frame, with a reserved lower-right title-block zone.
    let left = 10.0;
    let bottom = 10.0;
    let right = sheet.width_mm - 10.0;
    let top = sheet.height_mm - 10.0;
    for (a, b) in [
        ([left,bottom],[right,bottom]), ([right,bottom],[right,top]),
        ([right,top],[left,top]), ([left,top],[left,bottom]),
    ] {
        entity_header(&mut annotations, "LINE", "VISIBLE");
        pair(&mut annotations, 100, "AcDbLine");
        point(&mut annotations, 10, 20, 30, a[0], a[1]);
        point(&mut annotations, 11, 21, 31, b[0], b[1]);
    }

    let title_x = (sheet.width_mm - 160.0).max(12.0);
    let title_y = 10.0;
    let title_right = title_x + 150.0;
    let title_top = title_y + 28.0;
    for (a,b) in [
        ([title_x,title_y],[title_right,title_y]), ([title_right,title_y],[title_right,title_top]),
        ([title_right,title_top],[title_x,title_top]), ([title_x,title_top],[title_x,title_y]),
        ([title_x,title_y+7.0],[title_right,title_y+7.0]),
        ([title_x,title_y+14.0],[title_right,title_y+14.0]),
        ([title_x,title_y+21.0],[title_right,title_y+21.0]),
    ] {
        entity_header(&mut annotations, "LINE", "VISIBLE");
        pair(&mut annotations, 100, "AcDbLine");
        point(&mut annotations, 10, 20, 30, a[0], a[1]);
        point(&mut annotations, 11, 21, 31, b[0], b[1]);
    }
    let title_rows = [
        format!("DRAWING {}   REV {}   SHEET {}/{}", spec.title_block.drawing_number, spec.title_block.revision, sheet_number, plan.sheets.len()),
        spec.title_block.title.clone(),
        format!("MATERIAL {}", spec.title_block.material),
        format!("DRAWN BY {}   CHECKED BY {}", spec.title_block.drawn_by, spec.title_block.checked_by),
    ];
    for (row, text) in title_rows.iter().enumerate() {
        if text.trim().is_empty() { continue; }
        pair(&mut annotations, 0, "TEXT");
        pair(&mut annotations, 100, "AcDbEntity");
        pair(&mut annotations, 8, "VISIBLE");
        pair(&mut annotations, 100, "AcDbText");
        point(&mut annotations, 10, 20, 30, title_x+2.0, title_y+2.0+row as f64*7.0);
        pair(&mut annotations, 40, "2.5");
        pair(&mut annotations, 1, text);
        pair(&mut annotations, 50, "0.0");
    }

    // Notes are emitted, never silently discarded. General notes appear on each
    // sheet; view-specific notes follow the sheet containing their view.
    let mut note_y = 14.0;
    for note in &spec.notes {
        if let Some(view_id) = &note.view_id {
            let note_view = plan.views.iter().find(|view| &view.view_id == view_id)
                .ok_or_else(|| format!("note '{}' references an unplaced view '{}'", note.id, view_id))?;
            if note_view.sheet_number != sheet_number { continue; }
        }
        let rendered_note = format!("NOTE {}: {}", note.id, note.text);
        let estimated_width = rendered_note.chars().count() as f64 * 1.6;
        if estimated_width > title_x - 24.0 || note_y > title_top {
            return Err(format!("notes do not fit in the reserved note area on sheet {sheet_number}; refusing to clip note '{}'", note.id));
        }
        pair(&mut annotations, 0, "TEXT");
        pair(&mut annotations, 100, "AcDbEntity");
        pair(&mut annotations, 8, "VISIBLE");
        pair(&mut annotations, 100, "AcDbText");
        point(&mut annotations, 10, 20, 30, 12.0, note_y);
        pair(&mut annotations, 40, "2.5");
        pair(&mut annotations, 1, rendered_note);
        pair(&mut annotations, 50, "0.0");
        note_y += 4.5;
    }

    for (view_id, bounds, scale) in labels {
        pair(&mut annotations, 0, "TEXT");
        pair(&mut annotations, 100, "AcDbEntity");
        pair(&mut annotations, 8, "VISIBLE");
        pair(&mut annotations, 100, "AcDbText");
        point(&mut annotations, 10, 20, 30, bounds[0], bounds[3] + 3.0);
        pair(&mut annotations, 40, "2.5");
        let scale_label = if scale.numerator == 1 {
            format!("1:{}", scale.denominator)
        } else {
            format!("{}:{}", scale.numerator, scale.denominator)
        };
        pair(&mut annotations, 1, format!("{view_id}  {scale_label}"));
        pair(&mut annotations, 50, "0.0");
    }
    let marker = "0\\nENDSEC\\n0\\nEOF\\n";
    let position = output.rfind(marker).ok_or_else(|| "generated DXF has no ENTITIES section terminator".to_string())?;
    output.insert_str(position, &annotations);
    Ok(output)
}


/// Export a full sheet with native DXF GD&T entities on the dedicated GDT layer.
pub fn write_sheet_dxf_with_gdt(
    spec:&super::DrawingSpec,plan:&super::DrawingPlan,projections:&[ProjectionResult],
    sheet_number:u8,gdt:&super::gdt::GdtIntent,placed:&super::gdt_layout::PlannedGdtAnnotations
)->Result<String,String>{
    let findings=super::gdt_layout::audit_gdt_annotations(spec,plan,gdt,placed);
    if !findings.is_empty(){
        return Err(format!("GD&T DXF audit failed: {}",findings.iter().map(|p|p.message.as_str()).collect::<Vec<_>>().join("; ")));
    }
    let mut output=write_sheet_dxf(spec,plan,projections,sheet_number)?;
    let mut entities=String::new();
    for datum in placed.datums.iter().filter(|item|item.sheet_number==sheet_number){
        entity_header(&mut entities,"LINE","GDT");
        pair(&mut entities,100,"AcDbLine");
        point(&mut entities,10,20,30,datum.anchor_mm[0],datum.anchor_mm[1]);
        point(&mut entities,11,21,31,datum.center_mm[0],datum.center_mm[1]);
        entity_header(&mut entities,"CIRCLE","GDT");
        pair(&mut entities,100,"AcDbCircle");
        point(&mut entities,10,20,30,datum.center_mm[0],datum.center_mm[1]);
        pair(&mut entities,40,"3.0");
        entity_header(&mut entities,"TEXT","GDT");
        pair(&mut entities,100,"AcDbText");
        point(&mut entities,10,20,30,datum.center_mm[0]-1.0,datum.center_mm[1]-0.9);
        pair(&mut entities,40,"2.5");
        pair(&mut entities,1,&datum.label);
        pair(&mut entities,50,"0.0");
    }
    for frame in placed.frames.iter().filter(|item|item.sheet_number==sheet_number){
        entity_header(&mut entities,"LINE","GDT");
        pair(&mut entities,100,"AcDbLine");
        point(&mut entities,10,20,30,frame.anchor_mm[0],frame.anchor_mm[1]);
        point(&mut entities,11,21,31,frame.origin_mm[0],frame.origin_mm[1]);
        let mut x=frame.origin_mm[0];
        for cell in &frame.cells{
            let width=cell.chars().count() as f64*1.8+4.0;
            let x0=x;let x1=x+width;let y0=frame.origin_mm[1]-3.5;let y1=frame.origin_mm[1]+3.5;
            for (a,b) in [
                ([x0,y0],[x1,y0]),([x1,y0],[x1,y1]),([x1,y1],[x0,y1]),([x0,y1],[x0,y0])
            ]{
                entity_header(&mut entities,"LINE","GDT");
                pair(&mut entities,100,"AcDbLine");
                point(&mut entities,10,20,30,a[0],a[1]);
                point(&mut entities,11,21,31,b[0],b[1]);
            }
            let label=gdt_cell_ascii(cell);
            entity_header(&mut entities,"TEXT","GDT");
            pair(&mut entities,100,"AcDbText");
            point(&mut entities,10,20,30,x+1.0,frame.origin_mm[1]-0.9);
            pair(&mut entities,40,"2.2");
            pair(&mut entities,1,&label);
            pair(&mut entities,50,"0.0");
            x=x1;
        }
    }
    let marker="0\nENDSEC\n0\nEOF\n";
    let position=output.rfind(marker).ok_or_else(||"generated DXF has no ENTITIES section terminator".to_string())?;
    output.insert_str(position,&entities);
    Ok(output)
}


/// Export every planned sheet as native DXF with the same audited GD&T evidence.
/// The batch is all-or-nothing: a failure on any sheet returns no partial set.
pub fn write_drawing_dxf_sheets_with_gdt(
    spec:&super::DrawingSpec,plan:&super::DrawingPlan,projections:&[ProjectionResult],
    gdt:&super::gdt::GdtIntent,placed:&super::gdt_layout::PlannedGdtAnnotations
)->Result<Vec<(u8,String)>,String>{
    let mut sheets=plan.sheets.iter().collect::<Vec<_>>();
    sheets.sort_by_key(|sheet|sheet.number);
    if sheets.is_empty(){return Err("drawing plan contains no sheets".into());}
    let mut output=Vec::with_capacity(sheets.len());
    for sheet in sheets{
        output.push((sheet.number,write_sheet_dxf_with_gdt(spec,plan,projections,sheet.number,gdt,placed)?));
    }
    Ok(output)
}

fn projection_curve_bounds(projection: &ProjectionResult) -> Option<[f64; 4]> {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut include = |x: f64, y: f64| {
        min_x = min_x.min(x); min_y = min_y.min(y);
        max_x = max_x.max(x); max_y = max_y.max(y);
    };
    for curve in &projection.curves {
        match &curve.geometry {
            Curve2::Line { start, end } => { include(start.x, start.y); include(end.x, end.y); }
            Curve2::Circle { center, radius } | Curve2::CircularArc { center, radius, .. } => {
                include(center.x - radius, center.y - radius);
                include(center.x + radius, center.y + radius);
            }
            Curve2::Ellipse { center, major_axis, major_radius, minor_radius } => {
                let ux = major_axis.x * major_radius; let uy = major_axis.y * major_radius;
                let vx = -major_axis.y * minor_radius; let vy = major_axis.x * minor_radius;
                let rx = (ux * ux + vx * vx).sqrt(); let ry = (uy * uy + vy * vy).sqrt();
                include(center.x - rx, center.y - ry); include(center.x + rx, center.y + ry);
            }
            Curve2::Nurbs { poles, .. } => for pole in poles { include(pole.x, pole.y); },
        }
    }
    if min_x.is_finite() && min_y.is_finite() && max_x.is_finite() && max_y.is_finite() {
        Some([min_x, min_y, max_x, max_y])
    } else { None }
}


#[cfg(test)]
mod sheet_export_tests {
    use super::*;
    use crate::drawing::{
        plan_projection_layout, DrawingSpec, DrawingStandard, DrawingUnits, SheetPolicy,
        TitleBlock, ViewIntent, ViewKind,
    };
    use crate::drawing::projection::{Point2, Point3, ProjectedCurve, ProjectionFrame};

    #[test]
    fn exports_placed_view_geometry_and_title_block_in_one_sheet() {
        let spec = DrawingSpec {
            schema_version: 1,
            id: "drawing-sheet-01".into(),
            model_document_id: "part-01".into(),
            model_revision: 12,
            standard: DrawingStandard::Iso,
            units: DrawingUnits::Millimeter,
            sheet: SheetPolicy::default(),
            title_block: TitleBlock {
                drawing_number: "D-001".into(),
                title: "Mounting bracket".into(),
                revision: "B".into(),
                material: "S355".into(),
                ..TitleBlock::default()
            },
            views: vec![ViewIntent { id: "front".into(), kind: ViewKind::Front, scale: None }],
            dimensions: Vec::new(),
            notes: Vec::new(),
        };
        let projection = ProjectionResult {
            schema_version: 1,
            model_document_id: "part-01".into(),
            model_revision: 12,
            view_id: "front".into(),
            frame: ProjectionFrame {
                origin: Point3 { x: 0.0, y: 0.0, z: 0.0 },
                right: Point3 { x: 1.0, y: 0.0, z: 0.0 },
                up: Point3 { x: 0.0, y: 1.0, z: 0.0 },
                direction: Point3 { x: 0.0, y: 0.0, z: 1.0 },
            },
            tolerance: 1.0e-6,
            curves: vec![ProjectedCurve {
                id: "edge-1".into(),
                visibility: CurveVisibility::Visible,
                role: CurveRole::SharpEdge,
                geometry: Curve2::Line {
                    start: Point2 { x: -20.0, y: -10.0 },
                    end: Point2 { x: 20.0, y: 10.0 },
                },
                source_edges: Vec::new(),
            }],
        };
        let plan = plan_projection_layout(&spec, &[projection.clone()]);
        assert!(plan.is_complete(), "{:?}", plan.problems);
        let dxf = write_sheet_dxf(&spec, &plan, &[projection], 1).unwrap();
        assert!(dxf.contains("0\nLINE\n"));
        assert!(dxf.contains("front  1:1"));
        assert!(dxf.contains("DRAWING D-001"));
        assert!(dxf.contains("Mounting bracket"));
        assert!(dxf.ends_with("0\nEOF\n"));
    }

    #[test]
    fn exports_resolved_linear_dimension_as_native_dxf_entity() {
        use crate::cad::{FeatureId, TopologyReference, TopologyReferenceKind};
        use crate::drawing::{DimensionIntent, DimensionKind, PlacementPreference, PlannedDimension};
        let spec = DrawingSpec {
            schema_version: 1,
            id: "drawing-dim-01".into(),
            model_document_id: "part-01".into(),
            model_revision: 12,
            standard: DrawingStandard::Iso,
            units: DrawingUnits::Millimeter,
            sheet: SheetPolicy::default(),
            title_block: TitleBlock::default(),
            views: vec![ViewIntent { id: "front".into(), kind: ViewKind::Front, scale: None }],
            dimensions: vec![DimensionIntent {
                id: "overall-width".into(), view_id: "front".into(), kind: DimensionKind::Linear,
                references: vec![
                    TopologyReference { source_feature: FeatureId::new("pad"), kind: TopologyReferenceKind::Vertex, persistent_name: "v-a".into() },
                    TopologyReference { source_feature: FeatureId::new("pad"), kind: TopologyReferenceKind::Vertex, persistent_name: "v-b".into() },
                ],
                placement: PlacementPreference::Automatic, prefix: None, suffix: None,
            }],
            notes: Vec::new(),
        };
        let projection = ProjectionResult {
            schema_version: 1, model_document_id: "part-01".into(), model_revision: 12,
            view_id: "front".into(),
            frame: ProjectionFrame {
                origin: Point3 { x: 0.0,y: 0.0,z: 0.0 },
                right: Point3 { x: 1.0,y: 0.0,z: 0.0 },
                up: Point3 { x: 0.0,y: 1.0,z: 0.0 },
                direction: Point3 { x: 0.0,y: 0.0,z: 1.0 },
            },
            tolerance: 1.0e-6,
            curves: vec![ProjectedCurve {
                id: "edge-1".into(), visibility: CurveVisibility::Visible, role: CurveRole::SharpEdge,
                geometry: Curve2::Line { start: Point2 { x: -20.0,y: -10.0 }, end: Point2 { x: 20.0,y: 10.0 } },
                source_edges: Vec::new(),
            }],
        };
        let mut plan = plan_projection_layout(&spec, &[projection.clone()]);
        // This test isolates the DXF serializer; production plans are populated by
        // plan_projection_layout_with_cache after unique OCCT vertex resolution.
        plan.problems.clear();
        plan.dimensions.push(PlannedDimension {
            dimension_id: "overall-width".into(), view_id: "front".into(), sheet_number: 1,
            value_mm: 40.0, formatted_text: "40.00 mm".into(), anchor_mm: [50.0, 30.0],
            witness_points_mm: [[30.0,40.0],[70.0,40.0]], angle_geometry: None, kind: DimensionKind::Linear,
            basis: "test exact vertex distance".into(),
        });
        let dxf = write_sheet_dxf(&spec, &plan, &[projection], 1).unwrap();
        assert!(dxf.contains("0\nDIMENSION\n"));
        assert!(dxf.contains("DIMENSIONS"));
        assert!(dxf.contains("40.00 mm"));
        assert!(dxf.contains("13\n30.000000000000"));
        assert!(dxf.contains("14\n70.000000000000"));
    }

    #[test]
    fn exports_native_angular_dimension_entity() {
        use crate::cad::{FeatureId,TopologyReference,TopologyReferenceKind};
        use crate::drawing::{DimensionIntent,DimensionKind,PlacementPreference,PlannedAngleGeometry,PlannedDimension};
        let mut spec=DrawingSpec{
            schema_version:1,id:"drawing-angle".into(),model_document_id:"part-01".into(),model_revision:12,
            standard:DrawingStandard::Iso,units:DrawingUnits::Millimeter,sheet:SheetPolicy::default(),
            title_block:TitleBlock::default(),views:vec![ViewIntent{id:"front".into(),kind:ViewKind::Front,scale:None}],
            dimensions:vec![DimensionIntent{id:"included-angle".into(),view_id:"front".into(),kind:DimensionKind::Angle,
                references:vec![
                    TopologyReference{source_feature:FeatureId::new("pad"),kind:TopologyReferenceKind::Edge,persistent_name:"edge-a".into()},
                    TopologyReference{source_feature:FeatureId::new("pad"),kind:TopologyReferenceKind::Edge,persistent_name:"edge-b".into()},
                ],placement:PlacementPreference::Automatic,prefix:None,suffix:None}],
            notes:Vec::new(),
        };
        let projection=ProjectionResult{
            schema_version:1,model_document_id:"part-01".into(),model_revision:12,view_id:"front".into(),
            frame:ProjectionFrame{origin:Point3{x:0.0,y:0.0,z:0.0},right:Point3{x:1.0,y:0.0,z:0.0},up:Point3{x:0.0,y:1.0,z:0.0},direction:Point3{x:0.0,y:0.0,z:1.0}},
            tolerance:1e-6,curves:vec![ProjectedCurve{id:"edge-1".into(),visibility:CurveVisibility::Visible,role:CurveRole::SharpEdge,
                geometry:Curve2::Line{start:Point2{x:-20.0,y:-10.0},end:Point2{x:20.0,y:10.0}},source_edges:Vec::new()}],
        };
        let mut plan=plan_projection_layout(&spec,&[projection.clone()]);
        plan.problems.clear();
        plan.dimensions.push(PlannedDimension{
            dimension_id:"included-angle".into(),view_id:"front".into(),sheet_number:1,value_mm:90.0,
            formatted_text:"90.00°".into(),anchor_mm:[58.0,63.0],witness_points_mm:[[58.0,50.0],[50.0,58.0]],
            angle_geometry:Some(PlannedAngleGeometry{center_mm:[50.0,50.0],start_angle_rad:0.0,sweep_rad:std::f64::consts::FRAC_PI_2,radius_mm:8.0}),
            kind:DimensionKind::Angle,basis:"exact OCCT edge tangents".into(),
        });
        let dxf=write_sheet_dxf(&spec,&plan,&[projection],1).unwrap();
        assert!(dxf.contains("AcDb2LineAngularDimension"));
        assert!(dxf.contains("70\n34\n"));
        assert!(dxf.contains("90.00%%d"));
    }

}
