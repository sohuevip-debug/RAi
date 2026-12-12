//! Exact, revision-bound dimension resolution from RAi topology references.
//!
//! Only dimensions whose referenced OCCT topology resolves uniquely are planned.
//! No measurements are inferred from screen pixels, tessellated meshes, or stale IDs.
use super::{
    plan_projection_layout, DimensionKind, DrawingPlan, DrawingProblem, DrawingProblemCode,
    DrawingSpec, PlannedDimension, ProblemSeverity,
};
use crate::cad::{CadDocument, FeatureState};
use super::projection::{Point2, Point3, ProjectionResult};
use crate::cad::{
    resolve_edge_reference, resolve_face_reference, resolve_vertex_reference, FeatureOutputCache, FeatureId, TopologyReferenceKind,
    FeatureDefinition, ParameterUnit, ParameterValue, PocketExtent,
};
use std::collections::BTreeMap;

fn issue(code: DrawingProblemCode, item: &str, message: impl Into<String>) -> DrawingProblem {
    DrawingProblem {
        code,
        severity: ProblemSeverity::Error,
        item_id: Some(item.to_owned()),
        message: message.into(),
    }
}

fn map_to_sheet(point: Point2, projection: &ProjectionResult, view: &super::PlannedView) -> [f64; 2] {
    let mut bounds = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let mut include = |x: f64, y: f64| {
        bounds[0] = bounds[0].min(x); bounds[1] = bounds[1].min(y);
        bounds[2] = bounds[2].max(x); bounds[3] = bounds[3].max(y);
    };
    for curve in &projection.curves {
        match &curve.geometry {
            super::projection::Curve2::Line { start, end } => {
                include(start.x,start.y); include(end.x,end.y);
            }
            super::projection::Curve2::Circle { center, radius }
            | super::projection::Curve2::CircularArc { center, radius, .. } => {
                include(center.x-radius,center.y-radius); include(center.x+radius,center.y+radius);
            }
            super::projection::Curve2::Ellipse { center, major_axis, major_radius, minor_radius } => {
                let ux=major_axis.x*major_radius; let uy=major_axis.y*major_radius;
                let vx=-major_axis.y*minor_radius; let vy=major_axis.x*minor_radius;
                let rx=(ux*ux+vx*vx).sqrt(); let ry=(uy*uy+vy*vy).sqrt();
                include(center.x-rx,center.y-ry); include(center.x+rx,center.y+ry);
            }
            super::projection::Curve2::Nurbs { poles, .. } => {
                for pole in poles { include(pole.x,pole.y); }
            }
        }
    }
    let source_center = [(bounds[0]+bounds[2])*0.5,(bounds[1]+bounds[3])*0.5];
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
        value.abs(), unit, suffix.unwrap_or(""))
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


/// Resolve radius/diameter witnesses from an exact OCCT elementary surface.
/// Cylinders are dimensionable as circles only in an end-on view; spheres are
/// view-independent. No projected mesh or inferred circle fitting is involved.
fn analytic_face_measurement(
    surface: cadrum::Surface,
    kind: DimensionKind,
    view_direction: cadrum::DVec3,
    view_right: cadrum::DVec3,
) -> Result<(f64, [cadrum::DVec3; 2], &'static str, Option<&'static str>), String> {
    let radius = match surface.kind {
        cadrum::SurfaceKind::Cylinder { radius } | cadrum::SurfaceKind::Sphere { radius } => radius,
        cadrum::SurfaceKind::Cone { .. } => return Err("conical faces do not define a constant-radius circle for this dimension".into()),
        cadrum::SurfaceKind::Torus { .. } => return Err("torus faces require a major/minor-radius selector".into()),
        cadrum::SurfaceKind::Plane => return Err("planar faces do not carry a radius".into()),
    };
    if !radius.is_finite() || radius <= 1.0e-12 || !surface.origin.is_finite() {
        return Err("OCCT analytic surface returned an invalid center or radius".into());
    }
    let view = view_direction.normalize_or_zero();
    let right = view_right.normalize_or_zero();
    if view.length_squared() < 0.99 || right.length_squared() < 0.99 {
        return Err("projection frame direction is degenerate".into());
    }
    let radial = match surface.kind {
        cadrum::SurfaceKind::Cylinder { .. } => {
            let axis = surface.axis_z.normalize_or_zero();
            if axis.length_squared() < 0.99 || axis.dot(view).abs() < 1.0 - 1.0e-6 {
                return Err("cylindrical radius/diameter requires an end-on view aligned with the cylinder axis".into());
            }
            surface.axis_x.normalize_or_zero()
        }
        cadrum::SurfaceKind::Sphere { .. } => right,
        _ => unreachable!(),
    };
    if radial.length_squared() < 0.99 || radial.dot(view).abs() > 1.0e-6 {
        return Err("OCCT surface radial direction is not visible in the selected projection".into());
    }
    let offset = radial * radius;
    let witnesses = match kind {
        DimensionKind::Radius => [surface.origin, surface.origin + offset],
        DimensionKind::Diameter | DimensionKind::HoleCallout => [surface.origin - offset, surface.origin + offset],
        _ => return Err("analytic face measurement only supports radius and diameter".into()),
    };
    let value = if matches!(kind, DimensionKind::Diameter | DimensionKind::HoleCallout) { radius * 2.0 } else { radius };
    let basis = match surface.kind {
        cadrum::SurfaceKind::Cylinder { .. } => "OCCT cylindrical face analytic radius; end-on projection",
        cadrum::SurfaceKind::Sphere { .. } => "OCCT spherical face analytic radius",
        _ => unreachable!(),
    };
    let prefix = if matches!(kind, DimensionKind::Diameter | DimensionKind::HoleCallout) { Some("⌀") } else { Some("R") };
    Ok((value, witnesses, basis, prefix))
}


