use serde::{Deserialize, Serialize};
use std::collections::HashSet;

use super::feature::ParameterValue;

/// A sketch plane is a stable datum reference, not a viewport orientation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum SketchPlane {
    GlobalXy,
    GlobalYz,
    GlobalZx,
    Datum(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SketchEntity {
    pub id: String,
    pub geometry: SketchEntityGeometry,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SketchEntityGeometry {
    Point { position: [f64; 2] },
    Line { start: [f64; 2], end: [f64; 2] },
    Circle { center: [f64; 2], radius: ParameterValue },
    Arc {
        center: [f64; 2],
        radius: ParameterValue,
        start_angle: f64,
        end_angle: f64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SketchConstraint {
    pub id: String,
    pub kind: SketchConstraintKind,
    /// Entity IDs are local to this sketch and remain stable across edits.
    pub entities: Vec<String>,
    /// Dimensional constraints carry a driving value; geometric constraints
    /// leave this empty. Reference dimensions are represented separately later.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<ParameterValue>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SketchConstraintKind {
    Coincident,
    Horizontal,
    Vertical,
    Distance,
    Radius,
    Diameter,
    Angle,
    Parallel,
    Perpendicular,
    Equal,
    Tangent,
    Concentric,
    Fixed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SketchDefinition {
    pub plane: SketchPlane,
    #[serde(default)]
    pub entities: Vec<SketchEntity>,
    #[serde(default)]
    pub constraints: Vec<SketchConstraint>,
}

impl SketchDefinition {
    pub fn validate(&self) -> Result<(), String> {
        let mut entity_ids = HashSet::new();
        for entity in &self.entities {
            if entity.id.trim().is_empty() {
                return Err("Sketch entity ID must not be empty.".into());
            }
            if !entity_ids.insert(entity.id.as_str()) {
                return Err(format!("Duplicate sketch entity ID '{}'.", entity.id));
            }
            match &entity.geometry {
                SketchEntityGeometry::Point { position } => validate_point(position)?,
                SketchEntityGeometry::Line { start, end } => {
                    validate_point(start)?;
                    validate_point(end)?;
                    if start == end {
                        return Err(format!("Sketch line '{}' has zero length.", entity.id));
                    }
                }
                SketchEntityGeometry::Circle { center, radius } => {
                    validate_point(center)?;
                    radius.validate_positive("circle radius")?;
                }
                SketchEntityGeometry::Arc {
                    center, radius, start_angle, end_angle,
                } => {
                    validate_point(center)?;
                    radius.validate_positive("arc radius")?;
                    if !start_angle.is_finite() || !end_angle.is_finite()
                        || (end_angle - start_angle).abs() <= f64::EPSILON
                    {
                        return Err(format!("Sketch arc '{}' has an invalid angular range.", entity.id));
                    }
                }
            }
        }

        let mut constraint_ids = HashSet::new();
        for constraint in &self.constraints {
            if constraint.id.trim().is_empty() {
                return Err("Sketch constraint ID must not be empty.".into());
            }
            if !constraint_ids.insert(constraint.id.as_str()) {
                return Err(format!("Duplicate sketch constraint ID '{}'.", constraint.id));
            }
            let expected_arity = match constraint.kind {
                SketchConstraintKind::Horizontal
                | SketchConstraintKind::Vertical
                | SketchConstraintKind::Radius
                | SketchConstraintKind::Diameter
                | SketchConstraintKind::Fixed => 1,
                SketchConstraintKind::Coincident
                | SketchConstraintKind::Distance
                | SketchConstraintKind::Angle
                | SketchConstraintKind::Parallel
                | SketchConstraintKind::Perpendicular
                | SketchConstraintKind::Equal
                | SketchConstraintKind::Tangent
                | SketchConstraintKind::Concentric => 2,
            };
            if constraint.entities.len() != expected_arity {
                return Err(format!(
                    "Sketch constraint '{}' expects {} entity reference(s), found {}.",
                    constraint.id, expected_arity, constraint.entities.len()
                ));
            }
            let is_dimensional = matches!(
                constraint.kind,
                SketchConstraintKind::Distance
                    | SketchConstraintKind::Radius
                    | SketchConstraintKind::Diameter
                    | SketchConstraintKind::Angle
            );
            if is_dimensional != constraint.value.is_some() {
                return Err(format!(
                    "Sketch constraint '{}' has an invalid dimensional value contract.",
                    constraint.id
                ));
            }
            for entity_id in &constraint.entities {
                if !entity_ids.contains(entity_id.as_str()) {
                    return Err(format!(
                        "Sketch constraint '{}' references missing entity '{}'.",
                        constraint.id, entity_id
                    ));
                }
            }
            if let Some(value) = &constraint.value {
                value.validate_finite("sketch constraint value")?;
            }
        }
        Ok(())
    }
}

fn validate_point(point: &[f64; 2]) -> Result<(), String> {
    if point.iter().all(|value| value.is_finite()) {
        Ok(())
    } else {
        Err("Sketch coordinates must be finite.".into())
    }
}
