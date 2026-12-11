use serde::{Deserialize, Serialize};
use std::collections::HashSet;

use super::feature::ParameterValue;

/// A sketch plane is a stable datum reference, not a viewport orientation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum SketchPlane {
    GlobalXy,
    GlobalYz,
    GlobalZx,
    /// Stable reference to a document-owned datum plane (resolved by the document).
    Datum(String),
    /// Explicit right-handed local frame for imported/generated sketch placement.
    /// Axes are unit vectors in world coordinates; normal is u_axis × v_axis.
    Placed { origin: [f64; 3], u_axis: [f64; 3], v_axis: [f64; 3] },
}

impl SketchPlane {
    pub fn frame(&self) -> Result<([f64; 3], [f64; 3], [f64; 3], [f64; 3]), String> {
        let (origin, u, v) = match self {
            Self::GlobalXy => ([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
            Self::GlobalYz => ([0.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
            Self::GlobalZx => ([0.0, 0.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]),
            Self::Datum(id) => return Err(format!("Datum Plane '{id}' 尚未解析。")),
            Self::Placed { origin, u_axis, v_axis } => (*origin, *u_axis, *v_axis),
        };
        if origin.iter().chain(u.iter()).chain(v.iter()).any(|x| !x.is_finite()) {
            return Err("Sketch plane frame must contain finite coordinates.".into());
        }
        let dot = |a: [f64; 3], b: [f64; 3]| a[0]*b[0] + a[1]*b[1] + a[2]*b[2];
        let cross = |a: [f64; 3], b: [f64; 3]| [
            a[1]*b[2] - a[2]*b[1],
            a[2]*b[0] - a[0]*b[2],
            a[0]*b[1] - a[1]*b[0],
        ];
        let normal = cross(u, v);
        if (dot(u,u)-1.0).abs() > 1.0e-6 || (dot(v,v)-1.0).abs() > 1.0e-6
            || dot(u,v).abs() > 1.0e-6 || (dot(normal,normal)-1.0).abs() > 1.0e-6 {
            return Err("Sketch plane axes must be orthonormal unit vectors.".into());
        }
        Ok((origin, u, v, normal))
    }

    pub fn validate(&self) -> Result<(), String> {
        self.frame().map(|_| ())
    }
}


/// Persistent document-owned construction plane. Its local X/Y axes define
/// the sketch coordinate frame; the normal is derived from their cross product.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DatumPlane {
    pub id: String,
    pub name: String,
    pub origin: [f64; 3],
    pub u_axis: [f64; 3],
    pub v_axis: [f64; 3],
}

/// Parametric relationship for a document-owned Datum Plane.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DatumPlaneAttachment {
    pub parent_id: String,
    /// Signed distance along the parent plane's positive normal, in document units (mm).
    pub offset_mm: f64,
    /// Rotation of the child plane's local X/Y axes around the parent normal, in degrees.
    /// Defaults to zero when loading documents created before angular attachments.
    #[serde(default)]
    pub rotation_degrees: f64,
}

impl DatumPlane {
    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() || self.name.trim().is_empty() {
            return Err("Datum Plane ID and name must not be empty.".into());
        }
        if self.id.chars().count() > 128 || self.name.chars().count() > 128
            || self.id.chars().any(char::is_control) || self.name.chars().any(char::is_control)
        {
            return Err("Datum Plane ID and name must be at most 128 characters and contain no control characters.".into());
        }
        SketchPlane::Placed {
            origin: self.origin, u_axis: self.u_axis, v_axis: self.v_axis,
        }.validate()
    }

    pub fn sketch_plane(&self) -> SketchPlane {
        SketchPlane::Placed {
            origin: self.origin, u_axis: self.u_axis, v_axis: self.v_axis,
        }
    }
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
        if !matches!(&self.plane, SketchPlane::Datum(_)) { self.plane.validate()?; }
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


#[cfg(test)]
mod placement_tests {
    use super::*;

    #[test]
    fn placed_plane_accepts_orthonormal_oblique_frame() {
        let plane = SketchPlane::Placed {
            origin: [12.0, -4.0, 8.0],
            u_axis: [std::f64::consts::FRAC_1_SQRT_2, std::f64::consts::FRAC_1_SQRT_2, 0.0],
            v_axis: [0.0, 0.0, 1.0],
        };
        assert!(plane.validate().is_ok());
    }

    #[test]
    fn placed_plane_rejects_non_orthonormal_and_non_finite_frames() {
        let non_orthogonal = SketchPlane::Placed {
            origin: [0.0, 0.0, 0.0],
            u_axis: [1.0, 0.0, 0.0],
            v_axis: [1.0, 1.0, 0.0],
        };
        assert!(non_orthogonal.validate().is_err());

        let non_finite = SketchPlane::Placed {
            origin: [f64::NAN, 0.0, 0.0],
            u_axis: [1.0, 0.0, 0.0],
            v_axis: [0.0, 1.0, 0.0],
        };
        assert!(non_finite.validate().is_err());
    }

    #[test]
    fn legacy_plane_serialization_remains_unchanged() {
        let plane = SketchPlane::GlobalXy;
        let json = serde_json::to_string(&plane).unwrap();
        assert_eq!(json, r#"{"kind":"global_xy"}"#);
        assert_eq!(serde_json::from_str::<SketchPlane>(&json).unwrap(), plane);
    }
}