fn parameter_length_mm(value:&ParameterValue,label:&str)->Result<f64,String>{
    let (number,unit)=match value{
        ParameterValue::Scalar{value,unit}=>(*value,*unit),
        ParameterValue::Expression(_)=>return Err(format!("{label} is expression-driven; resolve the expression before creating a semantic hole callout")),
        _=>return Err(format!("{label} is not a scalar length parameter")),
    };
    let factor=match unit{ParameterUnit::Millimeter=>1.0,ParameterUnit::Centimeter=>10.0,ParameterUnit::Meter=>1000.0,_=>return Err(format!("{label} must use a length unit"))};
    let mm=number*factor;
    if !mm.is_finite()||mm<=0.0{return Err(format!("{label} must resolve to a finite positive length"));}
    Ok(mm)
}

fn label_rect(anchor: [f64;2], text: &str) -> [f64;4] {
    let width=(text.chars().count().max(1) as f64*1.5).max(4.0);
    [anchor[0]-width*0.5,anchor[1]-1.5,anchor[0]+width*0.5,anchor[1]+1.5]
}

fn rects_overlap(a: [f64;4], b: [f64;4]) -> bool {
    a[0]<b[2] && a[2]>b[0] && a[1]<b[3] && a[3]>b[1]
}

fn point_in_rect(point: [f64;2], rect: [f64;4]) -> bool {
    point[0]>=rect[0] && point[0]<=rect[2] && point[1]>=rect[1] && point[1]<=rect[3]
}

fn segments_intersect(a: [f64;2], b: [f64;2], c: [f64;2], d: [f64;2]) -> bool {
    let orient=|p:[f64;2],q:[f64;2],r:[f64;2]| {
        (q[0]-p[0])*(r[1]-p[1])-(q[1]-p[1])*(r[0]-p[0])
    };
    let on_segment=|p:[f64;2],q:[f64;2],r:[f64;2]| {
        q[0]>=p[0].min(r[0])-1.0e-9 && q[0]<=p[0].max(r[0])+1.0e-9
            && q[1]>=p[1].min(r[1])-1.0e-9 && q[1]<=p[1].max(r[1])+1.0e-9
    };
    let o1=orient(a,b,c); let o2=orient(a,b,d);
    let o3=orient(c,d,a); let o4=orient(c,d,b);
    if ((o1>1.0e-9 && o2< -1.0e-9)||(o1< -1.0e-9 && o2>1.0e-9))
        && ((o3>1.0e-9 && o4< -1.0e-9)||(o3< -1.0e-9 && o4>1.0e-9)) { return true; }
    (o1.abs()<=1.0e-9 && on_segment(a,c,b))
        || (o2.abs()<=1.0e-9 && on_segment(a,d,b))
        || (o3.abs()<=1.0e-9 && on_segment(c,a,d))
        || (o4.abs()<=1.0e-9 && on_segment(c,b,d))
}

fn segment_intersects_rect(a: [f64;2], b: [f64;2], rect: [f64;4]) -> bool {
    if point_in_rect(a,rect)||point_in_rect(b,rect){return true;}
    let corners=[[rect[0],rect[1]],[rect[2],rect[1]],[rect[2],rect[3]],[rect[0],rect[3]]];
    (0..4).any(|i|segments_intersect(a,b,corners[i],corners[(i+1)%4]))
}

/// Deterministic annotation placement. Candidate positions are evaluated in
/// increasing leader distance; labels must remain on the printable sheet and
/// avoid prior labels, the title block, and the reserved note band.
fn choose_dimension_anchor(
    a: [f64;2],
    b: [f64;2],
    view: &super::PlannedView,
    plan: &DrawingPlan,
    text: &str,
    preference: super::PlacementPreference,
) -> Option<[f64;2]> {
    let sheet=plan.sheets.iter().find(|sheet|sheet.number==view.sheet_number)?;
    let dx=b[0]-a[0]; let dy=b[1]-a[1];
    let length=(dx*dx+dy*dy).sqrt().max(1.0e-12);
    let tangent=[dx/length,dy/length];
    let normal=[-tangent[1],tangent[0]];
    let midpoint=[(a[0]+b[0])*0.5,(a[1]+b[1])*0.5];
    let center=[(view.bounds_mm[0]+view.bounds_mm[2])*0.5,(view.bounds_mm[1]+view.bounds_mm[3])*0.5];
    let outward=if (midpoint[0]-center[0])*normal[0]+(midpoint[1]-center[1])*normal[1]>=0.0 {1.0} else {-1.0};
    let mut candidates=Vec::new();
    let sides=match preference {
        super::PlacementPreference::InsideView=>[-outward,outward],
        _=>[outward,-outward],
    };
    for distance in [8.0,12.0,16.0,22.0,30.0,40.0,52.0] {
        for side in sides {
            for along in [0.0,8.0,-8.0,16.0,-16.0] {
                candidates.push([
                    midpoint[0]+normal[0]*distance*side+tangent[0]*along,
                    midpoint[1]+normal[1]*distance*side+tangent[1]*along,
                ]);
            }
        }
    }
    let title_block=[(sheet.width_mm-160.0).max(12.0),10.0,sheet.width_mm-10.0,38.0];
    let note_band=[12.0,10.0,(sheet.width_mm-160.0).max(12.0),38.0];
    let existing:Vec<&PlannedDimension>=plan.dimensions.iter()
        .filter(|d|d.sheet_number==view.sheet_number).collect();
    for anchor in candidates {
        let rect=label_rect(anchor,text);
        if rect[0]<12.0 || rect[1]<12.0 || rect[2]>sheet.width_mm-12.0 || rect[3]>sheet.height_mm-12.0 {continue;}
        if rects_overlap(rect,title_block) || rects_overlap(rect,note_band) {continue;}
        let midpoint=[(a[0]+b[0])*0.5,(a[1]+b[1])*0.5];
        let leader_hits_existing=existing.iter().any(|other| {
            let other_mid=[(other.witness_points_mm[0][0]+other.witness_points_mm[1][0])*0.5,
                (other.witness_points_mm[0][1]+other.witness_points_mm[1][1])*0.5];
            let other_label=label_rect(other.anchor_mm,&other.formatted_text);
            rects_overlap(rect,other_label)
                || segment_intersects_rect(midpoint,anchor,other_label)
                || segments_intersect(midpoint,anchor,other_mid,other.anchor_mm)
                || segments_intersect(midpoint,anchor,other.witness_points_mm[0],other.witness_points_mm[1])
        });
        if leader_hits_existing {continue;}
        let intersects_view=rects_overlap(rect,view.bounds_mm);
        match preference {
            super::PlacementPreference::OutsideView if intersects_view => continue,
            super::PlacementPreference::InsideView if !intersects_view => continue,
            _=>{}
        }
        return Some(anchor);
    }
    None
}

