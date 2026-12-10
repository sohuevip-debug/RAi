//! Zoo EZPZ adapter for RAi-owned sketch definitions.
//!
//! EZPZ is the numeric solver only. Stable entity/constraint IDs, persistence,
//! document ownership, and geometry editing remain RAi responsibilities.

use std::collections::HashMap;

use ezpz::{
    Config, Constraint, ConstraintRequest, Id, IdGenerator, LineSide, CircleSide,
    datatypes::{
        Angle, AngleKind,
        inputs::{DatumCircle, DatumCircularArc, DatumDistance, DatumLineSegment, DatumPoint},
    },
    solve_analysis,
};

use super::{
    feature::{ParameterUnit, ParameterValue},
    sketch::{SketchConstraintKind, SketchDefinition, SketchEntityGeometry},
    solver::SketchSolveReport,
};

#[derive(Clone, Copy)]
enum SolvedGeometry {
    Point(DatumPoint),
    Line(DatumLineSegment),
    Circle(DatumCircle),
    Arc { datum: DatumCircularArc, reversed: bool },
}

fn scalar(value: &ParameterValue, label: &str) -> Result<f64, String> {
    match value {
        ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter }
            if value.is_finite() && *value > 0.0 => Ok(*value),
        ParameterValue::Scalar { .. } => Err(format!("{label} must be a positive millimeter value.")),
        ParameterValue::Expression(_) => Err(format!("{label} expression must be evaluated before solving.")),
        _ => Err(format!("{label} must be a scalar value.")),
    }
}

fn point(
    ids: &mut IdGenerator,
    initial: &mut Vec<(Id, f64)>,
    points: &mut Vec<([f64; 2], DatumPoint)>,
    position: [f64; 2],
) -> DatumPoint {
    if let Some((_, existing)) = points.iter().find(|(p, _)| {
        let dx = p[0] - position[0];
        let dy = p[1] - position[1];
        dx * dx + dy * dy <= 1.0e-14
    }) {
        return *existing;
    }
    let created = DatumPoint::new(ids);
    initial.push((created.id_x(), position[0]));
    initial.push((created.id_y(), position[1]));
    points.push((position, created));
    created
}

fn entity<'a>(geometry: &'a HashMap<String, SolvedGeometry>, id: &str) -> Result<&'a SolvedGeometry, String> {
    geometry.get(id).ok_or_else(|| format!("Constraint references missing sketch entity '{id}'."))
}

fn line(geometry: &HashMap<String, SolvedGeometry>, id: &str) -> Result<DatumLineSegment, String> {
    match entity(geometry, id)? {
        SolvedGeometry::Line(value) => Ok(*value),
        _ => Err(format!("Constraint entity '{id}' must be a line.")),
    }
}

fn circle(geometry: &HashMap<String, SolvedGeometry>, id: &str) -> Result<DatumCircle, String> {
    match entity(geometry, id)? {
        SolvedGeometry::Circle(value) => Ok(*value),
        _ => Err(format!("Constraint entity '{id}' must be a circle.")),
    }
}

fn curve_center(geometry: &HashMap<String, SolvedGeometry>, id: &str) -> Result<DatumPoint, String> {
    match entity(geometry, id)? {
        SolvedGeometry::Circle(value) => Ok(value.center),
        SolvedGeometry::Arc { datum, .. } => Ok(datum.center),
        _ => Err(format!("Constraint entity '{id}' must be a circle or arc.")),
    }
}

fn fixed_variables(value: &SolvedGeometry) -> Vec<(Id, f64)> {
    match value {
        SolvedGeometry::Point(p) => vec![(p.id_x(), 0.0), (p.id_y(), 0.0)],
        SolvedGeometry::Line(l) => vec![
            (l.p0.id_x(), 0.0), (l.p0.id_y(), 0.0),
            (l.p1.id_x(), 0.0), (l.p1.id_y(), 0.0),
        ],
        SolvedGeometry::Circle(c) => vec![
            (c.center.id_x(), 0.0), (c.center.id_y(), 0.0), (c.radius.id, 0.0),
        ],
        SolvedGeometry::Arc { datum, .. } => vec![
            (datum.center.id_x(), 0.0), (datum.center.id_y(), 0.0),
            (datum.start.id_x(), 0.0), (datum.start.id_y(), 0.0),
            (datum.end.id_x(), 0.0), (datum.end.id_y(), 0.0),
        ],
    }
}


