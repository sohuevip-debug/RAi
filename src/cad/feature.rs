use serde::{Deserialize, Serialize};

use super::sketch::{SketchDefinition, SketchPlane};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FeatureId(pub String);

impl FeatureId {
    pub fn new(value: impl Into<String>) -> Self { Self(value.into()) }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BodyId(pub String);

impl BodyId {
    pub fn new(value: impl Into<String>) -> Self { Self(value.into()) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParameterUnit {
    Millimeter,
    Centimeter,
    Meter,
    Degree,
    Radian,
    Unitless,
}

/// Expressions are persisted as source text; evaluation belongs to the later
/// parameter/expression subsystem and never happens implicitly in the UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum ParameterValue {
    Scalar { value: f64, unit: ParameterUnit },
    Integer(i64),
    Boolean(bool),
    Expression(String),
}

impl ParameterValue {
    pub fn validate_finite(&self, label: &str) -> Result<(), String> {
        match self {
            Self::Scalar { value, .. } if !value.is_finite() =>
                Err(format!("{label} must be finite.")),
            Self::Expression(source) if source.trim().is_empty() =>
                Err(format!("{label} expression must not be empty.")),
            _ => Ok(()),
        }
    }

    pub fn validate_positive(&self, label: &str) -> Result<(), String> {
        self.validate_finite(label)?;
        match self {
            Self::Scalar { value, .. } if *value <= 0.0 =>
                Err(format!("{label} must be greater than zero.")),
            Self::Integer(value) if *value <= 0 =>
                Err(format!("{label} must be greater than zero.")),
            Self::Expression(_) => Ok(()),
            _ => Ok(()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SketchLocalAxis {
    pub origin: [f64; 2],
    pub direction: [f64; 2],
}
impl SketchLocalAxis {
    pub fn validate(&self) -> Result<(), String> {
        if self.origin.iter().chain(self.direction.iter()).any(|v| !v.is_finite()) {
            return Err("Sketch-local Revolve axis must contain finite coordinates.".into());
        }
        if self.direction[0].hypot(self.direction[1]) <= 1.0e-10 {
            return Err("Sketch-local Revolve axis direction must not be zero.".into());
        }
        Ok(())
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AxisReference {
    pub origin: [f64; 3],
    pub direction: [f64; 3],
    /// None preserves legacy world-space axis semantics.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sketch_local: Option<SketchLocalAxis>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BooleanOperation {
    Union,
    Cut,
    Common,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TopologyReferenceKind {
    Face,
    Edge,
    Vertex,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TopologyReference {
    pub source_feature: FeatureId,
    pub kind: TopologyReferenceKind,
    /// Versioned geometric token; resolution must reject ambiguity. Not an OCCT TShape ID.
    pub persistent_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PocketExtent {
    #[default]
    Blind,
    ThroughAll,
    UpToFace,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FeatureDefinition {
    Sketch { sketch: SketchDefinition },
    Extrude {
        profile: FeatureId,
        distance: ParameterValue,
        #[serde(default)]
        symmetric: bool,
    },
    Revolve {
        profile: FeatureId,
        axis: AxisReference,
        angle: ParameterValue,
    },
    Hole {
        target: FeatureId,
        /// Local sketch plane used to orient and place the bore cutter.
        #[serde(default = "default_hole_plane")]
        plane: SketchPlane,
        center: [f64; 2],
        diameter: ParameterValue,
        depth: ParameterValue,
        #[serde(default)]
        extent: PocketExtent,
        /// Optional persistent planar face that terminates an UpToFace bore.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        termination_face: Option<TopologyReference>,
    },
    /// Shallow, larger-diameter seat cut on a planar frame.
    Counterbore {
        target: FeatureId,
        plane: SketchPlane,
        center: [f64; 2],
        diameter: ParameterValue,
        depth: ParameterValue,
    },
    /// Conical countersink seat cut, derived from a native pilot Hole.
    Countersink {
        target: FeatureId,
        plane: SketchPlane,
        center: [f64; 2],
        hole_diameter: ParameterValue,
        hole_depth: ParameterValue,
        outer_diameter: ParameterValue,
        included_angle: ParameterValue,
    },
    /// Removes material from the target solid along the inward normal of its
    /// sketch plane. GlobalXY preserves the legacy top-face (-Z) behavior.
    Pocket {
        target: FeatureId,
        profile: FeatureId,
        depth: ParameterValue,
        #[serde(default)]
        extent: PocketExtent,
        /// Required only for UpToFace; the reference must belong to target.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        termination_face: Option<TopologyReference>,
    },
    LinearPocketPattern { target: FeatureId, profile: FeatureId, depth: ParameterValue, count: u32, spacing: ParameterValue, direction: [f64; 2] },
    CircularPocketPattern { target: FeatureId, profile: FeatureId, depth: ParameterValue, count: u32, center: [f64; 2] },
    Sweep { profile: FeatureId, path: FeatureId },
    Loft {
        profiles: Vec<FeatureId>,
        #[serde(default)]
        offsets: Vec<[f64; 3]>,
        #[serde(default)]
        ruled: bool,
    },
    Boolean {
        target: FeatureId,
        tool: FeatureId,
        operation: BooleanOperation,
    },
    Fillet {
        source: FeatureId,
        radius: ParameterValue,
        edges: Vec<TopologyReference>,
    },
    Chamfer {
        source: FeatureId,
        distance: ParameterValue,
        edges: Vec<TopologyReference>,
    },
    Shell { source: FeatureId, thickness: ParameterValue, faces: Vec<TopologyReference> },
}

fn default_hole_plane() -> SketchPlane { SketchPlane::GlobalXy }

fn validate_sketch_plane_reference(plane: &SketchPlane) -> Result<(), String> {
    match plane {
        SketchPlane::Datum(id) if !id.trim().is_empty() => Ok(()),
        SketchPlane::Datum(_) => Err("Datum Plane reference ID must not be empty.".into()),
        _ => plane.validate(),
    }
}

impl FeatureDefinition {
    /// Parameter expressions persisted by this feature, for validation and dependency tracking.
    pub fn parameter_expressions(&self) -> Vec<&str> {
        use FeatureDefinition::*;
        let values: Vec<&ParameterValue> = match self {
            Extrude { distance, .. } => vec![distance],
            Revolve { angle, .. } => vec![angle],
            Pocket { depth, .. } | CircularPocketPattern { depth, .. } => vec![depth],
            Hole { diameter, depth, .. } | Counterbore { diameter, depth, .. } => vec![diameter, depth],
            Countersink { hole_diameter, hole_depth, outer_diameter, included_angle, .. } =>
                vec![hole_diameter, hole_depth, outer_diameter, included_angle],
            LinearPocketPattern { depth, spacing, .. } => vec![depth, spacing],
            Fillet { radius, .. } => vec![radius],
            Chamfer { distance, .. } => vec![distance],
            Shell { thickness, .. } => vec![thickness],
            _ => Vec::new(),
        };
        values.into_iter().filter_map(|value| match value {
            ParameterValue::Expression(source) => Some(source.as_str()),
            _ => None,
        }).collect()
    }

    /// Solid input preserved when this operation is suppressed. Sketch-based
    /// generators intentionally return None because they have no prior solid.
    pub fn suppressed_solid_predecessor(&self) -> Option<&FeatureId> {
        match self {
            Self::Hole { target, .. }
            | Self::Counterbore { target, .. }
            | Self::Countersink { target, .. }
            | Self::Pocket { target, .. }
            | Self::LinearPocketPattern { target, .. }
            | Self::CircularPocketPattern { target, .. }
            | Self::Boolean { target, .. } => Some(target),
            Self::Fillet { source, .. }
            | Self::Chamfer { source, .. }
            | Self::Shell { source, .. } => Some(source),
            _ => None,
        }
    }

    /// Atomically rebind persistent topology selections after an OCCT history transfer.
    /// Every reference sourced from `source_feature` must have one explicit replacement;
    /// missing, wrong-kind, or foreign replacements reject the whole feature edit.
    pub fn remap_topology_references(
        &mut self,
        source_feature: &FeatureId,
        result_feature: &FeatureId,
        replacements: &std::collections::BTreeMap<String, TopologyReference>,
    ) -> Result<usize, String> {
        fn remap_one(
            reference: &mut TopologyReference,
            source_feature: &FeatureId,
            result_feature: &FeatureId,
            replacements: &std::collections::BTreeMap<String, TopologyReference>,
        ) -> Result<bool, String> {
            if &reference.source_feature != source_feature { return Ok(false); }
            let replacement = replacements.get(&reference.persistent_name)
                .ok_or_else(|| format!("OCCT topology history has no unique replacement for '{}'", reference.persistent_name))?;
            if replacement.source_feature != *result_feature
                || replacement.kind != reference.kind
                || replacement.persistent_name.trim().is_empty()
            {
                return Err("OCCT topology replacement has a foreign feature, wrong kind, or empty persistent name.".into());
            }
            *reference = replacement.clone();
            Ok(true)
        }

        let mut candidate = self.clone();
        let mut changed = 0usize;
        let mut apply = |reference: &mut TopologyReference| -> Result<(), String> {
            changed += usize::from(remap_one(reference, source_feature, result_feature, replacements)?);
            Ok(())
        };
        match &mut candidate {
            Self::Hole { termination_face: Some(face), .. }
            | Self::Pocket { termination_face: Some(face), .. } => apply(face)?,
            Self::Fillet { edges, .. } | Self::Chamfer { edges, .. } => {
                for edge in edges { apply(edge)?; }
            }
            Self::Shell { faces, .. } => {
                for face in faces { apply(face)?; }
            }
            _ => {}
        }
        drop(apply);
        if changed > 0 && source_feature != result_feature {
            match &mut candidate {
                Self::Hole { target, .. } | Self::Pocket { target, .. } if target == source_feature =>
                    *target = result_feature.clone(),
                Self::Fillet { source, .. } | Self::Chamfer { source, .. } | Self::Shell { source, .. }
                    if source == source_feature => *source = result_feature.clone(),
                _ => {}
            }
        }
        candidate.validate()?;
        *self = candidate;
        Ok(changed)
    }

    pub fn dependencies(&self) -> Vec<FeatureId> {
        match self {
            Self::Sketch { .. } => Vec::new(),
            Self::Extrude { profile, .. } | Self::Revolve { profile, .. } =>
                vec![profile.clone()],
            Self::Hole { target, .. } | Self::Counterbore { target, .. } | Self::Countersink { target, .. } =>
                vec![target.clone()],
            Self::Pocket { target, profile, .. } | Self::LinearPocketPattern { target, profile, .. } | Self::CircularPocketPattern { target, profile, .. } =>
                vec![target.clone(), profile.clone()],
            Self::Sweep { profile, path } => vec![profile.clone(), path.clone()],
            Self::Loft { profiles, .. } => profiles.clone(),
            Self::Boolean { target, tool, .. } => vec![target.clone(), tool.clone()],
            Self::Fillet { source, .. } | Self::Chamfer { source, .. } | Self::Shell { source, .. } => vec![source.clone()],
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::Sketch { sketch } => sketch.validate(),
            Self::Extrude { distance, .. } => distance.validate_positive("extrude distance"),
            Self::Revolve { axis, angle, .. } => {
                if axis.origin.iter().chain(axis.direction.iter()).any(|v| !v.is_finite()) {
                    return Err("Revolve axis must contain finite coordinates.".into());
                }
                let length = axis.direction.iter().map(|v| v * v).sum::<f64>().sqrt();
                if length <= f64::EPSILON {
                    return Err("Revolve axis direction must not be zero.".into());
                }
                if let Some(local) = &axis.sketch_local { local.validate()?; }
                angle.validate_positive("revolve angle")
            }
            Self::Hole { target, plane, center, diameter, depth, extent, termination_face } => {
                validate_sketch_plane_reference(plane)?;
                if center.iter().any(|value| !value.is_finite()) {
                    return Err("Hole center coordinates must be finite.".into());
                }
                diameter.validate_positive("hole diameter")?;
                depth.validate_positive("hole depth")?;
                match (extent, termination_face) {
                    (PocketExtent::UpToFace, Some(face))
                        if face.kind == TopologyReferenceKind::Face
                            && &face.source_feature == target
                            && !face.persistent_name.trim().is_empty() => Ok(()),
                    (PocketExtent::UpToFace, _) => Err("Up To Face Hole requires a persistent Face reference on its target feature.".into()),
                    (_, Some(_)) => Err("Only Up To Face Hole may store a termination face.".into()),
                    (_, None) => Ok(()),
                }
            }
            Self::Counterbore { plane, center, diameter, depth, .. } => {
                validate_sketch_plane_reference(plane)?;
                if center.iter().any(|value| !value.is_finite()) {
                    return Err("Counterbore center coordinates must be finite.".into());
                }
                diameter.validate_positive("counterbore diameter")?;
                depth.validate_positive("counterbore depth")
            }
            Self::Countersink { plane, center, hole_diameter, hole_depth, outer_diameter, included_angle, .. } => {
                validate_sketch_plane_reference(plane)?;
                if center.iter().any(|value| !value.is_finite()) {
                    return Err("Countersink center coordinates must be finite.".into());
                }
                for (label, value, expected_unit) in [
                    ("pilot-hole diameter", hole_diameter, ParameterUnit::Millimeter),
                    ("pilot-hole depth", hole_depth, ParameterUnit::Millimeter),
                    ("outer diameter", outer_diameter, ParameterUnit::Millimeter),
                    ("included angle", included_angle, ParameterUnit::Degree),
                ] {
                    match value {
                        ParameterValue::Scalar { value, unit } if *unit == expected_unit
                            && value.is_finite() && *value > 0.0 => {}
                        ParameterValue::Expression(source) if !source.trim().is_empty() => {}
                        _ => return Err(format!("Countersink {label} has an invalid unit or value.")),
                    }
                }
                let scalar = |value: &ParameterValue, expected_unit: ParameterUnit| -> Result<Option<f64>, String> {
                    match value {
                        ParameterValue::Scalar { value, unit } if *unit == expected_unit => Ok(Some(*value)),
                        ParameterValue::Expression(_) => Ok(None),
                        _ => Err("Countersink scalar parameter unit mismatch.".into()),
                    }
                };
                let pilot = scalar(hole_diameter, ParameterUnit::Millimeter)?;
                let pilot_depth = scalar(hole_depth, ParameterUnit::Millimeter)?;
                let outer = scalar(outer_diameter, ParameterUnit::Millimeter)?;
                let angle = scalar(included_angle, ParameterUnit::Degree)?;
                if let (Some(pilot), Some(outer)) = (pilot, outer) {
                    if outer <= pilot + 1.0e-9 {
                        return Err("Countersink outer diameter must exceed pilot-hole diameter.".into());
                    }
                }
                if let (Some(pilot), Some(depth), Some(outer), Some(angle)) =
                    (pilot, pilot_depth, outer, angle) {
                    if !(0.0 < angle && angle < 180.0) {
                        return Err("Countersink included angle must be between 0 and 180 degrees.".into());
                    }
                    let cone_depth = (outer - pilot) * 0.5 / (angle.to_radians() * 0.5).tan();
                    if !cone_depth.is_finite() || cone_depth >= depth - 1.0e-9 {
                        return Err("Countersink cone depth must be less than its pilot-hole depth.".into());
                    }
                }
                Ok(())
            }
            Self::Pocket { target, depth, extent, termination_face, .. } => {
                depth.validate_positive("pocket depth")?;
                match (extent, termination_face) {
                    (PocketExtent::UpToFace, Some(face))
                        if face.kind == TopologyReferenceKind::Face
                            && &face.source_feature == target
                            && !face.persistent_name.trim().is_empty() => Ok(()),
                    (PocketExtent::UpToFace, _) => Err("Up To Face Pocket requires a persistent face reference on its target feature.".into()),
                    (_, Some(_)) => Err("Only Up To Face Pocket may store a termination face.".into()),
                    (_, None) => Ok(()),
                }
            },
            Self::CircularPocketPattern { depth, count, center, .. } => {
                depth.validate_positive("circular pattern pocket depth")?;
                if !(2..=128).contains(count) { return Err("Circular Pocket Pattern count must be between 2 and 128.".into()); }
                if center.iter().any(|value| !value.is_finite()) { return Err("Circular Pocket Pattern center must be finite.".into()); }
                Ok(())
            }
            Self::LinearPocketPattern { depth, count, spacing, direction, .. } => {
                depth.validate_positive("pattern pocket depth")?;
                spacing.validate_positive("linear pattern spacing")?;
                if !(2..=128).contains(count) { return Err("Linear Pocket Pattern count must be between 2 and 128.".into()); }
                if direction.iter().any(|value| !value.is_finite()) || (direction[0].hypot(direction[1]) - 1.0).abs() > 1.0e-6 {
                    return Err("Linear Pocket Pattern direction must be a normalized finite XY vector.".into());
                }
                match spacing { ParameterValue::Scalar { unit: ParameterUnit::Millimeter, .. } | ParameterValue::Expression(_) => Ok(()), _ => Err("Linear Pocket Pattern spacing must be in millimeters.".into()) }
            },
            Self::Sweep { .. } => Ok(()),
            Self::Loft { profiles, .. } if profiles.len() < 2 =>
                Err("Loft requires at least two profile features.".into()),
            Self::Loft { profiles, offsets, .. } if offsets.len() != profiles.len() =>
                Err("Loft requires one placement offset per profile.".into()),
            Self::Loft { offsets, .. } if offsets.iter().flatten().any(|value| !value.is_finite()) =>
                Err("Loft placement offsets must be finite.".into()),
            Self::Loft { offsets, .. } if offsets.iter().all(|offset| *offset == offsets[0]) =>
                Err("Loft profiles must occupy distinct section placements.".into()),
            Self::Loft { .. } => Ok(()),
            Self::Boolean { target, tool, .. } if target == tool =>
                Err("Boolean target and tool must be different features.".into()),
            Self::Boolean { .. } => Ok(()),
            Self::Fillet { source, radius, edges } => {
                radius.validate_positive("fillet radius")?;
                validate_topology_references(source, edges)
            }
            Self::Chamfer { source, distance, edges } => {
                distance.validate_positive("chamfer distance")?;
                validate_topology_references(source, edges)
            }
            Self::Shell { source, thickness, faces } => {
                thickness.validate_finite("shell thickness")?;
                if matches!(thickness, ParameterValue::Scalar { value, .. } if value.abs() <= 1.0e-9) { return Err("shell thickness must be non-zero".into()); }
                validate_face_references(source, faces)
            }
        }
    }
}

fn validate_face_references(source: &FeatureId, faces: &[TopologyReference]) -> Result<(), String> {
    if faces.is_empty() { return Err("Shell requires at least one persistent face reference.".into()); }
    let mut unique = std::collections::HashSet::with_capacity(faces.len());
    for face in faces {
        if face.kind != TopologyReferenceKind::Face || face.persistent_name.trim().is_empty() || &face.source_feature != source {
            return Err("Shell contains an invalid or foreign persistent face reference.".into());
        }
        if !unique.insert(face.persistent_name.as_str()) {
            return Err("Shell contains a duplicate persistent face reference.".into());
        }
    }
    Ok(())
}

fn validate_topology_references(source: &FeatureId, edges: &[TopologyReference]) -> Result<(), String> {
    if edges.is_empty() {
        return Err("Fillet/chamfer requires at least one persistent edge reference.".into());
    }
    let mut unique = std::collections::HashSet::with_capacity(edges.len());
    for edge in edges {
        if edge.kind != TopologyReferenceKind::Edge
            || edge.persistent_name.trim().is_empty()
            || &edge.source_feature != source
        {
            return Err("Fillet/chamfer contains an invalid or foreign persistent edge reference.".into());
        }
        if !unique.insert(edge.persistent_name.as_str()) {
            return Err("Fillet/chamfer contains a duplicate persistent edge reference.".into());
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeatureNode {
    pub id: FeatureId,
    pub body: BodyId,
    pub name: String,
    pub definition: FeatureDefinition,
    #[serde(default)]
    pub suppressed: bool,
    #[serde(default)]
    pub state: super::document::FeatureState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_pocket_documents_default_to_blind_extent() {
        let definition: FeatureDefinition = serde_json::from_str(
            r#"{"type":"pocket","target":"base","profile":"sketch","depth":{"kind":"scalar","value":{"value":5.0,"unit":"millimeter"}}}"#
        ).unwrap();
        assert!(matches!(
            definition,
            FeatureDefinition::Pocket { extent: PocketExtent::Blind, .. }
        ));
    }

    #[test]
    fn up_to_face_pocket_requires_a_persistent_face_on_its_target() {
        let target = FeatureId::new("base");
        let depth = ParameterValue::Scalar { value: 1.0, unit: ParameterUnit::Millimeter };
        let face = TopologyReference {
            source_feature: target.clone(),
            kind: TopologyReferenceKind::Face,
            persistent_name: r#"rai-face-v1:{"center":[0,0,0],"area_quanta":1}"#.into(),
        };
        let valid = FeatureDefinition::Pocket {
            target: target.clone(), profile: FeatureId::new("sketch"), depth: depth.clone(),
            extent: PocketExtent::UpToFace, termination_face: Some(face.clone()),
        };
        assert!(valid.validate().is_ok());
        let missing = FeatureDefinition::Pocket {
            target: target.clone(), profile: FeatureId::new("sketch"), depth: depth.clone(),
            extent: PocketExtent::UpToFace, termination_face: None,
        };
        assert!(missing.validate().is_err());
        let foreign = FeatureDefinition::Pocket {
            target, profile: FeatureId::new("sketch"), depth,
            extent: PocketExtent::UpToFace,
            termination_face: Some(TopologyReference { source_feature: FeatureId::new("other"), ..face }),
        };
        assert!(foreign.validate().is_err());
    }

    #[test]
    fn hole_definition_validates_parameters_and_roundtrips() {
        let hole = FeatureDefinition::Hole {
            target: FeatureId::new("base"),
            plane: SketchPlane::GlobalXy,
            center: [5.0, 7.0],
            diameter: ParameterValue::Scalar { value: 6.0, unit: ParameterUnit::Millimeter },
            depth: ParameterValue::Scalar { value: 12.0, unit: ParameterUnit::Millimeter },
            extent: PocketExtent::Blind,
            termination_face: None,
        };
        assert!(hole.validate().is_ok());
        let json = serde_json::to_string(&hole).unwrap();
        let restored: FeatureDefinition = serde_json::from_str(&json).unwrap();
        assert_eq!(restored, hole);
        let invalid_center = FeatureDefinition::Hole { center: [f64::NAN, 0.0], ..hole.clone() };
        assert!(invalid_center.validate().is_err());
        let unsupported_extent = FeatureDefinition::Hole { extent: PocketExtent::UpToFace, ..hole };
        assert!(unsupported_extent.validate().is_err());
    }

    #[test]
    fn up_to_face_hole_requires_matching_persistent_face_identity() {
        let target = FeatureId::new("base");
        let valid = FeatureDefinition::Hole {
            target: target.clone(),
            plane: SketchPlane::GlobalXy,
            center: [5.0, 5.0],
            diameter: ParameterValue::Scalar { value: 4.0, unit: ParameterUnit::Millimeter },
            depth: ParameterValue::Scalar { value: 1.0, unit: ParameterUnit::Millimeter },
            extent: PocketExtent::UpToFace,
            termination_face: Some(TopologyReference {
                source_feature: target.clone(),
                kind: TopologyReferenceKind::Face,
                persistent_name: "face:v1:top".into(),
            }),
        };
        assert!(valid.validate().is_ok());
        let wrong_source = FeatureDefinition::Hole {
            termination_face: Some(TopologyReference {
                source_feature: FeatureId::new("old-tip"),
                kind: TopologyReferenceKind::Face,
                persistent_name: "face:v1:top".into(),
            }),
            ..valid
        };
        assert!(wrong_source.validate().is_err());
    }

    #[test]
    fn hole_placed_plane_is_validated_and_legacy_documents_default_to_global_xy() {
        let hole = FeatureDefinition::Hole {
            target: FeatureId::new("base"),
            plane: SketchPlane::Placed {
                origin: [20.0, 0.0, 0.0],
                u_axis: [0.0, 1.0, 0.0],
                v_axis: [0.0, 0.0, 1.0],
            },
            center: [10.0, 10.0],
            diameter: ParameterValue::Scalar { value: 6.0, unit: ParameterUnit::Millimeter },
            depth: ParameterValue::Scalar { value: 5.0, unit: ParameterUnit::Millimeter },
            extent: PocketExtent::Blind,
            termination_face: None,
        };
        assert!(hole.validate().is_ok());
        let mut legacy = serde_json::to_value(&hole).unwrap();
        legacy.as_object_mut().unwrap().remove("plane");
        let restored: FeatureDefinition = serde_json::from_value(legacy).unwrap();
        assert!(matches!(restored, FeatureDefinition::Hole { plane: SketchPlane::GlobalXy, .. }));
        let invalid = FeatureDefinition::Hole {
            plane: SketchPlane::Placed {
                origin: [0.0, 0.0, 0.0],
                u_axis: [2.0, 0.0, 0.0],
                v_axis: [0.0, 1.0, 0.0],
            },
            ..hole
        };
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn modifier_definitions_reject_duplicate_persistent_topology_references() {
        let source = FeatureId::new("base");
        let edge = TopologyReference {
            source_feature: source.clone(),
            kind: TopologyReferenceKind::Edge,
            persistent_name: "rai-edge-v2:duplicate".into(),
        };
        let face = TopologyReference {
            source_feature: source.clone(),
            kind: TopologyReferenceKind::Face,
            persistent_name: "rai-face-v1:duplicate".into(),
        };
        let radius = ParameterValue::Scalar {
            value: 1.0, unit: ParameterUnit::Millimeter,
        };
        let fillet = FeatureDefinition::Fillet {
            source: source.clone(), radius: radius.clone(),
            edges: vec![edge.clone(), edge],
        };
        let chamfer = FeatureDefinition::Chamfer {
            source: source.clone(), distance: radius.clone(),
            edges: {
                let reference = TopologyReference {
                    source_feature: source.clone(),
                    kind: TopologyReferenceKind::Edge,
                    persistent_name: "rai-edge-v2:duplicate".into(),
                };
                vec![reference.clone(), reference]
            },
        };
        let shell = FeatureDefinition::Shell {
            source, thickness: radius, faces: vec![face.clone(), face],
        };
        assert!(fillet.validate().unwrap_err().contains("duplicate"));
        assert!(chamfer.validate().unwrap_err().contains("duplicate"));
        assert!(shell.validate().unwrap_err().contains("duplicate"));
    }

    #[test]
    fn through_all_pocket_extent_roundtrips() {
        let definition = FeatureDefinition::Pocket {
            target: FeatureId::new("base"),
            profile: FeatureId::new("sketch"),
            depth: ParameterValue::Scalar { value: 1.0, unit: ParameterUnit::Millimeter },
            extent: PocketExtent::ThroughAll,
            termination_face: None,
        };
        let json = serde_json::to_string(&definition).unwrap();
        let restored: FeatureDefinition = serde_json::from_str(&json).unwrap();
        assert_eq!(restored, definition);
    }
    #[test]
    fn countersink_definition_validates_dimensions_angle_and_plane() {
        let valid = FeatureDefinition::Countersink {
            target: FeatureId::new("pilot-hole"),
            plane: SketchPlane::GlobalXy,
            center: [5.0, 6.0],
            hole_diameter: ParameterValue::Scalar { value: 4.0, unit: ParameterUnit::Millimeter },
            hole_depth: ParameterValue::Scalar { value: 8.0, unit: ParameterUnit::Millimeter },
            outer_diameter: ParameterValue::Scalar { value: 8.0, unit: ParameterUnit::Millimeter },
            included_angle: ParameterValue::Scalar { value: 90.0, unit: ParameterUnit::Degree },
        };
        assert!(valid.validate().is_ok());
        assert!(FeatureDefinition::Countersink {
            outer_diameter: ParameterValue::Scalar { value: 3.0, unit: ParameterUnit::Millimeter },
            ..valid.clone()
        }.validate().is_err());
        assert!(FeatureDefinition::Countersink {
            included_angle: ParameterValue::Scalar { value: 180.0, unit: ParameterUnit::Degree },
            ..valid.clone()
        }.validate().is_err());
        assert!(FeatureDefinition::Countersink {
            included_angle: ParameterValue::Scalar { value: 90.0, unit: ParameterUnit::Millimeter },
            ..valid.clone()
        }.validate().is_err());
        assert!(FeatureDefinition::Countersink {
            hole_depth: ParameterValue::Scalar { value: 1.0, unit: ParameterUnit::Millimeter },
            ..valid
        }.validate().is_err());
    }

    #[test]
    fn counterbore_definition_validates_plane_dimensions_and_finite_center() {
        let valid = FeatureDefinition::Counterbore {
            target: FeatureId::new("hole-feature"),
            plane: SketchPlane::GlobalXy,
            center: [4.0, 5.0],
            diameter: ParameterValue::Scalar { value: 10.0, unit: ParameterUnit::Millimeter },
            depth: ParameterValue::Scalar { value: 2.0, unit: ParameterUnit::Millimeter },
        };
        assert!(valid.validate().is_ok());
        assert!(FeatureDefinition::Counterbore {
            center: [f64::NAN, 0.0], ..valid.clone()
        }.validate().is_err());
        assert!(FeatureDefinition::Counterbore {
            diameter: ParameterValue::Scalar { value: 0.0, unit: ParameterUnit::Millimeter },
            ..valid.clone()
        }.validate().is_err());
        assert!(FeatureDefinition::Counterbore {
            depth: ParameterValue::Scalar { value: -1.0, unit: ParameterUnit::Millimeter },
            ..valid
        }.validate().is_err());
    }



    #[test]
    fn topology_reference_rebinding_is_atomic_and_feature_scoped() {
        let source = FeatureId::new("base");
        let result = FeatureId::new("fillet");
        let old_a = TopologyReference {
            source_feature: source.clone(), kind: TopologyReferenceKind::Edge,
            persistent_name: "rai-edge-v2:a".into(),
        };
        let old_b = TopologyReference { persistent_name: "rai-edge-v2:b".into(), ..old_a.clone() };
        let mut definition = FeatureDefinition::Chamfer {
            source: source.clone(),
            distance: ParameterValue::Scalar { value: 1.0, unit: ParameterUnit::Millimeter },
            edges: vec![old_a.clone(), old_b.clone()],
        };
        let partial = std::collections::BTreeMap::from([(
            old_a.persistent_name.clone(), TopologyReference {
                source_feature: result.clone(), kind: TopologyReferenceKind::Edge,
                persistent_name: "rai-edge-v2:new-a".into(),
            },
        )]);
        let original = definition.clone();
        assert!(definition.remap_topology_references(&source, &result, &partial).is_err());
        assert_eq!(definition, original, "a partial history transfer must not mutate the feature");

        let complete = std::collections::BTreeMap::from([
            (old_a.persistent_name.clone(), TopologyReference {
                source_feature: result.clone(), kind: TopologyReferenceKind::Edge,
                persistent_name: "rai-edge-v2:new-a".into(),
            }),
            (old_b.persistent_name.clone(), TopologyReference {
                source_feature: result.clone(), kind: TopologyReferenceKind::Edge,
                persistent_name: "rai-edge-v2:new-b".into(),
            }),
        ]);
        assert_eq!(definition.remap_topology_references(&source, &result, &complete).unwrap(), 2);
        assert!(matches!(&definition, FeatureDefinition::Chamfer { edges, .. }
            if edges.iter().all(|edge| edge.source_feature == result)
                && edges.iter().any(|edge| edge.persistent_name == "rai-edge-v2:new-a")
                && edges.iter().any(|edge| edge.persistent_name == "rai-edge-v2:new-b")));
    }

}