fn choose_angle_anchor(
    center: [f64;2], start: f64, sweep: f64, radius: f64,
    view: &super::PlannedView, plan: &DrawingPlan, text: &str,
    preference: super::PlacementPreference,
) -> Option<[f64;2]> {
    let sheet=plan.sheets.iter().find(|sheet|sheet.number==view.sheet_number)?;
    let middle=start+sweep*0.5;
    let radial=[middle.cos(),middle.sin()];
    let tangent=[-radial[1],radial[0]];
    let title=[(sheet.width_mm-160.0).max(12.0),10.0,sheet.width_mm-10.0,38.0];
    let note=[12.0,10.0,(sheet.width_mm-160.0).max(12.0),38.0];
    let existing:Vec<_>=plan.dimensions.iter().filter(|d|d.sheet_number==view.sheet_number).collect();
    for distance in [4.0,8.0,12.0,18.0,24.0,32.0] {
        for side in match preference {
            super::PlacementPreference::InsideView => [-1.0,1.0],
            _ => [1.0,-1.0],
        } {
            for along in [0.0,8.0,-8.0,16.0,-16.0] {
                let anchor=[
                    center[0]+radial[0]*(radius+distance)*side+tangent[0]*along,
                    center[1]+radial[1]*(radius+distance)*side+tangent[1]*along,
                ];
                let rect=label_rect(anchor,text);
                if rect[0]<12.0||rect[1]<12.0||rect[2]>sheet.width_mm-12.0||rect[3]>sheet.height_mm-12.0
                    ||rects_overlap(rect,title)||rects_overlap(rect,note) {continue;}
                let hits_existing=existing.iter().any(|other| {
                    rects_overlap(rect,label_rect(other.anchor_mm,&other.formatted_text))
                        ||segment_intersects_rect(center,anchor,label_rect(other.anchor_mm,&other.formatted_text))
                });
                if hits_existing {continue;}
                let inside=rects_overlap(rect,view.bounds_mm);
                if matches!(preference,super::PlacementPreference::OutsideView)&&inside {continue;}
                if matches!(preference,super::PlacementPreference::InsideView)&&!inside {continue;}
                return Some(anchor);
            }
        }
    }
    None
}

/// Resolve dimensions using the live OCCT outputs retained by the native evaluator.
/// Linear dimensions require two unique vertices; coordinate dimensions require one.
/// Radius, diameter, Hole callouts, and shared-vertex angular dimensions resolve
/// only from exact OCCT topology; unsupported or ambiguous cases fail closed.
pub fn plan_projection_layout_with_cache(
    spec: &DrawingSpec,
    projections: &[ProjectionResult],
    document: &CadDocument,
    cache: &FeatureOutputCache,
) -> DrawingPlan {
    plan_projection_layout_with_lookup(spec, projections, document, |feature_id| cache.get_solid(feature_id))
}

/// Same dimension planner for callers that already hold current feature outputs.
pub fn plan_projection_layout_with_solids(
    spec: &DrawingSpec,
    projections: &[ProjectionResult],
    document: &CadDocument,
    solids: &BTreeMap<FeatureId, cadrum::Solid>,
) -> DrawingPlan {
    plan_projection_layout_with_lookup(spec, projections, document, |feature_id| solids.get(feature_id))
}