/// Solve with Zoo EZPZ, returning an updated copy of the RAi sketch.
pub fn solve_sketch(sketch: &SketchDefinition) -> Result<(SketchDefinition, SketchSolveReport), String> {
    sketch.validate()?;

    let mut ids = IdGenerator::default();
    let mut initial = Vec::<(Id, f64)>::new();
    let mut known_points = Vec::<([f64; 2], DatumPoint)>::new();
    let mut geometry = HashMap::<String, SolvedGeometry>::new();

    for item in &sketch.entities {
        let mapped = match &item.geometry {
            SketchEntityGeometry::Point { position } => {
                SolvedGeometry::Point(point(&mut ids, &mut initial, &mut known_points, *position))
            }
            SketchEntityGeometry::Line { start, end } => {
                let p0 = point(&mut ids, &mut initial, &mut known_points, *start);
                let p1 = point(&mut ids, &mut initial, &mut known_points, *end);
                SolvedGeometry::Line(DatumLineSegment::new(p0, p1))
            }
            SketchEntityGeometry::Circle { center, radius } => {
                let center = point(&mut ids, &mut initial, &mut known_points, *center);
                let radius_value = scalar(radius, "Circle radius")?;
                let radius_id = ids.next_id();
                initial.push((radius_id, radius_value));
                SolvedGeometry::Circle(DatumCircle {
                    center,
                    radius: DatumDistance::new(radius_id),
                })
            }
            SketchEntityGeometry::Arc { center, radius, start_angle, end_angle } => {
                let center_point = point(&mut ids, &mut initial, &mut known_points, *center);
                let radius = scalar(radius, "Arc radius")?;
                let start = [center[0] + radius * start_angle.cos(), center[1] + radius * start_angle.sin()];
                let end = [center[0] + radius * end_angle.cos(), center[1] + radius * end_angle.sin()];
                let reversed = end_angle < start_angle;
                let (start, end) = if reversed { (end, start) } else { (start, end) };
                let start = point(&mut ids, &mut initial, &mut known_points, start);
                let end = point(&mut ids, &mut initial, &mut known_points, end);
                SolvedGeometry::Arc {
                    datum: DatumCircularArc { center: center_point, start, end },
                    reversed,
                }
            }
        };
        geometry.insert(item.id.clone(), mapped);
    }

    let mut requests = Vec::<ConstraintRequest>::new();
    // EZPZ represents arcs by their three defining points. Preserve equal
    // radii for every arc as an intrinsic geometric condition.
    for item in &sketch.entities {
        if let Some(SolvedGeometry::Arc { datum, .. }) = geometry.get(&item.id) {
            requests.push(ConstraintRequest::highest_priority(Constraint::Arc(*datum)));
            constraint_ids.push(format!("{}::arc_geometry", item.id));
        }
    }

    let mut constraint_ids = Vec::<String>::new();
    for constraint in &sketch.constraints {
        let e = &constraint.entities;
        let mapped = match constraint.kind {
            SketchConstraintKind::Horizontal => Constraint::Horizontal(line(&geometry, &e[0])?),
            SketchConstraintKind::Vertical => Constraint::Vertical(line(&geometry, &e[0])?),
            SketchConstraintKind::Parallel => Constraint::LinesAtAngle(
                line(&geometry, &e[0])?, line(&geometry, &e[1])?, AngleKind::Parallel,
            ),
            SketchConstraintKind::Perpendicular => Constraint::LinesAtAngle(
                line(&geometry, &e[0])?, line(&geometry, &e[1])?, AngleKind::Perpendicular,
            ),
            SketchConstraintKind::Equal => match (entity(&geometry, &e[0])?, entity(&geometry, &e[1])?) {
                (SolvedGeometry::Line(a), SolvedGeometry::Line(b)) => Constraint::LinesEqualLength(*a, *b),
                (SolvedGeometry::Circle(a), SolvedGeometry::Circle(b)) => Constraint::ScalarEqual(a.radius.id, b.radius.id),
                _ => return Err(format!("EZPZ_UNSUPPORTED: Equal constraint '{}' currently supports line-line or circle-circle.", constraint.id)),
            },
            SketchConstraintKind::Tangent => match (entity(&geometry, &e[0])?, entity(&geometry, &e[1])?) {
                (SolvedGeometry::Line(a), SolvedGeometry::Circle(b)) => Constraint::LineTangentToCircle(*a, *b, LineSide::Undefined),
                (SolvedGeometry::Circle(a), SolvedGeometry::Line(b)) => Constraint::LineTangentToCircle(*b, *a, LineSide::Undefined),
                (SolvedGeometry::Circle(a), SolvedGeometry::Circle(b)) => Constraint::CircleTangentToCircle(*a, *b, CircleSide::Undefined),
                _ => return Err(format!("EZPZ_UNSUPPORTED: Tangent constraint '{}' currently supports line-circle and circle-circle.", constraint.id)),
            },
            SketchConstraintKind::Concentric => Constraint::PointsCoincident(
                curve_center(&geometry, &e[0])?, curve_center(&geometry, &e[1])?,
            ),
            SketchConstraintKind::Fixed => {
                let value = entity(&geometry, &e[0])?;
                let fixed = fixed_variables(value);
                for (id, _) in fixed {
                    let guess = initial.iter().find(|(candidate, _)| *candidate == id)
                        .map(|(_, value)| *value)
                        .ok_or_else(|| format!("Fixed constraint '{}' references an unknown variable.", constraint.id))?;
                    requests.push(ConstraintRequest::highest_priority(Constraint::Fixed(id, guess)));
                    constraint_ids.push(constraint.id.clone());
                }
                continue;
            }
            SketchConstraintKind::Radius | SketchConstraintKind::Diameter => {
                let target = constraint.value.as_ref().ok_or_else(|| format!("Constraint '{}' has no value.", constraint.id))?;
                let mut value = scalar(target, "Radius/diameter")?;
                if constraint.kind == SketchConstraintKind::Diameter { value *= 0.5; }
                match entity(&geometry, &e[0])? {
                    SolvedGeometry::Circle(c) => Constraint::CircleRadius(*c, value),
                    SolvedGeometry::Arc { datum, .. } => Constraint::ArcRadius(*datum, value),
                    _ => return Err(format!("Radius/diameter constraint '{}' requires a circle or arc.", constraint.id)),
                }
            }
            SketchConstraintKind::Angle => {
                let value = constraint.value.as_ref().ok_or_else(|| format!("Constraint '{}' has no angle.", constraint.id))?;
                let radians = match value {
                    ParameterValue::Scalar { value, unit: ParameterUnit::Degree } => value.to_radians(),
                    ParameterValue::Scalar { value, unit: ParameterUnit::Radian } => *value,
                    _ => return Err(format!("Angle constraint '{}' must use degrees or radians.", constraint.id)),
                };
                Constraint::LinesAtAngle(line(&geometry, &e[0])?, line(&geometry, &e[1])?, AngleKind::Other(Angle::from_radians(radians)))
            }
            SketchConstraintKind::Distance => {
                return Err(format!("EZPZ_UNSUPPORTED: Distance constraint '{}' uses RAi line-to-line semantics; retain the MitCad fallback until explicit datum selectors are added.", constraint.id));
            }
            SketchConstraintKind::Coincident => {
                let (a, b) = match (entity(&geometry, &e[0])?, entity(&geometry, &e[1])?) {
                    (SolvedGeometry::Point(a), SolvedGeometry::Point(b)) => (*a, *b),
                    (SolvedGeometry::Line(a), SolvedGeometry::Line(b)) => {
                        let candidates = [(a.p0, b.p0), (a.p0, b.p1), (a.p1, b.p0), (a.p1, b.p1)];
                        let position = |point: DatumPoint| {
                            known_points.iter().find(|(_, candidate)| candidate.id_x() == point.id_x() && candidate.id_y() == point.id_y())
                                .map(|(position, _)| *position)
                                .ok_or_else(|| format!("EZPZ point coordinates are missing for constraint '{}'.", constraint.id))
                        };
                        let mut ranked = candidates.iter().map(|(p, q)| {
                            let pp = position(*p)?;
                            let qq = position(*q)?;
                            let dx = pp[0] - qq[0];
                            let dy = pp[1] - qq[1];
                            Ok((dx * dx + dy * dy, *p, *q))
                        }).collect::<Result<Vec<_>, String>>()?;
                        ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
                        if (ranked[1].0 - ranked[0].0).abs() <= 1.0e-12 {
                            return Err(format!("EZPZ_UNSUPPORTED: Coincident constraint '{}' is ambiguous; select explicit endpoints.", constraint.id));
                        }
                        if ranked[0].1.id_x() == ranked[0].2.id_x()
                            && ranked[0].1.id_y() == ranked[0].2.id_y()
                        {
                            continue;
                        }
                        (ranked[0].1, ranked[0].2)
                    }
                    _ => return Err(format!("EZPZ_UNSUPPORTED: Coincident constraint '{}' requires point-point or line-line references.", constraint.id)),
                };
                Constraint::PointsCoincident(a, b)
            }
        };
        requests.push(ConstraintRequest::highest_priority(mapped));
        constraint_ids.push(constraint.id.clone());
    }

    let result = solve_analysis(&requests, initial, Config::default())
        .map_err(|error| format!("EZPZ could not solve this sketch: {error:?}"))?;
    let outcome = &result.outcome;
    if !outcome.converged() || outcome.is_unsatisfied() {
        let ids = outcome.unsatisfied().iter()
            .filter_map(|index| constraint_ids.get(*index))
            .cloned().collect::<Vec<_>>();
        return Err(format!(
            "EZPZ did not satisfy all constraints (converged={}, unsatisfied={:?}, warnings={}).",
            outcome.converged(), ids, outcome.warnings().len()
        ));
    }

    let mut solved = sketch.clone();
    for item in &mut solved.entities {
        let state = geometry.get(&item.id).ok_or_else(|| format!("EZPZ mapping lost entity '{}'.", item.id))?;
        item.geometry = match (&item.geometry, state) {
            (SketchEntityGeometry::Point { .. }, SolvedGeometry::Point(p)) => {
                let p = outcome.final_value_point(p);
                SketchEntityGeometry::Point { position: [p.x, p.y] }
            }
            (SketchEntityGeometry::Line { .. }, SolvedGeometry::Line(line)) => {
                let a = outcome.final_value_point(&line.p0);
                let b = outcome.final_value_point(&line.p1);
                SketchEntityGeometry::Line { start: [a.x, a.y], end: [b.x, b.y] }
            }
            (SketchEntityGeometry::Circle { .. }, SolvedGeometry::Circle(circle)) => {
                let c = outcome.final_value_circle(circle);
                SketchEntityGeometry::Circle {
                    center: [c.center.x, c.center.y],
                    radius: ParameterValue::Scalar { value: c.radius, unit: ParameterUnit::Millimeter },
                }
            }
            (SketchEntityGeometry::Arc { .. }, SolvedGeometry::Arc { datum, reversed }) => {
                let arc = outcome.final_value_arc(datum);
                let (start, end) = if *reversed { (arc.b, arc.a) } else { (arc.a, arc.b) };
                let center = arc.center;
                let start_angle = (start.y - center.y).atan2(start.x - center.x);
                let mut end_angle = (end.y - center.y).atan2(end.x - center.x);
                if *reversed {
                    while end_angle >= start_angle { end_angle -= std::f64::consts::TAU; }
                } else {
                    while end_angle <= start_angle { end_angle += std::f64::consts::TAU; }
                }
                let radius = ((start.x - center.x).powi(2) + (start.y - center.y).powi(2)).sqrt();
                SketchEntityGeometry::Arc {
                    center: [center.x, center.y],
                    radius: ParameterValue::Scalar { value: radius, unit: ParameterUnit::Millimeter },
                    start_angle,
                    end_angle,
                }
            }
            _ => return Err(format!("EZPZ geometry type mismatch for '{}'.", item.id)),
        };
    }
    solved.validate()?;

    Ok((solved, SketchSolveReport {
        degrees_of_freedom: None,
        underconstrained_variables: result.analysis.underconstrained().len(),
        iterations: outcome.iterations(),
        redundant_constraints: None,
        conflicting_constraints: outcome.unsatisfied().len(),
        warnings: outcome.warnings().len(),
        backend: "Zoo EZPZ",
    }))
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::cad::sketch::{SketchConstraint, SketchEntity, SketchPlane};

    fn mm(value: f64) -> ParameterValue {
        ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter }
    }

    #[test]
    fn ezpz_solves_horizontal_line_without_changing_rai_schema() {
        let sketch = SketchDefinition {
            plane: SketchPlane::GlobalXy,
            entities: vec![SketchEntity {
                id: "base".into(),
                geometry: SketchEntityGeometry::Line { start: [0.0, 0.0], end: [20.0, 2.0] },
            }],
            constraints: vec![SketchConstraint {
                id: "horizontal".into(),
                kind: SketchConstraintKind::Horizontal,
                entities: vec!["base".into()],
                value: None,
            }],
        };
        let (solved, report) = solve_sketch(&sketch).unwrap();
        let SketchEntityGeometry::Line { start, end } = &solved.entities[0].geometry else { panic!("expected line") };
        assert!((start[1] - end[1]).abs() < 1.0e-6);
        assert_eq!(report.backend, "Zoo EZPZ");
        assert!(report.degrees_of_freedom.is_none());
    }

    #[test]
    fn ezpz_solves_circle_radius_dimension() {
        let sketch = SketchDefinition {
            plane: SketchPlane::GlobalXy,
            entities: vec![SketchEntity {
                id: "circle".into(),
                geometry: SketchEntityGeometry::Circle { center: [0.0, 0.0], radius: mm(8.0) },
            }],
            constraints: vec![SketchConstraint {
                id: "radius-12".into(),
                kind: SketchConstraintKind::Radius,
                entities: vec!["circle".into()],
                value: Some(mm(12.0)),
            }],
        };
        let (solved, _) = solve_sketch(&sketch).unwrap();
        let SketchEntityGeometry::Circle { radius, .. } = &solved.entities[0].geometry else { panic!("expected circle") };
        assert!((scalar(radius, "radius").unwrap() - 12.0).abs() < 1.0e-6);
    }
}
