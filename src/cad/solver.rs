//! Adapter from RAi's stable sketch IDs to MitCad's MIT-licensed
//! Levenberg-Marquardt sketch solver.
//!
//! Geometry remains stored in RAi's SketchDefinition. The solver is an
//! evaluation dependency only; it never owns document or OCCT state.

use std::collections::HashMap;

use mitcad_solver::{Constraint, EntityId, PointId, SolveOptions, System};

use super::feature::{ParameterUnit, ParameterValue};
use super::sketch::{SketchConstraintKind, SketchDefinition, SketchEntityGeometry};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SketchSolveReport {
    /// Exact solver DOF when the backend exposes it (MitCad).
    pub degrees_of_freedom: Option<usize>,
    /// Number of EZPZ variables reported as underconstrained.
    pub underconstrained_variables: Option<usize>,
    pub iterations: usize,
    /// EZPZ does not currently expose a redundant-constraint count.
    pub redundant_constraints: Option<usize>,
    pub conflicting_constraints: usize,
    pub warnings: usize,
    pub backend: &'static str,
}

#[derive(Clone)]
enum SolvedGeometry {
    Point(PointId),
    Line { points: [PointId; 2], entity: EntityId },
    Circle { center: PointId, entity: EntityId },
    Arc {
        center: PointId,
        start: PointId,
        end: PointId,
        entity: EntityId,
        reversed: bool,
    },
}

fn scalar(value: &ParameterValue, expected: ParameterUnit, label: &str) -> Result<f64, String> {
    match value {
        ParameterValue::Scalar { value, unit } if *unit == expected => Ok(*value),
        ParameterValue::Scalar { .. } => Err(format!("{label} uses an incompatible unit.")),
        ParameterValue::Expression(_) => Err(format!("{label} expression must be evaluated before sketch solving.")),
        _ => Err(format!("{label} must be a scalar value.")),
    }
}

fn point_id(
    system: &mut System,
    points: &mut Vec<([f64; 2], PointId)>,
    point: [f64; 2],
) -> PointId {
    if let Some((_, id)) = points.iter().find(|(existing, _)| {
        let dx = existing[0] - point[0];
        let dy = existing[1] - point[1];
        dx * dx + dy * dy <= 1.0e-14
    }) {
        return *id;
    }
    let id = system.add_point(point[0], point[1]);
    points.push((point, id));
    id
}

fn entity_id(
    ids: &HashMap<String, SolvedGeometry>,
    id: &str,
) -> Result<EntityId, String> {
    match ids.get(id) {
        Some(SolvedGeometry::Line { entity, .. })
        | Some(SolvedGeometry::Circle { entity, .. })
        | Some(SolvedGeometry::Arc { entity, .. }) => Ok(*entity),
        Some(SolvedGeometry::Point(_)) => Err(format!("Constraint references point '{}' where a curve is required.", id)),
        None => Err(format!("Constraint references missing sketch entity '{}'.", id)),
    }
}

fn line_points(ids: &HashMap<String, SolvedGeometry>, id: &str) -> Result<[PointId; 2], String> {
    match ids.get(id) {
        Some(SolvedGeometry::Line { points, .. }) => Ok(*points),
        _ => Err(format!("Constraint '{}' requires a line entity.", id)),
    }
}

fn constraint_value(value: Option<&ParameterValue>, unit: ParameterUnit, label: &str) -> Result<f64, String> {
    scalar(value.ok_or_else(|| format!("{label} is missing its driving value."))?, unit, label)
}