fn plan_projection_layout_with_lookup<'a>(
    spec: &DrawingSpec,
    projections: &[ProjectionResult],
    document: &CadDocument,
    get_solid: impl Fn(&FeatureId) -> Option<&'a cadrum::Solid>,
) -> DrawingPlan {
    let mut plan = plan_projection_layout(spec, projections);
    if document.id != spec.model_document_id || document.revision != spec.model_revision {
        plan.problems.push(issue(DrawingProblemCode::StaleModelRevision, &spec.id,
            "Live native document identity/revision does not match the drawing specification."));
        return plan;
    }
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

        let direction = cadrum::DVec3::new(
            projection.frame.direction.x, projection.frame.direction.y, projection.frame.direction.z,
        );
        let right = cadrum::DVec3::new(
            projection.frame.right.x, projection.frame.right.y, projection.frame.right.z,
        );
        let mut semantic_suffix: Option<String> = None;
        let mut angle_center_model: Option<cadrum::DVec3> = None;
        let resolved: Result<(f64, [cadrum::DVec3; 2], &'static str, Option<&'static str>), String> =
            match intent.kind {
                DimensionKind::Angle => (|| -> Result<(f64, [cadrum::DVec3; 2], &'static str, Option<&'static str>), String> {
                    if intent.references.len() != 2 || intent.references.iter().any(|r| r.kind != TopologyReferenceKind::Edge) {
                        return Err("Angle dimension requires exactly two persistent OCCT Edge references.".into());
                    }
                    if intent.references[0].source_feature != intent.references[1].source_feature {
                        return Err("Angle edges must belong to the same current OCCT feature output so their shared topological vertex can be verified.".into());
                    }
                    let source_feature = &intent.references[0].source_feature;
                    let feature = document.features.get(source_feature)
                        .ok_or_else(|| format!("source feature '{}' does not exist", source_feature.0))?;
                    if feature.suppressed || feature.state != FeatureState::UpToDate {
                        return Err(format!("source feature '{}' is suppressed or stale", source_feature.0));
                    }
                    let solid = get_solid(source_feature)
                        .ok_or_else(|| format!("source feature '{}' has no current OCCT solid output", source_feature.0))?;
                    let edges = [
                        resolve_edge_reference(source_feature, solid, &intent.references[0]).map_err(|error| error.to_string())?,
                        resolve_edge_reference(source_feature, solid, &intent.references[1]).map_err(|error| error.to_string())?,
                    ];
                    // Do not infer a vertex from coincident coordinates: require
                    // one actual OCCT TopoDS_Vertex incident to both resolved edges.
                    let shared_vertices: Vec<_> = solid.iter_vertex()
                        .filter(|vertex| vertex.parameter_on_edge(&edges[0]).is_some()
                            && vertex.parameter_on_edge(&edges[1]).is_some())
                        .collect();
                    if shared_vertices.len() != 1 {
                        return Err(format!("Angle edges must share exactly one unambiguous OCCT topological vertex; found {}.", shared_vertices.len()));
                    }
                    let center = shared_vertices[0].point();
                    let tolerance = projection.tolerance.max(1.0e-7);
                    let endpoint_ray = |edge: &cadrum::Edge| -> Result<cadrum::DVec3, String> {
                        if edge.start_point().distance(center) <= tolerance {
                            Ok(edge.start_tangent())
                        } else if edge.end_point().distance(center) <= tolerance {
                            Ok(-edge.end_tangent())
                        } else {
                            Err("Shared OCCT vertex is not an endpoint of both selected edges.".into())
                        }
                    };
                    let tangent_a = endpoint_ray(&edges[0])?;
                    let tangent_b = endpoint_ray(&edges[1])?;
                    let project_ray = |tangent: cadrum::DVec3| {
                        let in_plane = tangent - direction * tangent.dot(direction);
                        if !in_plane.is_finite() || in_plane.length_squared() <= 1.0e-16 {
                            return Err("Angle edge tangent is degenerate or normal to the selected view plane.".to_owned());
                        }
                        let unit = in_plane.normalize();
                        Ok([unit.dot(right), unit.dot(cadrum::DVec3::new(
                            projection.frame.up.x, projection.frame.up.y, projection.frame.up.z
                        ))])
                    };
                    let a = project_ray(tangent_a)?;
                    let b = project_ray(tangent_b)?;
                    let cross = a[0] * b[1] - a[1] * b[0];
                    let dot = (a[0] * b[0] + a[1] * b[1]).clamp(-1.0, 1.0);
                    let angle = cross.atan2(dot).abs();
                    if !angle.is_finite() || angle <= 1.0e-8 {
                        return Err("Angle dimension requires two non-parallel projected edge directions.".into());
                    }
                    let ray_a = right * a[0] + cadrum::DVec3::new(
                        projection.frame.up.x, projection.frame.up.y, projection.frame.up.z
                    ) * a[1];
                    let ray_b = right * b[0] + cadrum::DVec3::new(
                        projection.frame.up.x, projection.frame.up.y, projection.frame.up.z
                    ) * b[1];
                    let witness_radius = 8.0 / view.scale.factor();
                    angle_center_model = Some(center);
                    Ok((angle.to_degrees(), [center + ray_a * witness_radius, center + ray_b * witness_radius],
                        "Exact OCCT edge endpoint and endpoint tangent directions; smaller projected included angle", None))
                })(),

                DimensionKind::Radius | DimensionKind::Diameter => {
                    if intent.references.len() != 1 || intent.references[0].kind != TopologyReferenceKind::Face {
                        Err("Radius/diameter dimension requires exactly one persistent OCCT face reference.".into())
                    } else {
                        let reference = &intent.references[0];
                        let feature = document.features.get(&reference.source_feature)
                            .ok_or_else(|| format!("source feature '{}' does not exist in the live native document", reference.source_feature.0));
                        match feature {
                            Err(error) => Err(error),
                            Ok(feature) if feature.suppressed || feature.state != FeatureState::UpToDate =>
                                Err(format!("source feature '{}' is suppressed or not recomputed for the current revision", reference.source_feature.0)),
                            Ok(_) => match get_solid(&reference.source_feature) {
                                None => Err(format!("source feature '{}' has no current OCCT solid output", reference.source_feature.0)),
                                Some(solid) => match resolve_face_reference(&reference.source_feature, solid, reference) {
                                    Err(error) => Err(error.to_string()),
                                    Ok(face) => match face.surface() {
                                        None => Err("OCCT face is not an exposed elementary analytic surface".into()),
                                        Some(surface) => analytic_face_measurement(surface, intent.kind, direction, right),
                                    }
                                }
                            }
                        }
                    }
                }
                DimensionKind::HoleCallout => (|| -> Result<(f64, [cadrum::DVec3; 2], &'static str, Option<&'static str>), String> {
                    if intent.references.len()!=1||intent.references[0].kind!=TopologyReferenceKind::Face{
                        return Err("Hole callout requires exactly one persistent cylindrical face reference on a native Hole feature".into());
                    }
                    let reference=&intent.references[0];
                    let feature=document.features.get(&reference.source_feature).ok_or_else(||format!("hole feature '{}' does not exist",reference.source_feature.0))?;
                    if feature.suppressed||feature.state!=FeatureState::UpToDate{return Err(format!("hole feature '{}' is suppressed or not recomputed for the current revision",reference.source_feature.0));}
                    let (diameter,depth,extent,termination_face)=match &feature.definition{
                        FeatureDefinition::Hole{diameter,depth,extent,termination_face,..}=>(diameter,depth,extent,termination_face),
                        _=>return Err("Hole callout face reference must originate from a native Hole feature".into()),
                    };
                    let expected_diameter=parameter_length_mm(diameter,"Hole diameter")?;
                    let suffix=match extent{
                        PocketExtent::ThroughAll=>" THRU".to_owned(),
                        PocketExtent::Blind=>{let depth_mm=parameter_length_mm(depth,"Hole depth")?;let(value,unit)=match spec.units{super::DrawingUnits::Millimeter=>(depth_mm," mm"),super::DrawingUnits::Inch=>(depth_mm/25.4," in")};format!(" × {:.2}{} DEEP",value,unit)},
                        PocketExtent::UpToFace=>{if termination_face.is_none(){return Err("UpToFace hole callout has no persistent termination face".into());}" UP TO FACE".to_owned()},
                    };
                    let solid=get_solid(&reference.source_feature).ok_or_else(||format!("hole feature '{}' has no current OCCT solid output",reference.source_feature.0))?;
                    let face=resolve_face_reference(&reference.source_feature,solid,reference).map_err(|e|e.to_string())?;
                    let surface=face.surface().ok_or_else(||"Hole callout requires an exact OCCT analytic cylindrical face".to_owned())?;
                    if !matches!(surface.kind,cadrum::SurfaceKind::Cylinder{..}){return Err("Hole callout reference does not resolve to a cylindrical OCCT face".into());}
                    let measured=analytic_face_measurement(surface,DimensionKind::HoleCallout,direction,right)?;
                    let tolerance=expected_diameter.abs().max(1.0)*1.0e-6;
                    if (measured.0-expected_diameter).abs()>tolerance{return Err(format!("OCCT cylindrical face diameter {:.6} mm does not match native Hole parameter {:.6} mm",measured.0,expected_diameter));}
                    semantic_suffix=Some(suffix);
                    Ok(measured)
                })(),
                DimensionKind::Linear | DimensionKind::Coordinate => {
                    let points = intent.references.iter().map(|reference| {
                        if reference.kind != TopologyReferenceKind::Vertex {
                            return Err("linear/coordinate dimensions require vertex topology references".to_owned());
                        }
                        let feature = document.features.get(&reference.source_feature)
                            .ok_or_else(|| format!("source feature '{}' does not exist in the live native document", reference.source_feature.0))?;
                        if feature.suppressed || feature.state != FeatureState::UpToDate {
                            return Err(format!("source feature '{}' is suppressed or not recomputed for the current revision", reference.source_feature.0));
                        }
                        let solid = get_solid(&reference.source_feature)
                            .ok_or_else(|| format!("source feature '{}' has no current OCCT solid output", reference.source_feature.0))?;
                        resolve_vertex_reference(&reference.source_feature, solid, reference)
                            .map(|vertex| vertex.point()).map_err(|error| error.to_string())
                    }).collect::<Result<Vec<_>,_>>()?;
                    match intent.kind {
                        DimensionKind::Linear if points.len() == 2 => {
                            let delta = points[1] - points[0];
                            let depth_delta = delta.dot(direction);
                            if !depth_delta.is_finite() || depth_delta.abs() > projection.tolerance {
                                Err("Linear dimension vertices do not lie in the selected view plane; choose a compatible view.".into())
                            } else {
                                Ok((delta.length(), [points[0], points[1]], "OCCT unique vertex references; exact in-plane 3D distance", None))
                            }
                        }
                        DimensionKind::Coordinate if points.len() == 1 => {
                            let local = projection.frame.project(Point3 { x: points[0].x, y: points[0].y, z: points[0].z })
                                .map_err(str::to_owned)?;
                            let p0 = cadrum::DVec3::new(projection.frame.origin.x, projection.frame.origin.y, projection.frame.origin.z);
                            let p1 = p0 + right * local.x;
                            Ok((local.x, [p0, p1], "OCCT unique vertex reference; signed ordinate along view horizontal axis", None))
                        }
                        DimensionKind::Linear => Err("Linear dimension requires exactly two vertex references.".into()),
                        DimensionKind::Coordinate => Err("Coordinate dimension requires exactly one vertex reference.".into()),
                        _ => unreachable!(),
                    }
                }
                _ => Err(format!("{:?} dimension still requires additional exact OCCT topology evidence.", intent.kind)),
            };
        let (value_mm, witness_model, basis, analytic_prefix) = match resolved {
            Ok(value) => value,
            Err(message) => {
                plan.problems.push(issue(DrawingProblemCode::UnresolvedTopologyReference, &intent.id, message));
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
        let projected_length = (sheet_points[0][0]-sheet_points[1][0]).hypot(sheet_points[0][1]-sheet_points[1][1]);
        if !projected_length.is_finite() || projected_length <= 1.0e-9 {
            plan.problems.push(issue(DrawingProblemCode::UnsupportedProjection, &intent.id,
                "Dimension witness points collapse in the selected projection."));
            continue;
        }
        let suffix = match (semantic_suffix.as_deref(), intent.suffix.as_deref()) {
            (Some(semantic), Some(authored)) => Some(format!("{semantic}{authored}")),
            (Some(semantic), None) => Some(semantic.to_owned()),
            (None, Some(authored)) => Some(authored.to_owned()),
            (None, None) => None,
        };
        let formatted_text = if intent.kind == DimensionKind::Angle {
            format!("{}{:.2}°{}", intent.prefix.as_deref().unwrap_or(""), value_mm, suffix.as_deref().unwrap_or(""))
        } else {
            format_length(value_mm, spec, intent.prefix.as_deref().or(analytic_prefix), suffix.as_deref())
        };
        let Some(mut anchor) = (if angle_center_model.is_some() {
            Some([0.0,0.0]) // replaced by an arc-aware candidate after projection
        } else {
            choose_dimension_anchor(sheet_points[0], sheet_points[1], view, &plan, &formatted_text, intent.placement)
        }) else {
            plan.problems.push(issue(DrawingProblemCode::AnnotationCollision, &intent.id,
                "No collision-free dimension label position fits the printable sheet and requested placement preference."));
            continue;
        };
        let angle_geometry = if let Some(center_model) = angle_center_model {
            let center_2d = match projection.frame.project(Point3 { x: center_model.x, y: center_model.y, z: center_model.z }) {
                Ok(point) => map_to_sheet(point, projection, view),
                Err(error) => {
                    plan.problems.push(issue(DrawingProblemCode::UnsupportedProjection, &intent.id, error));
                    continue;
                }
            };
            let angle_of = |point: [f64; 2]| (point[1] - center_2d[1]).atan2(point[0] - center_2d[0]);
            let mut start_angle = angle_of(sheet_points[0]);
            let mut end_angle = angle_of(sheet_points[1]);
            let mut sweep = (end_angle - start_angle).rem_euclid(std::f64::consts::TAU);
            if sweep > std::f64::consts::PI {
                std::mem::swap(&mut start_angle, &mut end_angle);
                sweep = std::f64::consts::TAU - sweep;
            }
            let Some(angle_anchor) = choose_angle_anchor(
                center_2d,start_angle,sweep,8.0,view,&plan,&formatted_text,intent.placement,
            ) else {
                plan.problems.push(issue(DrawingProblemCode::AnnotationCollision,&intent.id,
                    "No collision-free angular arc label position fits the printable sheet and requested placement preference."));
                continue;
            };
            anchor = angle_anchor;
            Some(super::PlannedAngleGeometry {
                center_mm: center_2d,
                start_angle_rad: start_angle,
                sweep_rad: sweep,
                radius_mm: 8.0,
            })
        } else { None };
        plan.dimensions.push(PlannedDimension {
            dimension_id: intent.id.clone(),
            view_id: intent.view_id.clone(),
            sheet_number: view.sheet_number,
            value_mm,
            formatted_text,
            anchor_mm: anchor,
            witness_points_mm: sheet_points,
            angle_geometry,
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
    fn native_hole_callout_uses_exact_diameter_and_unit_conversion() {
        let surface=cadrum::Surface{origin:cadrum::DVec3::ZERO,axis_z:cadrum::DVec3::Z,axis_x:cadrum::DVec3::X,kind:cadrum::SurfaceKind::Cylinder{radius:4.0}};
        let result=analytic_face_measurement(surface,DimensionKind::HoleCallout,cadrum::DVec3::Z,cadrum::DVec3::X).unwrap();
        assert!((result.0-8.0).abs()<1.0e-9);
        assert_eq!(result.3,Some("⌀"));
        assert!((parameter_length_mm(&ParameterValue::Scalar{value:0.8,unit:ParameterUnit::Centimeter},"diameter").unwrap()-8.0).abs()<1.0e-9);
        assert!(parameter_length_mm(&ParameterValue::Expression("DIA".into()),"diameter").is_err());
        assert!(parameter_length_mm(&ParameterValue::Scalar{value:2.0,unit:ParameterUnit::Degree},"diameter").is_err());
    }

    #[test]
    fn analytic_cylinder_radius_and_diameter_require_end_on_view() {
        let surface = cadrum::Surface {
            origin: cadrum::DVec3::new(10.0, 20.0, 30.0),
            axis_z: cadrum::DVec3::Z,
            axis_x: cadrum::DVec3::X,
            kind: cadrum::SurfaceKind::Cylinder { radius: 5.0 },
        };
        let radius = analytic_face_measurement(surface, DimensionKind::Radius, cadrum::DVec3::Z, cadrum::DVec3::X).unwrap();
        assert!((radius.0 - 5.0).abs() < 1.0e-9);
        assert_eq!(radius.1[0], surface.origin);
        assert_eq!(radius.1[1], surface.origin + cadrum::DVec3::X * 5.0);
        assert_eq!(radius.3, Some("R"));
        let diameter = analytic_face_measurement(surface, DimensionKind::Diameter, cadrum::DVec3::Z, cadrum::DVec3::X).unwrap();
        assert!((diameter.0 - 10.0).abs() < 1.0e-9);
        assert_eq!(diameter.1[1] - diameter.1[0], cadrum::DVec3::X * 10.0);
        assert_eq!(diameter.3, Some("⌀"));
        assert!(analytic_face_measurement(surface, DimensionKind::Diameter, cadrum::DVec3::X, cadrum::DVec3::Y).is_err());
    }

    #[test]
    fn analytic_sphere_radius_is_view_independent() {
        let surface = cadrum::Surface {
            origin: cadrum::DVec3::new(1.0, 2.0, 3.0),
            axis_z: cadrum::DVec3::Z,
            axis_x: cadrum::DVec3::X,
            kind: cadrum::SurfaceKind::Sphere { radius: 12.5 },
        };
        let result = analytic_face_measurement(surface, DimensionKind::Radius, cadrum::DVec3::Y, cadrum::DVec3::X).unwrap();
        assert!((result.0 - 12.5).abs() < 1.0e-9);
        assert_eq!(result.1[1], surface.origin + cadrum::DVec3::X * 12.5);
    }

    #[test]
    fn analytic_dimension_rejects_unsupported_surface_families() {
        let torus = cadrum::Surface {
            origin: cadrum::DVec3::ZERO,
            axis_z: cadrum::DVec3::Z,
            axis_x: cadrum::DVec3::X,
            kind: cadrum::SurfaceKind::Torus { major_radius: 20.0, minor_radius: 3.0 },
        };
        assert!(analytic_face_measurement(torus, DimensionKind::Radius, cadrum::DVec3::Z, cadrum::DVec3::X).is_err());
    }

    #[test]
    fn segment_intersection_detects_crossings_and_collinear_overlap() {
        assert!(segments_intersect([0.0,0.0],[10.0,10.0],[0.0,10.0],[10.0,0.0]));
        assert!(segments_intersect([0.0,0.0],[10.0,0.0],[5.0,0.0],[15.0,0.0]));
        assert!(!segments_intersect([0.0,0.0],[4.0,0.0],[5.0,0.0],[9.0,0.0]));
        assert!(segment_intersects_rect([-2.0,5.0],[12.0,5.0],[0.0,0.0,10.0,10.0]));
    }

    #[test]
    fn automatic_anchor_avoids_existing_dimension_labels() {
        let sheet=super::super::PlannedSheet {
            number:1,size:super::super::SheetSize::A3,orientation:super::super::SheetOrientation::Landscape,
            width_mm:420.0,height_mm:297.0,
        };
        let view=super::super::PlannedView {
            view_id:"front".into(),sheet_number:1,center_mm:[210.0,150.0],
            bounds_mm:[100.0,80.0,320.0,220.0],
            scale:super::super::DrawingScale{numerator:1,denominator:1},basis:"test".into(),
        };
        let mut plan=DrawingPlan {
            drawing_id:"d".into(),model_document_id:"m".into(),model_revision:1,
            sheets:vec![sheet],views:vec![view.clone()],
            dimensions:vec![PlannedDimension{
                dimension_id:"first".into(),view_id:"front".into(),sheet_number:1,value_mm:10.0,
                formatted_text:"10.00 mm".into(),anchor_mm:[210.0,72.0],witness_points_mm:[[180.0,60.0],[240.0,60.0]],
                angle_geometry:None,kind:DimensionKind::Linear,basis:"test".into(),
            }],problems:Vec::new(),
        };
        let chosen=choose_dimension_anchor([180.0,60.0],[240.0,60.0],&view,&plan,"20.00 mm",super::super::PlacementPreference::Automatic).unwrap();
        assert!(!rects_overlap(label_rect(chosen,"20.00 mm"),label_rect([210.0,72.0],"10.00 mm")));
        plan.dimensions.clear();
        assert!(choose_dimension_anchor([180.0,60.0],[240.0,60.0],&view,&plan,"20.00 mm",super::super::PlacementPreference::Automatic).is_some());
    }

    #[test]
    fn inside_view_preference_keeps_label_inside_view_bounds() {
        let sheet=super::super::PlannedSheet {
            number:1,size:super::super::SheetSize::A3,orientation:super::super::SheetOrientation::Landscape,
            width_mm:420.0,height_mm:297.0,
        };
        let view=super::super::PlannedView {
            view_id:"front".into(),sheet_number:1,center_mm:[210.0,150.0],
            bounds_mm:[100.0,80.0,320.0,220.0],
            scale:super::super::DrawingScale{numerator:1,denominator:1},basis:"test".into(),
        };
        let plan=DrawingPlan {
            drawing_id:"d".into(),model_document_id:"m".into(),model_revision:1,
            sheets:vec![sheet],views:vec![view.clone()],dimensions:Vec::new(),problems:Vec::new(),
        };
        let anchor=choose_dimension_anchor([180.0,140.0],[240.0,140.0],&view,&plan,"20.00 mm",super::super::PlacementPreference::InsideView).unwrap();
        assert!(rects_overlap(label_rect(anchor,"20.00 mm"),view.bounds_mm));
    }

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

    #[test]
    fn outward_dimension_offset_is_eight_millimeters_from_the_midpoint() {
        let view = super::super::PlannedView {
            view_id: "front".into(), sheet_number: 1, center_mm: [50.0,50.0],
            bounds_mm: [20.0,20.0,80.0,80.0],
            scale: super::super::DrawingScale { numerator: 1, denominator: 1 },
            basis: "test".into(),
        };
        let anchor = outward_anchor([30.0,40.0],[70.0,40.0],&view);
        assert!((anchor[1]-40.0).abs() == 8.0);
        assert!((anchor[0]-50.0).abs() < 1.0e-9);
    }

    #[test]
    fn dimensions_without_live_occt_outputs_remain_incomplete() {
        use crate::cad::{FeatureId, TopologyReference, TopologyReferenceKind};
        use super::super::{DimensionIntent, DrawingStandard, DrawingUnits, SheetPolicy, TitleBlock, ViewIntent, ViewKind};
        use super::super::projection::{Curve2, CurveRole, CurveVisibility, Point2, Point3, ProjectedCurve, ProjectionFrame};
        let spec = DrawingSpec {
            schema_version: 1, id: "d".into(), model_document_id: "m".into(), model_revision: 2,
            standard: DrawingStandard::Iso, units: DrawingUnits::Millimeter,
            sheet: SheetPolicy::default(), title_block: TitleBlock::default(),
            views: vec![ViewIntent { id: "front".into(), kind: ViewKind::Front, scale: None }],
            dimensions: vec![DimensionIntent {
                id: "width".into(), view_id: "front".into(), kind: DimensionKind::Linear,
                references: vec![
                    TopologyReference { source_feature: FeatureId::new("pad"), kind: TopologyReferenceKind::Vertex, persistent_name: "stale-a".into() },
                    TopologyReference { source_feature: FeatureId::new("pad"), kind: TopologyReferenceKind::Vertex, persistent_name: "stale-b".into() },
                ],
                placement: super::super::PlacementPreference::Automatic, prefix: None, suffix: None,
            }],
            notes: Vec::new(),
        };
        let projection = ProjectionResult {
            schema_version: 1, model_document_id: "m".into(), model_revision: 2, view_id: "front".into(),
            frame: ProjectionFrame {
                origin: Point3 { x: 0.0,y: 0.0,z: 0.0 },
                right: Point3 { x: 1.0,y: 0.0,z: 0.0 },
                up: Point3 { x: 0.0,y: 1.0,z: 0.0 },
                direction: Point3 { x: 0.0,y: 0.0,z: 1.0 },
            },
            tolerance: 1.0e-6,
            curves: vec![ProjectedCurve {
                id: "edge".into(), visibility: CurveVisibility::Visible, role: CurveRole::SharpEdge,
                geometry: Curve2::Line { start: Point2 { x: -10.0,y: -10.0 }, end: Point2 { x: 10.0,y: 10.0 } },
                source_edges: Vec::new(),
            }],
        };
        let cache = FeatureOutputCache::default();
        let mut document = CadDocument::new("m", "Model", crate::cad::CadLengthUnit::Millimeter);
        document.revision = 2;
        let plan = plan_projection_layout_with_cache(&spec, &[projection], &document, &cache);
        assert!(!plan.is_complete());
        assert!(plan.problems.iter().any(|problem|
            problem.code == DrawingProblemCode::UnresolvedTopologyReference
                && problem.item_id.as_deref() == Some("width")));
        assert!(plan.dimensions.is_empty());
    }

    #[test]
    fn resolves_linear_dimension_from_unique_occt_vertex_references() {
        use crate::cad::{
            capture_vertex_reference, BodyId, CadLengthUnit, FeatureDefinition,
            ParameterUnit, ParameterValue,
        };
        use super::super::projection::{Curve2, CurveRole, CurveVisibility, ProjectedCurve, ProjectionFrame};
        use super::super::{DrawingStandard, DrawingUnits, SheetPolicy, TitleBlock, ViewIntent, ViewKind};
        let feature_id = FeatureId::new("pad");
        let solid = cadrum::Solid::cube(cadrum::DVec3::ZERO, cadrum::DVec3::splat(10.0));
        let vertices: Vec<_> = solid.iter_vertex().collect();
        let (first_vertex, second_vertex) = vertices.iter().enumerate().find_map(|(index, first)| {
            vertices.iter().skip(index + 1).find(|second| {
                (first.point().z - second.point().z).abs() <= 1.0e-9
                    && first.point().distance(second.point()) > 1.0e-6
            }).map(|second| (first, second))
        }).expect("cube has an edge in the XY view plane");
        let first = capture_vertex_reference(feature_id.clone(), first_vertex).unwrap();
        let second = capture_vertex_reference(feature_id.clone(), second_vertex).unwrap();
        let mut document = CadDocument::new("m", "Model", CadLengthUnit::Millimeter);
        document.revision = 2;
        document.features.insert(feature_id.clone(), crate::cad::FeatureNode {
            id: feature_id.clone(), body: BodyId::new("body"), name: "Pad".into(),
            definition: FeatureDefinition::Extrude {
                profile: FeatureId::new("profile"),
                distance: ParameterValue::Scalar { value: 10.0, unit: ParameterUnit::Millimeter },
                symmetric: false,
            },
            suppressed: false, state: crate::cad::FeatureState::UpToDate, last_error: None,
        });
        let spec = DrawingSpec {
            schema_version: 1, id: "d".into(), model_document_id: "m".into(), model_revision: 2,
            standard: DrawingStandard::Iso, units: DrawingUnits::Millimeter,
            sheet: SheetPolicy::default(), title_block: TitleBlock::default(),
            views: vec![ViewIntent { id: "front".into(), kind: ViewKind::Front, scale: None }],
            dimensions: vec![DimensionIntent {
                id: "edge-length".into(), view_id: "front".into(), kind: DimensionKind::Linear,
                references: vec![first, second], placement: super::super::PlacementPreference::Automatic,
                prefix: None, suffix: None,
            }],
            notes: Vec::new(),
        };
        let projection = ProjectionResult {
            schema_version: 1, model_document_id: "m".into(), model_revision: 2, view_id: "front".into(),
            frame: ProjectionFrame {
                origin: Point3 { x: 0.0,y: 0.0,z: 0.0 },
                right: Point3 { x: 1.0,y: 0.0,z: 0.0 },
                up: Point3 { x: 0.0,y: 1.0,z: 0.0 },
                direction: Point3 { x: 0.0,y: 0.0,z: 1.0 },
            },
            tolerance: 1.0e-6,
            curves: vec![ProjectedCurve {
                id: "edge".into(), visibility: CurveVisibility::Visible, role: CurveRole::SharpEdge,
                geometry: Curve2::Line { start: Point2 { x: -10.0,y: -10.0 }, end: Point2 { x: 10.0,y: 10.0 } },
                source_edges: Vec::new(),
            }],
        };
        let solids = BTreeMap::from([(feature_id, solid)]);
        let plan = plan_projection_layout_with_solids(&spec, &[projection], &document, &solids);
        assert!(plan.is_complete(), "{:?}", plan.problems);
        assert_eq!(plan.dimensions.len(), 1);
        assert!((plan.dimensions[0].value_mm - first_vertex.point().distance(second_vertex.point())).abs() < 1.0e-9);
        assert_eq!(plan.dimensions[0].formatted_text.ends_with(" mm"), true);
        assert!(plan.dimensions[0].basis.contains("OCCT unique vertex references"));
    }

}
