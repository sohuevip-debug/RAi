//! Minimal DXF R2013 writer for exact engineering-drawing projections.
//!
//! Curves are emitted as native DXF LINE/CIRCLE/ARC/ELLIPSE/SPLINE entities.
//! NURBS control nets, weights and expanded knot vectors are retained; no
//! tessellation or polyline conversion is performed.
use std::fmt::Write as _;

use super::projection::{Curve2, CurveRole, CurveVisibility, ProjectionResult};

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
    pair(&mut out, 70, 4);
    for (name, color, ltype) in [
        ("VISIBLE", 7, "CONTINUOUS"),
        ("HIDDEN", 8, "HIDDEN"),
        ("SILHOUETTE", 7, "CONTINUOUS"),
        ("SECTION", 3, "CONTINUOUS"),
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