/// Solve a sketch without mutating the input. Unsupported constraint semantics
/// fail explicitly rather than being silently ignored.
pub fn solve_sketch_mitcad(sketch: &SketchDefinition) -> Result<(SketchDefinition, SketchSolveReport), String> {
    sketch.validate()?;
    let mut system = System::new();
    let mut points = Vec::new();
    let mut geometry = HashMap::new();

    for item in &sketch.entities {
        let solved = match &item.geometry {
            SketchEntityGeometry::Point { position } => {
                SolvedGeometry::Point(point_id(&mut system, &mut points, *position))
            }
            SketchEntityGeometry::Line { start, end } => {
                let a = point_id(&mut system, &mut points, *start);
                let b = point_id(&mut system, &mut points, *end);
                let entity = system.add_line(a, b).map_err(|e| format!("Line '{}': {e}", item.id))?;
                SolvedGeometry::Line { points: [a, b], entity }
            }
            SketchEntityGeometry::Circle { center, radius } => {
                let center_id = point_id(&mut system, &mut points, *center);
                let radius = scalar(radius, ParameterUnit::Millimeter, "Circle radius")?;
                let entity = system.add_circle(center_id, radius)
                    .map_err(|e| format!("Circle '{}': {e}", item.id))?;
                SolvedGeometry::Circle { center: center_id, entity }
            }
            SketchEntityGeometry::Arc { center, radius, start_angle, end_angle } => {
                let center_id = point_id(&mut system, &mut points, *center);
                let radius = scalar(radius, ParameterUnit::Millimeter, "Arc radius")?;
                let start = [center[0] + radius * start_angle.cos(), center[1] + radius * start_angle.sin()];
                let end = [center[0] + radius * end_angle.cos(), center[1] + radius * end_angle.sin()];
                let (start, end, reversed) = if end_angle >= start_angle {
                    (start, end, false)
                } else {
                    (end, start, true)
                };
                let start_id = point_id(&mut system, &mut points, start);
                let end_id = point_id(&mut system, &mut points, end);
                let entity = system.add_arc(center_id, start_id, end_id)
                    .map_err(|e| format!("Arc '{}': {e}", item.id))?;
                SolvedGeometry::Arc { center: center_id, start: start_id, end: end_id, entity, reversed }
            }
        };
        geometry.insert(item.id.clone(), solved);
    }

    for constraint in &sketch.constraints {
        let ids = &constraint.entities;
        let mapped = match constraint.kind {
            SketchConstraintKind::Horizontal =>
                Constraint::Horizontal(entity_id(&geometry, &ids[0])?),
            SketchConstraintKind::Vertical =>
                Constraint::Vertical(entity_id(&geometry, &ids[0])?),
            SketchConstraintKind::Parallel =>
                Constraint::Parallel(entity_id(&geometry, &ids[0])?, entity_id(&geometry, &ids[1])?),
            SketchConstraintKind::Perpendicular =>
                Constraint::Perpendicular(entity_id(&geometry, &ids[0])?, entity_id(&geometry, &ids[1])?),
            SketchConstraintKind::Equal =>
                Constraint::Equal(entity_id(&geometry, &ids[0])?, entity_id(&geometry, &ids[1])?),
            SketchConstraintKind::Tangent =>
                Constraint::Tangent(entity_id(&geometry, &ids[0])?, entity_id(&geometry, &ids[1])?),
            SketchConstraintKind::Concentric =>
                Constraint::Concentric(entity_id(&geometry, &ids[0])?, entity_id(&geometry, &ids[1])?),
            SketchConstraintKind::Fixed => match geometry.get(&ids[0]) {
                Some(SolvedGeometry::Point(point)) => Constraint::FixPoint(*point),
                Some(_) => Constraint::FixEntity(entity_id(&geometry, &ids[0])?),
                None => return Err(format!("Constraint references missing sketch entity '{}'.", ids[0])),
            },
            SketchConstraintKind::Radius => Constraint::Radius {
                entity: entity_id(&geometry, &ids[0])?,
                value: constraint_value(constraint.value.as_ref(), ParameterUnit::Millimeter, "Radius")?,
            },
            SketchConstraintKind::Diameter => Constraint::Diameter {
                entity: entity_id(&geometry, &ids[0])?,
                value: constraint_value(constraint.value.as_ref(), ParameterUnit::Millimeter, "Diameter")?,
            },
            SketchConstraintKind::Angle => {
                line_points(&geometry, &ids[0])?;
                line_points(&geometry, &ids[1])?;
                Constraint::Angle {
                a: entity_id(&geometry, &ids[0])?,
                b: entity_id(&geometry, &ids[1])?,
                value: match constraint.value.as_ref() {
                    Some(ParameterValue::Scalar { value, unit: ParameterUnit::Degree }) => value.to_radians(),
                    Some(ParameterValue::Scalar { value, unit: ParameterUnit::Radian }) => *value,
                    Some(ParameterValue::Expression(_)) => return Err("Angle expression must be evaluated before sketch solving.".into()),
                    _ => return Err("Angle must be stored in degrees or radians.".into()),
                },
                supplement: None,
                }
            },
            SketchConstraintKind::Distance => {
                line_points(&geometry, &ids[0])?;
                line_points(&geometry, &ids[1])?;
                let a = entity_id(&geometry, &ids[0])?;
                let b = entity_id(&geometry, &ids[1])?;
                let value = constraint_value(constraint.value.as_ref(), ParameterUnit::Millimeter, "Distance")?;
                Constraint::LineDistance { a, b, value }
            }
            SketchConstraintKind::Coincident => {
                let a = line_points(&geometry, &ids[0])?;
                let b = line_points(&geometry, &ids[1])?;
                let pairs = [(a[0], b[0]), (a[0], b[1]), (a[1], b[0]), (a[1], b[1])];
                let mut ranked: Vec<_> = pairs.iter().map(|(p, q)| {
                    let a = system.point(*p).unwrap();
                    let b = system.point(*q).unwrap();
                    let dx = a[0] - b[0];
                    let dy = a[1] - b[1];
                    (dx * dx + dy * dy, *p, *q)
                }).collect();
                ranked.sort_by(|a, b| a.0.total_cmp(&b.0));
                if (ranked[1].0 - ranked[0].0).abs() <= 1.0e-12 {
                    return Err(format!("Coincident constraint '{}' is ambiguous: select explicit endpoints.", constraint.id));
                }
                if ranked[0].1 == ranked[0].2 {
                    continue;
                }
                Constraint::Coincident(ranked[0].1, ranked[0].2)
            }
        };
        system.add_constraint(mapped).map_err(|e| format!("Constraint '{}': {e}", constraint.id))?;
    }

    let result = system.solve(&SolveOptions::default());
    if !result.is_ok() {
        return Err(format!(
            "Sketch constraints did not converge ({:?}, residual {:.6e}, conflicts {}).",
            result.status, result.residual, result.conflicts.len()
        ));
    }
    let analysis = system.analyze();
    if !analysis.conflicts.is_empty() {
        return Err(format!("Sketch has {} conflicting constraint set(s).", analysis.conflicts.len()));
    }

    let mut solved = sketch.clone();
    for item in &mut solved.entities {
        let state = geometry.get(&item.id).ok_or("Internal sketch entity mapping lost.")?;
        item.geometry = match (&item.geometry, state) {
            (SketchEntityGeometry::Point { .. }, SolvedGeometry::Point(p)) =>
                SketchEntityGeometry::Point { position: system.point(*p).ok_or("Solved point missing.")? },
            (SketchEntityGeometry::Line { .. }, SolvedGeometry::Line { points: [a, b], .. }) =>
                SketchEntityGeometry::Line {
                    start: system.point(*a).ok_or("Solved line start missing.")?,
                    end: system.point(*b).ok_or("Solved line end missing.")?,
                },
            (SketchEntityGeometry::Circle { .. }, SolvedGeometry::Circle { center, entity }) =>
                SketchEntityGeometry::Circle {
                    center: system.point(*center).ok_or("Solved circle centre missing.")?,
                    radius: ParameterValue::Scalar {
                        value: system.radius(*entity).ok_or("Solved circle radius missing.")?,
                        unit: ParameterUnit::Millimeter,
                    },
                },
            (SketchEntityGeometry::Arc { .. }, SolvedGeometry::Arc { center, start, end, entity, reversed }) => {
                let c = system.point(*center).ok_or("Solved arc centre missing.")?;
                let s = system.point(if *reversed { *end } else { *start }).ok_or("Solved arc start missing.")?;
                let e = system.point(if *reversed { *start } else { *end }).ok_or("Solved arc end missing.")?;
                let start_angle = (s[1] - c[1]).atan2(s[0] - c[0]);
                let mut end_angle = (e[1] - c[1]).atan2(e[0] - c[0]);
                if *reversed {
                    while end_angle >= start_angle { end_angle -= std::f64::consts::TAU; }
                } else {
                    while end_angle <= start_angle { end_angle += std::f64::consts::TAU; }
                }
                SketchEntityGeometry::Arc {
                    center: c,
                    radius: ParameterValue::Scalar {
                        value: system.radius(*entity).ok_or("Solved arc radius missing.")?,
                        unit: ParameterUnit::Millimeter,
                    },
                    start_angle,
                    end_angle,
                }
            }
            _ => return Err(format!("Solver geometry type mismatch for '{}'.", item.id)),
        };
    }

    Ok((solved, SketchSolveReport {
        degrees_of_freedom: Some(analysis.dof),
        underconstrained_variables: None,
        iterations: result.iterations,
        redundant_constraints: Some(analysis.redundant.len()),
        conflicting_constraints: analysis.conflicts.len(),
        warnings: 0,
        backend: "MitCad",
    }))
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::cad::sketch::{SketchConstraint, SketchPlane};

    fn scalar_value(value: f64, unit: ParameterUnit) -> ParameterValue {
        ParameterValue::Scalar { value, unit }
    }

    #[test]
    fn mitcad_solver_enforces_horizontal_and_vertical_constraints() {
        let sketch = SketchDefinition {
            plane: SketchPlane::GlobalXy,
            entities: vec![
                crate::cad::sketch::SketchEntity {
                    id: "bottom".into(),
                    geometry: SketchEntityGeometry::Line { start: [0.0, 0.0], end: [20.0, 2.0] },
                },
                crate::cad::sketch::SketchEntity {
                    id: "right".into(),
                    geometry: SketchEntityGeometry::Line { start: [20.0, 2.0], end: [19.0, 15.0] },
                },
            ],
            constraints: vec![
                SketchConstraint { id: "horizontal".into(), kind: SketchConstraintKind::Horizontal, entities: vec!["bottom".into()], value: None },
                SketchConstraint { id: "vertical".into(), kind: SketchConstraintKind::Vertical, entities: vec!["right".into()], value: None },
            ],
        };
        let (solved, report) = solve_sketch_mitcad(&sketch).unwrap();
        let (SketchEntityGeometry::Line { start: a, end: b }, SketchEntityGeometry::Line { start: c, end: d }) =
            (&solved.entities[0].geometry, &solved.entities[1].geometry) else { panic!("expected lines") };
        assert!((a[1] - b[1]).abs() < 1.0e-6);
        assert!((c[0] - d[0]).abs() < 1.0e-6);
        assert!(report.degrees_of_freedom > 0);
    }

    #[test]
    fn profile_text_round_trip_preserves_stable_ids_and_constraints() {
        let text = "L,base,0,0,20,1\nL,right,20,1,19,15\nL,top,19,15,-1,14\nL,left,-1,14,0,0\nK,horizontal,base\nK,vertical,right";
        let sketch = crate::cad::profile::parse_profile_text(text).unwrap();
        assert_eq!(sketch.entities[0].id, "base");
        assert_eq!(sketch.constraints.len(), 2);
        let serialized = crate::cad::profile::profile_to_text(&sketch).unwrap();
        let restored = crate::cad::profile::parse_profile_text(&serialized).unwrap();
        assert_eq!(restored, sketch);
        let (solved, report) = solve_sketch(&restored).unwrap();
        assert!(report.degrees_of_freedom > 0);
        assert_eq!(solved.entities.len(), 4);
    }

    #[test]
    fn mitcad_solver_drives_circle_radius_dimension() {
        let sketch = SketchDefinition {
            plane: SketchPlane::GlobalXy,
            entities: vec![crate::cad::sketch::SketchEntity {
                id: "circle".into(),
                geometry: SketchEntityGeometry::Circle {
                    center: [0.0, 0.0],
                    radius: scalar_value(8.0, ParameterUnit::Millimeter),
                },
            }],
            constraints: vec![SketchConstraint {
                id: "radius-12".into(),
                kind: SketchConstraintKind::Radius,
                entities: vec!["circle".into()],
                value: Some(scalar_value(12.0, ParameterUnit::Millimeter)),
            }],
        };
        let (solved, _) = solve_sketch(&sketch).unwrap();
        let SketchEntityGeometry::Circle { radius, .. } = &solved.entities[0].geometry else { panic!("expected circle") };
        assert!((scalar(radius, ParameterUnit::Millimeter, "radius").unwrap() - 12.0).abs() < 1.0e-6);
    }
}


/// Default RAi sketch solver: Zoo EZPZ, adapted to RAi-owned sketch entities.
pub fn solve_sketch(sketch: &SketchDefinition) -> Result<(SketchDefinition, SketchSolveReport), String> {
    match super::ezpz_solver::solve_sketch(sketch) {
        Ok(result) => Ok(result),
        Err(error) if error.starts_with("EZPZ_UNSUPPORTED:") => {
            // Keep feature parity for constraint kinds whose RAi semantics do
            // not map one-to-one to EZPZ yet. The fallback remains MIT-licensed.
            solve_sketch_mitcad(sketch).map_err(|fallback| {
                format!("{error} MitCad fallback also failed: {fallback}")
            })
        }
        Err(error) => Err(error),
    }
}
