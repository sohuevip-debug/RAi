//! Exact, revision-bound dimension resolution from RAi topology references.
//!
//! Only dimensions whose referenced OCCT topology resolves uniquely are planned.
//! No measurements are inferred from screen pixels, tessellated meshes, or stale IDs.
use super::{
    plan_projection_layout, DimensionKind, DrawingPlan, DrawingProblem, DrawingProblemCode,
    DrawingSpec, PlannedDimension, ProblemSeverity,
};
use super::projection::{Point2, Point3, ProjectionResult};
use crate::cad::{
    resolve_vertex_reference, FeatureOutputCache, TopologyReferenceKind,
};

fn issue(code: DrawingProblemCode, item: &str, message: impl Into<String>) -> DrawingProblem {
    DrawingProblem {
        code,
        severity: ProblemSeverity::Error,
        item_id: Some(item.to_owned()),
        message: message.into(),
    }
}

fn map_to_sheet(point: Point2, projection: &ProjectionResult, view: &super::PlannedView) -> [f64; 2] {
    let (min_x, min_y, max_x, max_y) = (
        projection.curves.iter().map(|curve| match &curve.geometry {
            super::projection::Curve2::Line { start, end } => [start.x.min(end.x), start.y.min(end.y), start.x.max(end.x), start.y.max(end.y)],
            super::projection::Curve2::Circle { center, radius } | super::projection::Curve2::CircularArc { center, radius, .. } =>
                [center.x-radius, center.y-radius, center.x+radius, center.y+radius],
            super::projection::Curve2::Ellipse { center, major_axis, major_radius, minor_radius } => {
                let ux=major_axis.x*major_radius; let uy=major_axis.y*major_radius;
                let vx=-major_axis.y*minor_radius; let vy=major_axis.x*minor_radius;
                let rx=(ux*ux+vx*vx).sqrt(); let ry=(uy*uy+vy*vy).sqrt();
                [center.x-rx,center.y-ry,center.x+rx,center.y+ry]
            }
            super::projection::Curve2::Nurbs { poles, .. } => {
                let minx=poles.iter().map(|p|p.x).fold(f64::INFINITY,f64::min);
                let miny=poles.iter().map(|p|p.y).fold(f64::INFINITY,f64::min);
                let maxx=poles.iter().map(|p|p.x).fold(f64::NEG_INFINITY,f64::max);
                let maxy=poles.iter().map(|p|p.y).fold(f64::NEG_INFINITY,f64::max);
                [minx,miny,maxx,maxy]
            }
        }).fold([f64::INFINITY,f64::INFINITY,f64::NEG_INFINITY,f64::NEG_INFINITY], |a,b|
            [a[0].min(b[0]),a[1].min(b[1]),a[2].max(b[2]),a[3].max(b[3])]),
    );
    let _ = (min_x, min_y, max_x, max_y);
    let source_center = [
        (projection.curves.iter().map(|curve| match &curve.geometry {
            super::projection::Curve2::Line { start, end } => (start.x.min(end.x), start.y.min(end.y), start.x.max(end.x), start.y.max(end.y)),
            super::projection::Curve2::Circle { center, radius } | super::projection::Curve2::CircularArc { center, radius, .. } => (center.x-radius,center.y-radius,center.x+radius,center.y+radius),
            super::projection::Curve2::Ellipse { center, major_axis, major_radius, minor_radius } => {
                let rx=((major_axis.x*major_radius).powi(2)+(major_axis.y*minor_radius).powi(2)).sqrt();
                let ry=((major_axis.y*major_radius).powi(2)+(major_axis.x*minor_radius).powi(2)).sqrt();
                (center.x-rx,center.y-ry,center.x+rx,center.y+ry)
            }
            super::projection::Curve2::Nurbs { poles, .. } => (
                poles.iter().map(|p|p.x).fold(f64::INFINITY,f64::min),
                poles.iter().map(|p|p.y).fold(f64::INFINITY,f64::min),
                poles.iter().map(|p|p.x).fold(f64::NEG_INFINITY,f64::max),
                poles.iter().map(|p|p.y).fold(f64::NEG_INFINITY,f64::max)),
        }).map(|b| (b.0+b.2)*0.5).fold(f64::INFINITY,f64::min),
        (projection.curves.iter().map(|curve| match &curve.geometry {
            super::projection::Curve2::Line { start, end } => (start.y.min(end.y),start.y.max(end.y)),
            super::projection::Curve2::Circle { center, radius } | super::projection::Curve2::CircularArc { center, radius, .. } => (center.y-radius,center.y+radius),
            super::projection::Curve2::Ellipse { center, major_axis, major_radius, minor_radius } => {
                let ry=((major_axis.y*major_radius).powi(2)+(major_axis.x*minor_radius).powi(2)).sqrt();
                (center.y-ry,center.y+ry)
            }
            super::projection::Curve2::Nurbs { poles, .. } => (
                poles.iter().map(|p|p.y).fold(f64::INFINITY,f64::min),
                poles.iter().map(|p|p.y).fold(f64::NEG_INFINITY,f64::max)),
        }).map(|b| (b.0+b.1)*0.5).fold(f64::INFINITY,f64::min)),
    ];
    let scale = view.scale.factor();
    [
        (point.x-source_center[0])*scale + view.center_mm[0],
        (point.y-source_center[1])*scale + view.center_mm[1],
    ]
}

fn format_length(value_mm: f64, spec: &DrawingSpec, prefix: Option<&str>, suffix: Option<&str>) -> String {
    let (value, unit) = match spec.units {
        super::DrawingUnits::Millimeter => (value_mm, " mm"),
        super::DrawingUnits::Inch => (value_mm / 25.4, " in"),
    };
    format!("{}{}{:.2}{}{}", prefix.unwrap_or(""), if value < 0.0 { "−" } else { "" },
        value.abs(), suffix.unwrap_or(unit), "")
}

fn outward_anchor(a: [f64;2], b: [f64;2], view: &super::PlannedView) -> [f64;2] {
    let dx=b[0]-a[0]; let dy=b[1]-a[1];
    let length=(dx*dx+dy*dy).sqrt().max(1.0e-12);
    let normal=[-dy/length,dx/length];
    let midpoint=[(a[0]+b[0])*0.5,(a[1]+b[1])*0.5];
    let center=[(view.bounds_mm[0]+view.bounds_mm[2])*0.5,(view.bounds_mm[1]+view.bounds_mm[3])*0.5];
    let plus=[midpoint[0]+normal[0]*8.0,midpoint[1]+normal[1]*8.0];
    let minus=[midpoint[0]-normal[0]*8.0,midpoint[1]-normal[1]*8.0];
    let dp=(plus[0]-center[0]).powi(2)+(plus[1]-center[1]).powi(2);
    let dm=(minus[0]-center[0]).powi(2)+(minus[1]-center[1]).powi(2);
    if dp>=dm { plus } else { minus }
}

/// Resolve dimensions using the live OCCT outputs retained by the native evaluator.
/// Linear dimensions require two unique vertices; coordinate dimensions require one.
/// Unsupported analytic dimension kinds remain explicit errors until their OCCT
/// analytic-curve/surface descriptors are available.
pub fn plan_projection_layout_with_cache(
    spec: &DrawingSpec,
    projections: &[ProjectionResult],
    cache: &FeatureOutputCache,
) -> DrawingPlan {
    let mut plan = plan_projection_layout(spec, projections);
    let dimension_ids: std::collections::BTreeSet<&str> =
        spec.dimensions.iter().map(|dimension| dimension.id.as_str()).collect();
    plan.problems.retain(|problem| !(
        problem.code == DrawingProblemCode::UnresolvedTopologyReference
            && problem.item_id.as_deref().is_some_and(|id| dimension_ids.contains(id))
    ));

    for intent in &spec.dimensions {
        let Some(view) = plan.views.iter().find(|view| view.view_id == intent.view_id) else {
            plan.problems.push(issue(DrawingProblemCode::MissingView, &intent.id,
                "Dimension cannot be placed because its view has no successful sheet placement."));
            continue;
        };
        let Some(projection) = projections.iter().find(|projection| projection.view_id == intent.view_id) else {
            plan.problems.push(issue(DrawingProblemCode::MissingView, &intent.id,
                "Dimension view has no exact OCCT projection."));
            continue;
        };

        let resolved = intent.references.iter().map(|reference| {
            if reference.kind != TopologyReferenceKind::Vertex {
                return Err("this dimension implementation currently requires vertex topology references".to_owned());
            }
            let solid = cache.get_solid(&reference.source_feature)
                .ok_or_else(|| format!("source feature '{}' has no current OCCT solid output", reference.source_feature.0))?;
            resolve_vertex_reference(&reference.source_feature, solid, reference)
                .map(|vertex| vertex.point())
                .map_err(|error| error.to_string())
        }).collect::<Result<Vec<_>,_>>();

        let points = match resolved {
            Ok(points) => points,
            Err(message) => {
                plan.problems.push(issue(DrawingProblemCode::UnresolvedTopologyReference, &intent.id, message));
                continue;
            }
        };

        let (value_mm, witness_model, basis) = match intent.kind {
            DimensionKind::Linear if points.len() == 2 => {
                let value = points[0].distance(points[1]);
                (value, [points[0], points[1]], "OCCT unique vertex references; 3D Euclidean distance")
            }
            DimensionKind::Coordinate if points.len() == 1 => {
                let local = projection.frame.project(Point3 { x: points[0].x, y: points[0].y, z: points[0].z });
                let local = match local {
                    Ok(point) => point,
                    Err(error) => {
                        plan.problems.push(issue(DrawingProblemCode::UnsupportedProjection, &intent.id, error));
                        continue;
                    }
                };
                let origin = Point3 { x: projection.frame.origin.x, y: projection.frame.origin.y, z: projection.frame.origin.z };
                let origin_local = projection.frame.project(origin).unwrap_or(Point2 { x: 0.0, y: 0.0 });
                let _ = origin_local;
                let value = local.x;
                let p0 = cadrum::DVec3::new(projection.frame.origin.x, projection.frame.origin.y, projection.frame.origin.z);
                let p1 = p0
                    + cadrum::DVec3::new(projection.frame.right.x, projection.frame.right.y, projection.frame.right.z) * value;
                (value, [p0, p1], "OCCT unique vertex reference; signed ordinate along view horizontal axis")
            }
            DimensionKind::Linear => {
                plan.problems.push(issue(DrawingProblemCode::InvalidReferenceCount, &intent.id,
                    "Linear dimension requires exactly two vertex references."));
                continue;
            }
            DimensionKind::Coordinate => {
                plan.problems.push(issue(DrawingProblemCode::InvalidReferenceCount, &intent.id,
                    "Coordinate dimension requires exactly one vertex reference."));
                continue;
            }
            _ => {
                plan.problems.push(issue(DrawingProblemCode::UnresolvedTopologyReference, &intent.id,
                    format!("{:?} dimension requires exact analytic OCCT curve/surface support not yet exposed by cadrum.", intent.kind)));
                continue;
            }
        };

        if !value_mm.is_finite() || value_mm.abs() <= 1.0e-12 {
            plan.problems.push(issue(DrawingProblemCode::UnsupportedProjection, &intent.id,
                "Resolved dimension value is zero or non-finite."));
            continue;
        }
        let model_to_view = |point: cadrum::DVec3| projection.frame.project(Point3 { x: point.x, y: point.y, z: point.z })
            .map_err(str::to_owned);
        let view_points = match (model_to_view(witness_model[0]), model_to_view(witness_model[1])) {
            (Ok(a),Ok(b)) => [a,b],
            (Err(error),_)|(_,Err(error)) => {
                plan.problems.push(issue(DrawingProblemCode::UnsupportedProjection, &intent.id, error));
                continue;
            }
        };
        let sheet_points = [
            map_to_sheet(view_points[0], projection, view),
            map_to_sheet(view_points[1], projection, view),
        ];
        let anchor = outward_anchor(sheet_points[0], sheet_points[1], view);
        plan.dimensions.push(PlannedDimension {
            dimension_id: intent.id.clone(),
            view_id: intent.view_id.clone(),
            sheet_number: view.sheet_number,
            value_mm,
            formatted_text: format_length(value_mm, spec, intent.prefix.as_deref(), intent.suffix.as_deref()),
            anchor_mm: anchor,
            witness_points_mm: sheet_points,
            kind: intent.kind,
            basis: format!("{basis}; model {} revision {}", spec.model_document_id, spec.model_revision),
        });
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn length_formatting_respects_drawing_units_and_prefix_suffix() {
        let mut spec = DrawingSpec {
            schema_version: 1, id: "d".into(), model_document_id: "m".into(), model_revision: 1,
            standard: super::super::DrawingStandard::Iso, units: super::super::DrawingUnits::Millimeter,
            sheet: super::super::SheetPolicy::default(), title_block: Default::default(),
            views: Vec::new(), dimensions: Vec::new(), notes: Vec::new(),
        };
        assert_eq!(format_length(25.4, &spec, None, None), "25.40 mm");
        spec.units = super::super::DrawingUnits::Inch;
        assert_eq!(format_length(25.4, &spec, Some("⌀"), None), "⌀1.00 in");
    }
}
