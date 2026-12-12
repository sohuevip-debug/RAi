use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

use super::feature::{BodyId, FeatureDefinition, FeatureId, FeatureNode, ParameterUnit, ParameterValue, PocketExtent};
use super::sketch::{DatumPlane, DatumPlaneAttachment, SketchPlane};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CadLengthUnit {
    Millimeter,
    Centimeter,
    Meter,
    Inch,
    Foot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FeatureState {
    #[default]
    Dirty,
    UpToDate,
    Suppressed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Body {
    pub id: BodyId,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tip: Option<FeatureId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CadDocument {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub revision: u64,
    pub length_unit: CadLengthUnit,
    /// Named parameter expressions, evaluated in dependency order during recompute.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub parameters: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub datum_planes: BTreeMap<String, DatumPlane>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub datum_plane_attachments: BTreeMap<String, DatumPlaneAttachment>,
    #[serde(default)]
    pub bodies: BTreeMap<BodyId, Body>,
    #[serde(default)]
    pub features: BTreeMap<FeatureId, FeatureNode>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CadDocumentError {
    pub code: &'static str,
    pub message: String,
}

impl std::fmt::Display for CadDocumentError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for CadDocumentError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecomputePlan {
    pub ordered_features: Vec<FeatureId>,
    pub skipped_suppressed: Vec<FeatureId>,
}

/// A dependency-closed partial recompute plan rooted at one or more changed features.
/// Active affected nodes are topologically ordered; required_inputs identify
/// unaffected upstream outputs reused by the incremental OCCT evaluator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecomputeScopePlan {
    /// All requested change roots, sorted and deduplicated for deterministic plans.
    pub changed_features: Vec<FeatureId>,
    /// Backward-compatible primary root (the first sorted changed feature).
    pub changed_feature: FeatureId,
    pub ordered_features: Vec<FeatureId>,
    pub required_inputs: Vec<FeatureId>,
    pub skipped_suppressed: Vec<FeatureId>,
}

impl CadDocument {
    pub fn new(id: impl Into<String>, name: impl Into<String>, length_unit: CadLengthUnit) -> Self {
        Self {
            schema_version: super::NATIVE_DOCUMENT_SCHEMA_VERSION,
            id: id.into(),
            name: name.into(),
            revision: 0,
            length_unit,
            parameters: BTreeMap::new(),
            datum_planes: BTreeMap::new(),
            datum_plane_attachments: BTreeMap::new(),
            bodies: BTreeMap::new(),
            features: BTreeMap::new(),
        }
    }

    /// Serialize only the versioned native document data; OCCT handles and
    /// viewport caches are intentionally not part of this format.
    pub fn to_json(&self) -> Result<String, CadDocumentError> {
        self.validate()?;
        serde_json::to_string_pretty(self).map_err(|error| CadDocumentError {
            code: "DOCUMENT_SERIALIZATION_FAILED",
            message: error.to_string(),
        })
    }

    /// Load a native document and validate its schema and feature graph before
    /// making it available to the application.
    pub fn from_json(source: &str) -> Result<Self, CadDocumentError> {
        let document: Self = serde_json::from_str(source).map_err(|error| CadDocumentError {
            code: "DOCUMENT_DESERIALIZATION_FAILED",
            message: error.to_string(),
        })?;
        document.validate()?;
        Ok(document)
    }

    /// Evaluate named parameters in dependency order. Forward references are
    /// supported; unresolved references and cycles fail deterministically.
    pub fn resolved_parameter_quantities(&self) -> Result<BTreeMap<String, super::expression::ExpressionQuantity>, String> {
        let mut pending = self.parameters.clone();
        let mut resolved = BTreeMap::new();
        while !pending.is_empty() {
            let before = pending.len();
            let keys: Vec<String> = pending.keys().cloned().collect();
            for key in keys {
                let source = pending.get(&key).expect("key collected from map");
                if let Ok(value) = super::expression::evaluate_quantity(source, &resolved) {
                    resolved.insert(key.clone(), value);
                    pending.remove(&key);
                }
            }
            if pending.len() == before {
                let names = pending.keys().cloned().collect::<Vec<_>>().join(", ");
                let details = pending.iter().map(|(name, source)| format!("{name} = {source}")).collect::<Vec<_>>().join("; ");
                return Err(format!("参数表达式无法解析（未知引用、量纲不匹配或循环依赖）：{names} [{details}]"));
            }
        }
        Ok(resolved)
    }

    /// Backwards-compatible value-only projection of named parameters.
    /// New modeling code should use resolved_parameter_quantities() to preserve units.
    pub fn resolved_parameters(&self) -> Result<BTreeMap<String, f64>, String> {
        Ok(self.resolved_parameter_quantities()?.into_iter()
            .map(|(name, quantity)| (name, quantity.value))
            .collect())
    }

    /// Resolve a Datum Plane through its attachment chain into a world-space frame.
    pub fn resolved_datum_plane(&self, id: &str) -> Result<DatumPlane, String> {
        fn resolve(document: &CadDocument, id: &str, visiting: &mut HashSet<String>) -> Result<DatumPlane, String> {
            if !visiting.insert(id.to_string()) {
                return Err(format!("Datum Plane attachment cycle includes '{}'.", id));
            }
            let plane = document.datum_planes.get(id)
                .ok_or_else(|| format!("Datum Plane '{}' does not exist.", id))?;
            let mut resolved = plane.clone();
            if let Some(attachment) = document.datum_plane_attachments.get(id) {
                if !attachment.offset_mm.is_finite() || !attachment.rotation_degrees.is_finite() {
                    return Err(format!("Datum Plane '{}' attachment offset and angle must be finite.", id));
                }
                let parent = resolve(document, &attachment.parent_id, visiting)?;
                let (_, _, _, normal) = parent.sketch_plane().frame()?;
                for axis in 0..3 {
                    resolved.origin[axis] = parent.origin[axis] + normal[axis] * attachment.offset_mm;
                }
                let angle = attachment.rotation_degrees.to_radians();
                let (sin, cos) = angle.sin_cos();
                resolved.u_axis = std::array::from_fn(|axis| {
                    parent.u_axis[axis] * cos + parent.v_axis[axis] * sin
                });
                resolved.v_axis = std::array::from_fn(|axis| {
                    parent.v_axis[axis] * cos - parent.u_axis[axis] * sin
                });
            }
            visiting.remove(id);
            resolved.validate()?;
            Ok(resolved)
        }
        resolve(self, id, &mut HashSet::new())
    }

    /// Datum planes affected by changing one plane, including all attached descendants.
    pub fn datum_plane_dependency_closure(&self, root: &str) -> BTreeSet<String> {
        let mut affected = BTreeSet::from([root.to_string()]);
        loop {
            let before = affected.len();
            for (child, attachment) in &self.datum_plane_attachments {
                if affected.contains(&attachment.parent_id) {
                    affected.insert(child.clone());
                }
            }
            if affected.len() == before { break; }
        }
        affected
    }

    pub fn validate(&self) -> Result<(), CadDocumentError> {
        let fail = |code, message: String| CadDocumentError { code, message };
        if self.schema_version != super::NATIVE_DOCUMENT_SCHEMA_VERSION {
            return Err(fail("DOCUMENT_SCHEMA_UNSUPPORTED", format!(
                "Expected schema {}, found {}.", super::NATIVE_DOCUMENT_SCHEMA_VERSION, self.schema_version
            )));
        }
        if self.id.trim().is_empty() || self.name.trim().is_empty() {
            return Err(fail("DOCUMENT_IDENTITY_INVALID", "Document ID and name must not be empty.".into()));
        }
        for (name, expression) in &self.parameters {
            if name.trim().is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return Err(fail("PARAMETER_NAME_INVALID", format!("Invalid parameter name '{}'.", name)));
            }
            if expression.trim().is_empty() {
                return Err(fail("PARAMETER_EXPRESSION_EMPTY", format!("Parameter '{}' has an empty expression.", name)));
            }
        }
        self.resolved_parameter_quantities().map_err(|message| fail("PARAMETER_EXPRESSION_INVALID", message))?;
        for (id, plane) in &self.datum_planes {
            if id != &plane.id {
                return Err(fail("DATUM_PLANE_ID_MISMATCH", format!("Datum Plane map key '{}' does not match its ID '{}'.", id, plane.id)));
            }
            plane.validate().map_err(|message| fail("DATUM_PLANE_INVALID", format!("Datum Plane '{}': {message}", id)))?;
        }
        for (id, attachment) in &self.datum_plane_attachments {
            if !self.datum_planes.contains_key(id) || !self.datum_planes.contains_key(&attachment.parent_id) {
                return Err(fail("DATUM_PLANE_ATTACHMENT_MISSING", format!(
                    "Datum Plane attachment '{}' references a missing child or parent plane '{}'.", id, attachment.parent_id
                )));
            }
            if id == &attachment.parent_id || !attachment.offset_mm.is_finite()
                || !attachment.rotation_degrees.is_finite()
            {
                return Err(fail("DATUM_PLANE_ATTACHMENT_INVALID", format!(
                    "Datum Plane attachment '{}' has a self-reference or non-finite offset/angle.", id
                )));
            }
        }
        for id in self.datum_plane_attachments.keys() {
            self.resolved_datum_plane(id).map_err(|message| fail("DATUM_PLANE_ATTACHMENT_INVALID", message))?;
        }
        for (id, body) in &self.bodies {
            if id != &body.id || id.0.trim().is_empty() || body.name.trim().is_empty() {
                return Err(fail("BODY_IDENTITY_INVALID", format!("Body map key or identity is invalid: '{}'.", id.0)));
            }
            if let Some(tip) = &body.tip {
                let Some(feature) = self.features.get(tip) else {
                    return Err(fail("BODY_TIP_MISSING", format!("Body '{}' references missing tip feature '{}'.", id.0, tip.0)));
                };
                if &feature.body != id {
                    return Err(fail("BODY_TIP_OWNER_MISMATCH", format!("Body '{}' tip '{}' belongs to another body.", id.0, tip.0)));
                }
                if matches!(&feature.definition, FeatureDefinition::Sketch { .. }) {
                    return Err(fail("BODY_TIP_NOT_SOLID", format!("Body '{}' tip '{}' is a Sketch, not a solid-producing feature.", id.0, tip.0)));
                }
                if feature.suppressed {
                    return Err(fail("BODY_TIP_SUPPRESSED", format!("Body '{}' cannot point at suppressed feature '{}'.", id.0, tip.0)));
                }
            }
        }
        for (id, feature) in &self.features {
            if id != &feature.id || id.0.trim().is_empty() || feature.name.trim().is_empty()
                || feature.name.chars().count() > 128
                || feature.name.chars().any(char::is_control)
            {
                return Err(fail("FEATURE_IDENTITY_INVALID", format!("Feature map key, ID, or name is invalid: '{}'.", id.0)));
            }
            if !self.bodies.contains_key(&feature.body) {
                return Err(fail("FEATURE_BODY_MISSING", format!("Feature '{}' references missing body '{}'.", id.0, feature.body.0)));
            }
            feature.definition.validate().map_err(|message| fail("FEATURE_DEFINITION_INVALID", format!("Feature '{}': {message}", id.0)))?;
            for source in feature.definition.parameter_expressions() {
                for reference in super::expression::referenced_identifiers(source) {
                    if !self.parameters.contains_key(&reference) {
                        return Err(fail("FEATURE_PARAMETER_REFERENCE_MISSING", format!(
                            "Feature '{}' references undefined parameter '{}'.", id.0, reference
                        )));
                    }
                }
            }
            let referenced_plane = match &feature.definition {
                FeatureDefinition::Sketch { sketch } => Some(&sketch.plane),
                FeatureDefinition::Hole { plane, .. }
                | FeatureDefinition::Counterbore { plane, .. }
                | FeatureDefinition::Countersink { plane, .. } => Some(plane),
                _ => None,
            };
            if let Some(SketchPlane::Datum(datum_id)) = referenced_plane {
                if datum_id.trim().is_empty() || !self.datum_planes.contains_key(datum_id) {
                    return Err(fail("DATUM_PLANE_MISSING", format!(
                        "Feature '{}' references missing or empty Datum Plane '{}'.", id.0, datum_id
                    )));
                }
            }
            let mut dependencies = HashSet::new();
            for dependency in feature.definition.dependencies() {
                if !dependencies.insert(dependency.clone()) {
                    return Err(fail("FEATURE_DEPENDENCY_DUPLICATE", format!("Feature '{}' repeats dependency '{}'.", id.0, dependency.0)));
                }
                if !self.features.contains_key(&dependency) {
                    return Err(fail("FEATURE_DEPENDENCY_MISSING", format!("Feature '{}' references missing feature '{}'.", id.0, dependency.0)));
                }
                if dependency == *id {
                    return Err(fail("FEATURE_DEPENDENCY_SELF", format!("Feature '{}' depends on itself.", id.0)));
                }
            }

            let is_sketch = |dependency: &FeatureId| {
                self.features.get(dependency).is_some_and(|node| {
                    matches!(&node.definition, FeatureDefinition::Sketch { .. })
                })
            };
            let is_solid = |dependency: &FeatureId| {
                self.features.get(dependency).is_some_and(|node| {
                    !matches!(&node.definition, FeatureDefinition::Sketch { .. })
                })
            };
            let type_error = match &feature.definition {
                FeatureDefinition::Sketch { .. } => None,
                FeatureDefinition::Extrude { profile, .. }
                | FeatureDefinition::Revolve { profile, .. } => {
                    (!is_sketch(profile)).then(|| format!("profile '{}' must reference a Sketch feature", profile.0))
                }
                FeatureDefinition::Hole { target, .. }
                | FeatureDefinition::Counterbore { target, .. }
                | FeatureDefinition::Countersink { target, .. } => {
                    (!is_solid(target)).then(|| format!("{} target '{}' must reference a solid-producing feature",
                        if matches!(&feature.definition, FeatureDefinition::Hole { .. }) { "Hole" } else if matches!(&feature.definition, FeatureDefinition::Countersink { .. }) { "Countersink" } else { "Counterbore" }, target.0))
                }
                FeatureDefinition::Pocket { target, profile, .. }
                | FeatureDefinition::LinearPocketPattern { target, profile, .. }
                | FeatureDefinition::CircularPocketPattern { target, profile, .. } => {
                    if !is_solid(target) {
                        Some(format!("target '{}' must reference a solid-producing feature", target.0))
                    } else if !is_sketch(profile) {
                        Some(format!("profile '{}' must reference a Sketch feature", profile.0))
                    } else { None }
                }
                FeatureDefinition::Sweep { profile, path } => {
                    if !is_sketch(profile) {
                        Some(format!("sweep profile '{}' must reference a Sketch feature", profile.0))
                    } else if !is_sketch(path) {
                        Some(format!("sweep path '{}' must reference a Sketch feature", path.0))
                    } else { None }
                }
                FeatureDefinition::Loft { profiles, .. } => {
                    profiles.iter().find(|profile| !is_sketch(profile)).map(|profile| {
                        format!("loft profile '{}' must reference a Sketch feature", profile.0)
                    })
                }
                FeatureDefinition::Boolean { target, tool, .. } => {
                    if !is_solid(target) {
                        Some(format!("Boolean target '{}' must reference a solid-producing feature", target.0))
                    } else if !is_solid(tool) {
                        Some(format!("Boolean tool '{}' must reference a solid-producing feature", tool.0))
                    } else { None }
                }
                FeatureDefinition::Fillet { source, .. }
                | FeatureDefinition::Chamfer { source, .. }
                | FeatureDefinition::Shell { source, .. } => {
                    (!is_solid(source)).then(|| format!("modifier source '{}' must reference a solid-producing feature", source.0))
                }
            };
            if let Some(message) = type_error {
                return Err(fail("FEATURE_DEPENDENCY_TYPE_MISMATCH", format!(
                    "Feature '{}': {message}.", id.0
                )));
            }
            if let FeatureDefinition::Counterbore {
                target, plane, center, diameter, depth,
            } = &feature.definition {
                let source = self.features.get(target).ok_or_else(|| fail(
                    "COUNTERBORE_SOURCE_MISSING",
                    format!("Counterbore '{}' references missing pilot Hole '{}'.", id.0, target.0),
                ))?;
                let FeatureDefinition::Hole {
                    plane: source_plane, center: source_center,
                    diameter: source_diameter, depth: source_depth, extent: PocketExtent::Blind, ..
                } = &source.definition else {
                    return Err(fail("COUNTERBORE_SOURCE_NOT_BLIND_HOLE",
                        format!("Counterbore '{}' must reference a Blind Hole feature.", id.0)));
                };
                let dimensions_match = match (source_diameter, source_depth, diameter, depth) {
                    (
                        ParameterValue::Scalar { value: pilot, unit: ParameterUnit::Millimeter },
                        ParameterValue::Scalar { value: pilot_depth, unit: ParameterUnit::Millimeter },
                        ParameterValue::Scalar { value: seat, unit: ParameterUnit::Millimeter },
                        ParameterValue::Scalar { value: seat_depth, unit: ParameterUnit::Millimeter },
                    ) => seat.is_finite() && *seat > *pilot
                        && seat_depth.is_finite() && *seat_depth > 0.0 && *seat_depth < *pilot_depth,
                    _ => false,
                };
                if source.body != feature.body || plane != source_plane || center != source_center || !dimensions_match {
                    return Err(fail("COUNTERBORE_SOURCE_PARAMETER_MISMATCH",
                        format!("Counterbore '{}' must match its source Hole placement and use a larger, shallower seat.", id.0)));
                }
            }
            if let FeatureDefinition::Countersink {
                target, plane, center, hole_diameter, hole_depth, ..
            } = &feature.definition {
                let source = self.features.get(target).ok_or_else(|| fail(
                    "COUNTERSINK_SOURCE_MISSING",
                    format!("Countersink '{}' references missing pilot Hole '{}'.", id.0, target.0),
                ))?;
                let FeatureDefinition::Hole {
                    plane: source_plane, center: source_center,
                    diameter: source_diameter, depth: source_depth, extent: PocketExtent::Blind, ..
                } = &source.definition else {
                    return Err(fail("COUNTERSINK_SOURCE_NOT_BLIND_HOLE",
                        format!("Countersink '{}' must reference a Blind Hole feature.", id.0)));
                };
                if source.body != feature.body || plane != source_plane || center != source_center
                    || hole_diameter != source_diameter || hole_depth != source_depth {
                    return Err(fail("COUNTERSINK_SOURCE_PARAMETER_MISMATCH",
                        format!("Countersink '{}' must preserve the source Hole's body, plane, center, diameter, and depth.", id.0)));
                }
            }

            for dependency in feature.definition.dependencies() {
                let dependency_node = &self.features[&dependency];
                if dependency_node.body != feature.body {
                    let is_boolean_tool = matches!(
                        &feature.definition,
                        FeatureDefinition::Boolean { tool, .. } if tool == &dependency
                    );
                    if !is_boolean_tool {
                        return Err(fail("FEATURE_DEPENDENCY_BODY_MISMATCH", format!(
                            "Feature '{}' and dependency '{}' must belong to the same Body.",
                            id.0, dependency.0
                        )));
                    }
                }
            }
            if let FeatureDefinition::Boolean { target, .. } = &feature.definition {
                if self.features.get(target).is_some_and(|node| node.body != feature.body) {
                    return Err(fail("BOOLEAN_TARGET_BODY_MISMATCH", format!(
                        "Boolean feature '{}' must belong to its target Body '{}'.",
                        id.0, target.0
                    )));
                }
            }
        }
        self.topological_order().map_err(|message| fail("FEATURE_GRAPH_CYCLE", message))?;
        Ok(())
    }

    pub fn recompute_plan(&self) -> Result<RecomputePlan, CadDocumentError> {
        self.validate()?;
        let ordered = self.topological_order().map_err(|message| CadDocumentError {
            code: "FEATURE_GRAPH_CYCLE", message,
        })?;
        let mut ordered_features = Vec::new();
        let mut skipped_suppressed = Vec::new();
        for id in ordered {
            let feature = &self.features[&id];
            if feature.suppressed {
                if feature.definition.suppressed_solid_predecessor().is_none() {
                    return Err(CadDocumentError {
                        code: "FEATURE_CANNOT_BE_SUPPRESSED",
                        message: format!(
                            "Feature '{}' has no prior solid input and cannot be evaluated as a suppressed pass-through.",
                            id.0
                        ),
                    });
                }
                skipped_suppressed.push(id.clone());
            }
            // Suppressed solid operations remain in evaluation order as
            // pass-through nodes so downstream features keep stable references.
            ordered_features.push(id);
        }
        Ok(RecomputePlan { ordered_features, skipped_suppressed })
    }

    /// Build a dependency-closed partial recompute scope for one changed feature.
    pub fn recompute_scope_from(&self, changed: &FeatureId) -> Result<RecomputeScopePlan, CadDocumentError> {
        self.recompute_scope_from_many(std::slice::from_ref(changed))
    }

    /// Build one incremental recompute scope for a batch of changed features.
    ///
    /// This is important for multi-parameter edits and cross-Body Boolean graphs:
    /// shared downstream consumers are evaluated once, and unaffected upstream
    /// outputs are returned as reusable inputs. Roots and outputs are deterministic.
    pub fn recompute_scope_from_many(
        &self,
        changed: &[FeatureId],
    ) -> Result<RecomputeScopePlan, CadDocumentError> {
        self.validate()?;
        let changed_features: BTreeSet<FeatureId> = changed.iter().cloned().collect();
        if changed_features.is_empty() {
            return Err(CadDocumentError {
                code: "FEATURE_CHANGE_SET_EMPTY",
                message: "At least one changed feature is required to plan recompute.".into(),
            });
        }
        for id in &changed_features {
            if !self.features.contains_key(id) {
                return Err(CadDocumentError {
                    code: "FEATURE_NOT_FOUND",
                    message: format!("Cannot plan recompute for missing feature '{}'.", id.0),
                });
            }
        }

        let mut dependents: HashMap<FeatureId, Vec<FeatureId>> = HashMap::new();
        for (id, feature) in &self.features {
            for dependency in feature.definition.dependencies() {
                dependents.entry(dependency).or_default().push(id.clone());
            }
        }

        let mut affected = BTreeSet::new();
        let mut queue: VecDeque<FeatureId> = changed_features.iter().cloned().collect();
        while let Some(id) = queue.pop_front() {
            if !affected.insert(id.clone()) { continue; }
            if let Some(next) = dependents.get(&id) {
                queue.extend(next.iter().cloned());
            }
        }

        let topological = self.topological_order().map_err(|message| CadDocumentError {
            code: "FEATURE_GRAPH_CYCLE", message,
        })?;
        let mut ordered_features = Vec::new();
        let mut skipped_suppressed = Vec::new();
        let mut required_inputs = BTreeSet::new();
        for id in topological {
            let Some(feature) = self.features.get(&id) else { continue; };
            if affected.contains(&id) {
                if feature.suppressed {
                    skipped_suppressed.push(id.clone());
                }
                for dependency in feature.definition.dependencies() {
                    self.features.get(&dependency).ok_or_else(|| CadDocumentError {
                        code: "FEATURE_DEPENDENCY_MISSING",
                        message: format!("Feature '{}' references missing feature '{}'.", id.0, dependency.0),
                    })?;
                    if !affected.contains(&dependency) {
                        required_inputs.insert(dependency);
                    }
                }
                ordered_features.push(id);
            }
        }

        let primary = changed_features.iter().next().cloned()
            .expect("non-empty change set was checked above");
        Ok(RecomputeScopePlan {
            changed_features: changed_features.into_iter().collect(),
            changed_feature: primary,
            ordered_features,
            required_inputs: required_inputs.into_iter().collect(),
            skipped_suppressed,
        })
    }

    /// Marks one feature and all transitive dependents dirty after an input edit.
    pub fn mark_dirty_from(&mut self, changed: &FeatureId) -> Result<Vec<FeatureId>, CadDocumentError> {
        self.mark_dirty_from_many(std::slice::from_ref(changed))
    }

    /// Invalidate the union of dependent closures for a batch of changed features.
    /// Shared descendants are visited once, and suppressed nodes remain suppressed.
    /// Rebind every downstream persistent topology selection using one completed
    /// OCCT history transfer. The document update is atomic: missing/ambiguous
    /// replacements or invalid resulting references leave the original untouched.
    /// Collect all persistent topology selections currently sourced from one feature.
    /// The result is deterministic and contains each stored selection exactly once.
    pub fn topology_reference_bindings_for_source(
        &self,
        source_feature: &FeatureId,
    ) -> Vec<(FeatureId, super::feature::TopologyReference)> {
        let mut bindings = BTreeMap::new();
        for node in self.features.values() {
            let mut collect = |reference: &super::feature::TopologyReference| {
                if &reference.source_feature == source_feature {
                    bindings.entry((node.id.clone(), reference.persistent_name.clone()))
                        .or_insert_with(|| reference.clone());
                }
            };
            match &node.definition {
                FeatureDefinition::Hole { termination_face: Some(face), .. }
                | FeatureDefinition::Pocket { termination_face: Some(face), .. } => collect(face),
                FeatureDefinition::Fillet { edges, .. } | FeatureDefinition::Chamfer { edges, .. } =>
                    edges.iter().for_each(&mut collect),
                FeatureDefinition::Shell { faces, .. } => faces.iter().for_each(&mut collect),
                _ => {}
            }
        }
        bindings.into_iter().map(|((owner, _), reference)| (owner, reference)).collect()
    }

    /// Collect each distinct persistent selection once, without losing its owning feature.
    pub fn topology_references_for_source(
        &self,
        source_feature: &FeatureId,
    ) -> Vec<super::feature::TopologyReference> {
        let mut references = BTreeMap::new();
        for (_, reference) in self.topology_reference_bindings_for_source(source_feature) {
            references.entry(reference.persistent_name.clone()).or_insert(reference);
        }
        references.into_values().collect()
    }

    pub fn remap_topology_references(
        &mut self,
        source_feature: &FeatureId,
        result_feature: &FeatureId,
        replacements: &BTreeMap<String, super::feature::TopologyReference>,
    ) -> Result<usize, CadDocumentError> {
        let fail = |code, message: String| CadDocumentError { code, message };
        if !self.features.contains_key(source_feature) || !self.features.contains_key(result_feature) {
            return Err(fail("TOPOLOGY_REMAP_FEATURE_INVALID", format!(
                "Topology remap requires existing source '{}' and result '{}' features.",
                source_feature.0, result_feature.0
            )));
        }
        if replacements.is_empty() {
            return Err(fail("TOPOLOGY_REMAP_EMPTY", "OCCT history transfer produced no replacement references.".into()));
        }
        let affected_owners: BTreeSet<_> = self.topology_reference_bindings_for_source(source_feature)
            .into_iter().filter(|(owner, _)| owner != result_feature)
            .map(|(owner, _)| owner).collect();
        let chained_owners: Vec<_> = affected_owners.iter().filter(|owner| {
            self.topology_reference_bindings_for_source(owner)
                .iter().any(|(downstream, _)| downstream != *owner)
        }).map(|owner| owner.0.clone()).collect();
        if !chained_owners.is_empty() {
            return Err(fail("TOPOLOGY_REMAP_CHAIN_UNSUPPORTED", format!(
                "Topology remap would change downstream feature outputs {:?}; multi-stage history composition is not available.",
                chained_owners
            )));
        }

        let mut candidate = self.clone();
        let mut changed_features = Vec::new();
        let mut changed_references = 0usize;
        for (id, node) in &mut candidate.features {
            // The result feature's own selections are inputs to the OCCT builder
            // that produced this result. They must stay bound to the source shape;
            // only downstream consumers are migrated to the result topology.
            if id == result_feature { continue; }
            let changed = node.definition.remap_topology_references(
                source_feature, result_feature, replacements,
            ).map_err(|message| fail("TOPOLOGY_REMAP_REJECTED", format!(
                "Feature '{}' topology remap rejected: {message}", id.0
            )))?;
            if changed > 0 {
                changed_features.push(id.clone());
                changed_references += changed;
            }
        }
        if changed_references == 0 { return Ok(0); }
        candidate.mark_dirty_from_many(&changed_features)?;
        candidate.revision = candidate.revision.checked_add(1)
            .ok_or_else(|| fail("DOCUMENT_REVISION_OVERFLOW", "Document revision overflowed during topology remap.".into()))?;
        candidate.validate()?;
        *self = candidate;
        Ok(changed_references)
    }

    pub fn mark_dirty_from_many(
        &mut self,
        changed: &[FeatureId],
    ) -> Result<Vec<FeatureId>, CadDocumentError> {
        let roots: BTreeSet<FeatureId> = changed.iter().cloned().collect();
        if roots.is_empty() {
            return Err(CadDocumentError {
                code: "FEATURE_CHANGE_SET_EMPTY",
                message: "At least one changed feature is required for invalidation.".into(),
            });
        }
        for id in &roots {
            if !self.features.contains_key(id) {
                return Err(CadDocumentError {
                    code: "FEATURE_NOT_FOUND",
                    message: format!("Cannot invalidate missing feature '{}'.", id.0),
                });
            }
        }

        let mut dependents: HashMap<FeatureId, Vec<FeatureId>> = HashMap::new();
        for (id, feature) in &self.features {
            for dependency in feature.definition.dependencies() {
                dependents.entry(dependency).or_default().push(id.clone());
            }
        }
        let mut queue: VecDeque<FeatureId> = roots.into_iter().collect();
        let mut visited = BTreeSet::new();
        while let Some(id) = queue.pop_front() {
            if !visited.insert(id.clone()) { continue; }
            if let Some(feature) = self.features.get_mut(&id) {
                if !feature.suppressed {
                    feature.state = FeatureState::Dirty;
                    feature.last_error = None;
                } else {
                    feature.state = FeatureState::Suppressed;
                }
            }
            if let Some(next) = dependents.get(&id) {
                queue.extend(next.iter().cloned());
            }
        }
        Ok(visited.into_iter().collect())
    }

    fn topological_order(&self) -> Result<Vec<FeatureId>, String> {
        let mut indegree: BTreeMap<FeatureId, usize> =
            self.features.keys().cloned().map(|id| (id, 0)).collect();
        let mut dependents: HashMap<FeatureId, Vec<FeatureId>> = HashMap::new();
        for (id, feature) in &self.features {
            for dependency in feature.definition.dependencies() {
                *indegree.get_mut(id).expect("feature key exists") += 1;
                dependents.entry(dependency).or_default().push(id.clone());
            }
        }
        let mut ready: BTreeSet<FeatureId> = indegree.iter()
            .filter_map(|(id, count)| (*count == 0).then_some(id.clone()))
            .collect();
        let mut ordered = Vec::with_capacity(self.features.len());
        while let Some(id) = ready.pop_first() {
            ordered.push(id.clone());
            if let Some(next) = dependents.get(&id) {
                for dependent in next {
                    let count = indegree.get_mut(dependent).expect("dependent key exists");
                    *count -= 1;
                    if *count == 0 { ready.insert(dependent.clone()); }
                }
            }
        }
        if ordered.len() != self.features.len() {
            return Err("Feature dependency graph contains a cycle.".into());
        }
        Ok(ordered)
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::cad::{
        BooleanOperation, FeatureDefinition, FeatureNode, ParameterUnit, ParameterValue,
        SketchDefinition, SketchPlane,
    };

    fn sketch_node(id: &str, body: &BodyId) -> FeatureNode {
        FeatureNode {
            id: FeatureId::new(id),
            body: body.clone(),
            name: id.into(),
            definition: FeatureDefinition::Sketch {
                sketch: SketchDefinition {
                    plane: SketchPlane::GlobalXy,
                    entities: Vec::new(),
                    constraints: Vec::new(),
                },
            },
            suppressed: false,
            state: FeatureState::UpToDate,
            last_error: None,
        }
    }

    fn extrude_node(id: &str, body: &BodyId, profile: &str) -> FeatureNode {
        FeatureNode {
            id: FeatureId::new(id),
            body: body.clone(),
            name: id.into(),
            definition: FeatureDefinition::Extrude {
                profile: FeatureId::new(profile),
                distance: ParameterValue::Scalar {
                    value: 10.0,
                    unit: ParameterUnit::Millimeter,
                },
                symmetric: false,
            },
            suppressed: false,
            state: FeatureState::UpToDate,
            last_error: None,
        }
    }

    fn add_body(document: &mut CadDocument, id: &str, tip: &str) -> BodyId {
        let body_id = BodyId::new(id);
        document.bodies.insert(body_id.clone(), Body {
            id: body_id.clone(),
            name: id.into(),
            tip: Some(FeatureId::new(tip)),
        });
        body_id
    }

    #[test]
    fn named_parameters_resolve_forward_references_and_units() {
        let mut document = CadDocument::new("doc", "part", CadLengthUnit::Millimeter);
        document.parameters.insert("wall".into(), "2 cm".into());
        document.parameters.insert("depth".into(), "wall / 2".into());
        let values = document.resolved_parameter_quantities().unwrap();
        assert_eq!(values["wall"].value, 20.0);
        assert_eq!(values["wall"].dimension, super::super::expression::Dimension::Length);
        assert_eq!(values["depth"].value, 10.0);
        assert_eq!(values["depth"].dimension, super::super::expression::Dimension::Length);
        document.parameters.insert("depth_plus".into(), "wall + 2 mm".into());
        assert_eq!(document.resolved_parameter_quantities().unwrap()["depth_plus"].value, 22.0);
        assert!(document.validate().is_ok());
    }

    #[test]
    fn named_parameters_reject_unknown_references_and_cycles() {
        let mut document = CadDocument::new("doc", "part", CadLengthUnit::Millimeter);
        document.parameters.insert("a".into(), "b + 1".into());
        document.parameters.insert("b".into(), "a + 1".into());
        assert!(document.resolved_parameters().unwrap_err().contains("循环依赖"));
        document.parameters.insert("b".into(), "missing + 1".into());
        assert!(document.validate().is_err());
    }

    #[test]
    fn document_rejects_feature_expressions_with_missing_named_parameters() {
        let mut document = CadDocument::new("doc", "part", CadLengthUnit::Millimeter);
        let body = add_body(&mut document, "body-a", "extrude-a");
        document.features.insert(FeatureId::new("sketch-a"), sketch_node("sketch-a", &body));
        let mut extrusion = extrude_node("extrude-a", &body, "sketch-a");
        if let FeatureDefinition::Extrude { distance, .. } = &mut extrusion.definition {
            *distance = ParameterValue::Expression("undefined_depth".into());
        }
        document.features.insert(FeatureId::new("extrude-a"), extrusion);
        let error = document.validate().unwrap_err();
        assert_eq!(error.code, "FEATURE_PARAMETER_REFERENCE_MISSING");
    }

    #[test]
    fn document_rejects_sketch_or_suppressed_body_tip() {
        let mut document = CadDocument::new("doc", "part", CadLengthUnit::Millimeter);
        let body = add_body(&mut document, "body-a", "sketch-a");
        document.features.insert(FeatureId::new("sketch-a"), sketch_node("sketch-a", &body));
        let error = document.validate().unwrap_err();
        assert_eq!(error.code, "BODY_TIP_NOT_SOLID");

        document.bodies.get_mut(&body).unwrap().tip = Some(FeatureId::new("extrude-a"));
        document.features.insert(FeatureId::new("extrude-a"), extrude_node("extrude-a", &body, "sketch-a"));
        document.features.get_mut(&FeatureId::new("extrude-a")).unwrap().suppressed = true;
        let error = document.validate().unwrap_err();
        assert_eq!(error.code, "BODY_TIP_SUPPRESSED");
    }

    #[test]
    fn dirty_propagation_preserves_suppressed_feature_state() {
        let body = BodyId::new("body-a");
        let mut document = CadDocument::new("doc", "part", CadLengthUnit::Millimeter);
        document.bodies.insert(body.clone(), Body {
            id: body.clone(), name: "Body".into(), tip: None,
        });
        let mut sketch = sketch_node("sketch-a", &body);
        sketch.suppressed = true;
        sketch.state = FeatureState::Suppressed;
        document.features.insert(sketch.id.clone(), sketch);

        let affected = document.mark_dirty_from(&FeatureId::new("sketch-a")).unwrap();

        assert_eq!(affected, vec![FeatureId::new("sketch-a")]);
        let suppressed = &document.features[&FeatureId::new("sketch-a")];
        assert!(suppressed.suppressed);
        assert_eq!(suppressed.state, FeatureState::Suppressed);
    }

    #[test]
    fn document_rejects_invalid_persisted_feature_names() {
        let mut document = CadDocument::new("doc", "part", CadLengthUnit::Millimeter);
        let body = add_body(&mut document, "body-a", "extrude-a");
        document.features.insert(FeatureId::new("sketch-a"), sketch_node("sketch-a", &body));
        let mut extrusion = extrude_node("extrude-a", &body, "sketch-a");
        extrusion.name = format!("{}x", "n".repeat(128));
        document.features.insert(FeatureId::new("extrude-a"), extrusion);
        let error = document.validate().unwrap_err();
        assert_eq!(error.code, "FEATURE_IDENTITY_INVALID");
    }

    #[test]
    fn recompute_scope_is_dependency_closed_and_keeps_external_inputs() {
        let mut document = CadDocument::new("doc", "part", CadLengthUnit::Millimeter);
        let body = add_body(&mut document, "body-a", "pocket-a");
        document.features.insert(FeatureId::new("base-sketch"), sketch_node("base-sketch", &body));
        document.features.insert(FeatureId::new("profile-sketch"), sketch_node("profile-sketch", &body));
        document.features.insert(FeatureId::new("extrude-a"), extrude_node("extrude-a", &body, "base-sketch"));
        document.features.insert(FeatureId::new("pocket-a"), FeatureNode {
            id: FeatureId::new("pocket-a"),
            body: body.clone(),
            name: "Pocket".into(),
            definition: FeatureDefinition::Pocket {
                target: FeatureId::new("extrude-a"),
                profile: FeatureId::new("profile-sketch"),
                depth: ParameterValue::Scalar { value: 2.0, unit: ParameterUnit::Millimeter },
                extent: super::feature::PocketExtent::Blind,
                termination_face: None,
            },
            suppressed: false,
            state: FeatureState::UpToDate,
            last_error: None,
        });

        let plan = document.recompute_scope_from(&FeatureId::new("extrude-a")).unwrap();
        assert_eq!(plan.changed_feature, FeatureId::new("extrude-a"));
        assert_eq!(plan.ordered_features, vec![FeatureId::new("extrude-a"), FeatureId::new("pocket-a")]);
        assert_eq!(plan.required_inputs, vec![FeatureId::new("profile-sketch")]);
        assert!(plan.skipped_suppressed.is_empty());
    }

    #[test]
    fn recompute_plan_keeps_suppressed_solid_modifier_as_pass_through_node() {
        let mut document = CadDocument::new("doc", "part", CadLengthUnit::Millimeter);
        let body = add_body(&mut document, "body-a", "pocket-downstream");
        document.features.insert(FeatureId::new("base-sketch"), sketch_node("base-sketch", &body));
        document.features.insert(FeatureId::new("profile-a"), sketch_node("profile-a", &body));
        document.features.insert(FeatureId::new("profile-b"), sketch_node("profile-b", &body));
        document.features.insert(FeatureId::new("extrude-a"), extrude_node("extrude-a", &body, "base-sketch"));
        let suppressed = FeatureNode {
            id: FeatureId::new("pocket-suppressed"),
            body: body.clone(),
            name: "Suppressed Pocket".into(),
            definition: FeatureDefinition::Pocket {
                target: FeatureId::new("extrude-a"),
                profile: FeatureId::new("profile-a"),
                depth: ParameterValue::Scalar { value: 2.0, unit: ParameterUnit::Millimeter },
                extent: super::feature::PocketExtent::Blind,
                termination_face: None,
            },
            suppressed: true,
            state: FeatureState::Suppressed,
            last_error: None,
        };
        document.features.insert(suppressed.id.clone(), suppressed);
        document.features.insert(FeatureId::new("pocket-downstream"), FeatureNode {
            id: FeatureId::new("pocket-downstream"),
            body,
            name: "Downstream Pocket".into(),
            definition: FeatureDefinition::Pocket {
                target: FeatureId::new("pocket-suppressed"),
                profile: FeatureId::new("profile-b"),
                depth: ParameterValue::Scalar { value: 1.0, unit: ParameterUnit::Millimeter },
                extent: super::feature::PocketExtent::Blind,
                termination_face: None,
            },
            suppressed: false,
            state: FeatureState::UpToDate,
            last_error: None,
        });

        let plan = document.recompute_plan().unwrap();
        let position = |id: &str| plan.ordered_features.iter()
            .position(|feature| feature == &FeatureId::new(id)).unwrap();
        assert!(position("base-sketch") < position("extrude-a"));
        assert!(position("extrude-a") < position("pocket-suppressed"));
        assert!(position("profile-a") < position("pocket-suppressed"));
        assert!(position("pocket-suppressed") < position("pocket-downstream"));
        assert!(position("profile-b") < position("pocket-downstream"));
        assert_eq!(plan.skipped_suppressed, vec![FeatureId::new("pocket-suppressed")]);
    }

    #[test]
    fn recompute_plan_rejects_suppressed_feature_without_solid_predecessor() {
        let mut document = CadDocument::new("doc", "part", CadLengthUnit::Millimeter);
        let body = add_body(&mut document, "body-a", "pocket-a");
        document.features.insert(FeatureId::new("base-sketch"), sketch_node("base-sketch", &body));
        document.features.insert(FeatureId::new("profile"), sketch_node("profile", &body));
        let mut extrude = extrude_node("extrude-a", &body, "base-sketch");
        extrude.suppressed = true;
        extrude.state = FeatureState::Suppressed;
        document.features.insert(extrude.id.clone(), extrude);
        document.features.insert(FeatureId::new("pocket-a"), FeatureNode {
            id: FeatureId::new("pocket-a"),
            body,
            name: "Pocket".into(),
            definition: FeatureDefinition::Pocket {
                target: FeatureId::new("extrude-a"),
                profile: FeatureId::new("profile"),
                depth: ParameterValue::Scalar { value: 2.0, unit: ParameterUnit::Millimeter },
                extent: super::feature::PocketExtent::Blind,
                termination_face: None,
            },
            suppressed: false,
            state: FeatureState::UpToDate,
            last_error: None,
        });

        let error = document.recompute_plan().unwrap_err();
        assert_eq!(error.code, "FEATURE_CANNOT_BE_SUPPRESSED");
    }

    #[test]
    fn recompute_scope_rejects_missing_changed_feature() {
        let document = CadDocument::new("doc", "part", CadLengthUnit::Millimeter);
        let error = document.recompute_scope_from(&FeatureId::new("missing")).unwrap_err();
        assert_eq!(error.code, "FEATURE_NOT_FOUND");
    }

    #[test]
    fn document_rejects_feature_dependency_type_mismatches() {
        let mut document = CadDocument::new("doc", "part", CadLengthUnit::Millimeter);
        let body = add_body(&mut document, "body-a", "revolve-a");
        document.features.insert(FeatureId::new("sketch-a"), sketch_node("sketch-a", &body));
        document.features.insert(FeatureId::new("extrude-a"), extrude_node("extrude-a", &body, "sketch-a"));
        document.features.insert(FeatureId::new("revolve-a"), FeatureNode {
            id: FeatureId::new("revolve-a"),
            body: body.clone(),
            name: "invalid revolve".into(),
            definition: FeatureDefinition::Revolve {
                profile: FeatureId::new("extrude-a"),
                axis: super::super::feature::AxisReference {
                    origin: [0.0, 0.0, 0.0],
                    direction: [0.0, 0.0, 1.0],
                },
                angle: ParameterValue::Scalar { value: 360.0, unit: ParameterUnit::Degree },
            },
            suppressed: false,
            state: FeatureState::UpToDate,
            last_error: None,
        });

        let error = document.validate().unwrap_err();
        assert_eq!(error.code, "FEATURE_DEPENDENCY_TYPE_MISMATCH");
        assert!(error.message.contains("profile 'extrude-a'"));
    }

    #[test]
    fn document_rejects_cross_body_feature_inputs_but_allows_boolean_tool_body() {
        let mut document = CadDocument::new("doc", "assembly", CadLengthUnit::Millimeter);
        let body_a = add_body(&mut document, "body-a", "pocket-a");
        let body_b = add_body(&mut document, "body-b", "extrude-b");
        document.features.insert(FeatureId::new("sketch-a"), sketch_node("sketch-a", &body_a));
        document.features.insert(FeatureId::new("sketch-b"), sketch_node("sketch-b", &body_b));
        document.features.insert(FeatureId::new("extrude-a"), extrude_node("extrude-a", &body_a, "sketch-a"));
        document.features.insert(FeatureId::new("extrude-b"), extrude_node("extrude-b", &body_b, "sketch-b"));
        document.features.insert(FeatureId::new("pocket-a"), FeatureNode {
            id: FeatureId::new("pocket-a"),
            body: body_a.clone(),
            name: "cross body pocket".into(),
            definition: FeatureDefinition::Pocket {
                target: FeatureId::new("extrude-b"),
                profile: FeatureId::new("sketch-a"),
                depth: ParameterValue::Scalar { value: 5.0, unit: ParameterUnit::Millimeter },
                extent: super::feature::PocketExtent::Blind,
                termination_face: None,
            },
            suppressed: false,
            state: FeatureState::UpToDate,
            last_error: None,
        });

        let error = document.validate().unwrap_err();
        assert_eq!(error.code, "FEATURE_DEPENDENCY_BODY_MISMATCH");

        document.features.remove(&FeatureId::new("pocket-a"));
        document.features.insert(FeatureId::new("boolean-a"), FeatureNode {
            id: FeatureId::new("boolean-a"),
            body: body_a.clone(),
            name: "cross body boolean".into(),
            definition: FeatureDefinition::Boolean {
                target: FeatureId::new("extrude-a"),
                tool: FeatureId::new("extrude-b"),
                operation: BooleanOperation::Union,
            },
            suppressed: false,
            state: FeatureState::UpToDate,
            last_error: None,
        });
        document.bodies.get_mut(&body_a).unwrap().tip = Some(FeatureId::new("boolean-a"));
        assert!(document.validate().is_ok());
    }

    #[test]
    fn batched_recompute_scope_deduplicates_shared_cross_body_consumers() {
        let mut document = CadDocument::new("doc", "assembly", CadLengthUnit::Millimeter);
        let body_a = add_body(&mut document, "body-a", "boolean-a");
        let body_b = add_body(&mut document, "body-b", "extrude-b");
        document.features.insert(FeatureId::new("sketch-a"), sketch_node("sketch-a", &body_a));
        document.features.insert(FeatureId::new("sketch-b"), sketch_node("sketch-b", &body_b));
        document.features.insert(FeatureId::new("extrude-a"), extrude_node("extrude-a", &body_a, "sketch-a"));
        document.features.insert(FeatureId::new("extrude-b"), extrude_node("extrude-b", &body_b, "sketch-b"));
        document.features.insert(FeatureId::new("boolean-a"), FeatureNode {
            id: FeatureId::new("boolean-a"),
            body: body_a.clone(),
            name: "Cross Body Union".into(),
            definition: FeatureDefinition::Boolean {
                target: FeatureId::new("extrude-a"),
                tool: FeatureId::new("extrude-b"),
                operation: super::feature::BooleanOperation::Union,
            },
            suppressed: false,
            state: FeatureState::UpToDate,
            last_error: None,
        });

        let plan = document.recompute_scope_from_many(&[
            FeatureId::new("extrude-b"),
            FeatureId::new("extrude-a"),
            FeatureId::new("extrude-a"),
        ]).unwrap();

        assert_eq!(plan.changed_features, vec![
            FeatureId::new("extrude-a"),
            FeatureId::new("extrude-b"),
        ]);
        assert_eq!(plan.changed_feature, FeatureId::new("extrude-a"));
        assert_eq!(plan.ordered_features, vec![
            FeatureId::new("extrude-a"),
            FeatureId::new("extrude-b"),
            FeatureId::new("boolean-a"),
        ]);
        assert_eq!(plan.required_inputs, vec![
            FeatureId::new("sketch-a"),
            FeatureId::new("sketch-b"),
        ]);
        assert!(plan.skipped_suppressed.is_empty());
    }

    #[test]
    fn batched_recompute_scope_rejects_empty_or_missing_roots() {
        let document = CadDocument::new("doc", "part", CadLengthUnit::Millimeter);
        assert_eq!(
            document.recompute_scope_from_many(&[]).unwrap_err().code,
            "FEATURE_CHANGE_SET_EMPTY",
        );
        assert_eq!(
            document.recompute_scope_from_many(&[FeatureId::new("missing")]).unwrap_err().code,
            "FEATURE_NOT_FOUND",
        );
    }


    #[test]
    fn batched_dirty_propagation_visits_shared_boolean_consumer_once() {
        let mut document = CadDocument::new("doc", "assembly", CadLengthUnit::Millimeter);
        let body_a = add_body(&mut document, "body-a", "boolean-a");
        let body_b = add_body(&mut document, "body-b", "extrude-b");
        document.features.insert(FeatureId::new("sketch-a"), sketch_node("sketch-a", &body_a));
        document.features.insert(FeatureId::new("sketch-b"), sketch_node("sketch-b", &body_b));
        document.features.insert(FeatureId::new("extrude-a"), extrude_node("extrude-a", &body_a, "sketch-a"));
        document.features.insert(FeatureId::new("extrude-b"), extrude_node("extrude-b", &body_b, "sketch-b"));
        document.features.insert(FeatureId::new("boolean-a"), FeatureNode {
            id: FeatureId::new("boolean-a"),
            body: body_a,
            name: "Cross Body Union".into(),
            definition: FeatureDefinition::Boolean {
                target: FeatureId::new("extrude-a"),
                tool: FeatureId::new("extrude-b"),
                operation: super::feature::BooleanOperation::Union,
            },
            suppressed: false,
            state: FeatureState::UpToDate,
            last_error: Some("stale".into()),
        });

        let affected = document.mark_dirty_from_many(&[
            FeatureId::new("extrude-b"),
            FeatureId::new("extrude-a"),
            FeatureId::new("extrude-a"),
        ]).unwrap();

        assert_eq!(affected, vec![
            FeatureId::new("boolean-a"),
            FeatureId::new("extrude-a"),
            FeatureId::new("extrude-b"),
        ]);
        let consumer = &document.features[&FeatureId::new("boolean-a")];
        assert_eq!(consumer.state, FeatureState::Dirty);
        assert_eq!(consumer.last_error, None);
    }

    #[test]
    fn batched_dirty_propagation_validates_all_roots_before_mutating() {
        let mut document = CadDocument::new("doc", "part", CadLengthUnit::Millimeter);
        let body = add_body(&mut document, "body-a", "extrude-a");
        document.features.insert(FeatureId::new("sketch-a"), sketch_node("sketch-a", &body));
        let mut extrusion = extrude_node("extrude-a", &body, "sketch-a");
        extrusion.state = FeatureState::UpToDate;
        document.features.insert(FeatureId::new("extrude-a"), extrusion);

        let error = document.mark_dirty_from_many(&[
            FeatureId::new("extrude-a"),
            FeatureId::new("missing"),
        ]).unwrap_err();

        assert_eq!(error.code, "FEATURE_NOT_FOUND");
        assert_eq!(document.features[&FeatureId::new("extrude-a")].state, FeatureState::UpToDate);
    }


    #[test]
    fn topology_history_remap_preserves_result_feature_builder_inputs() {
        use super::super::feature::{PocketExtent, TopologyReference, TopologyReferenceKind};
        let mut document = CadDocument::new("doc-topology-remap", "Topology remap", CadLengthUnit::Millimeter);
        let body = add_body(&mut document, "body-a", "pocket-a");
        document.features.insert(FeatureId::new("base-sketch"), sketch_node("base-sketch", &body));
        document.features.insert(FeatureId::new("profile-sketch"), sketch_node("profile-sketch", &body));
        document.features.insert(FeatureId::new("extrude-a"), extrude_node("extrude-a", &body, "base-sketch"));
        let source = FeatureId::new("extrude-a");
        let result = FeatureId::new("fillet-a");
        let source_edge = TopologyReference {
            source_feature: source.clone(), kind: TopologyReferenceKind::Edge,
            persistent_name: "rai-edge-v2:source-edge".into(),
        };
        let source_face = TopologyReference {
            source_feature: source.clone(), kind: TopologyReferenceKind::Face,
            persistent_name: "rai-face-v1:source-face".into(),
        };
        document.features.insert(result.clone(), FeatureNode {
            id: result.clone(), body: body.clone(), name: "Fillet".into(),
            definition: FeatureDefinition::Fillet {
                source: source.clone(),
                radius: ParameterValue::Scalar { value: 1.0, unit: ParameterUnit::Millimeter },
                edges: vec![source_edge.clone()],
            },
            suppressed: false, state: FeatureState::UpToDate, last_error: None,
        });
        document.features.insert(FeatureId::new("pocket-a"), FeatureNode {
            id: FeatureId::new("pocket-a"), body, name: "Downstream Pocket".into(),
            definition: FeatureDefinition::Pocket {
                target: source.clone(), profile: FeatureId::new("profile-sketch"),
                depth: ParameterValue::Scalar { value: 2.0, unit: ParameterUnit::Millimeter },
                extent: PocketExtent::UpToFace, termination_face: Some(source_face.clone()),
            },
            suppressed: false, state: FeatureState::UpToDate, last_error: None,
        });
        let replacements = [
            ("rai-edge-v2:source-edge".to_owned(), TopologyReference {
                source_feature: result.clone(), kind: TopologyReferenceKind::Edge,
                persistent_name: "rai-edge-v2:result-edge".into(),
            }),
            ("rai-face-v1:source-face".to_owned(), TopologyReference {
                source_feature: result.clone(), kind: TopologyReferenceKind::Face,
                persistent_name: "rai-face-v1:result-face".into(),
            }),
        ].into_iter().collect();

        let changed = document.remap_topology_references(&source, &result, &replacements).unwrap();
        assert_eq!(changed, 1, "only the downstream Pocket face should be migrated");
        let FeatureDefinition::Fillet { source: builder_source, edges, .. } =
            &document.features[&result].definition else { panic!("result feature must remain a Fillet"); };
        assert_eq!(builder_source, &source);
        assert_eq!(edges, &vec![source_edge]);
        let FeatureDefinition::Pocket { target, termination_face: Some(face), .. } =
            &document.features[&FeatureId::new("pocket-a")].definition else { panic!("downstream feature must remain a Pocket"); };
        assert_eq!(target, &result);
        assert_eq!(face.source_feature, result);
        assert_eq!(face.persistent_name, "rai-face-v1:result-face");
    }

    #[test]
    fn document_topology_remap_rejects_uncomposed_multi_stage_dependency_chains() {
        use super::super::feature::{TopologyReference, TopologyReferenceKind};
        let mut document = CadDocument::new("doc-chain-guard", "Topology chain", CadLengthUnit::Millimeter);
        let body = add_body(&mut document, "body-chain", "extrude-chain");
        document.features.insert(FeatureId::new("sketch-chain"), sketch_node("sketch-chain", &body));
        document.features.insert(FeatureId::new("extrude-chain"), extrude_node("extrude-chain", &body, "sketch-chain"));
        let source = FeatureId::new("extrude-chain");
        let first = FeatureId::new("fillet-chain-1");
        let second = FeatureId::new("fillet-chain-2");
        let source_edge = TopologyReference {
            source_feature: source.clone(), kind: TopologyReferenceKind::Edge,
            persistent_name: "rai-edge-v2:source".into(),
        };
        let first_edge = TopologyReference {
            source_feature: first.clone(), kind: TopologyReferenceKind::Edge,
            persistent_name: "rai-edge-v2:first".into(),
        };
        document.features.insert(first.clone(), FeatureNode {
            id: first.clone(), body: body.clone(), name: "First Fillet".into(),
            definition: FeatureDefinition::Fillet {
                source: source.clone(), radius: ParameterValue::Scalar { value: 1.0, unit: ParameterUnit::Millimeter },
                edges: vec![source_edge.clone()],
            }, suppressed: false, state: FeatureState::UpToDate, last_error: None,
        });
        document.features.insert(second.clone(), FeatureNode {
            id: second.clone(), body, name: "Second Fillet".into(),
            definition: FeatureDefinition::Fillet {
                source: first.clone(), radius: ParameterValue::Scalar { value: 0.5, unit: ParameterUnit::Millimeter },
                edges: vec![first_edge],
            }, suppressed: false, state: FeatureState::UpToDate, last_error: None,
        });
        let replacements = [(
            source_edge.persistent_name.clone(), TopologyReference {
                source_feature: source.clone(), kind: TopologyReferenceKind::Edge,
                persistent_name: "rai-edge-v2:source-new".into(),
            },
        )].into_iter().collect();
        let before = document.clone();
        let error = document.remap_topology_references(&source, &source, &replacements).unwrap_err();
        assert_eq!(error.code, "TOPOLOGY_REMAP_CHAIN_UNSUPPORTED");
        assert_eq!(document, before, "rejected multi-stage remap must not mutate the document");
    }

    #[test]
    fn topology_reference_collection_is_source_scoped_and_deterministic() {
        let body = BodyId::new("body-topology-refs");
        let source = FeatureId::new("source-solid");
        let face = super::super::feature::TopologyReference {
            source_feature: source.clone(),
            kind: super::super::feature::TopologyReferenceKind::Face,
            persistent_name: "rai-face-v1:face-a".into(),
        };
        let edge = super::super::feature::TopologyReference {
            source_feature: source.clone(),
            kind: super::super::feature::TopologyReferenceKind::Edge,
            persistent_name: "rai-edge-v2:edge-a".into(),
        };
        let foreign = super::super::feature::TopologyReference {
            source_feature: FeatureId::new("other-solid"),
            ..face.clone()
        };
        let mut document = CadDocument::new("doc-topology-refs", "Topology refs", CadLengthUnit::Millimeter);
        document.features.insert(FeatureId::new("fillet-a"), FeatureNode {
            id: FeatureId::new("fillet-a"), body: body.clone(), name: "Fillet".into(),
            definition: FeatureDefinition::Fillet {
                source: source.clone(),
                radius: ParameterValue::Scalar { value: 1.0, unit: ParameterUnit::Millimeter },
                edges: vec![edge.clone()],
            }, suppressed: false, state: FeatureState::UpToDate, last_error: None,
        });
        document.features.insert(FeatureId::new("pocket-a"), FeatureNode {
            id: FeatureId::new("pocket-a"), body, name: "Pocket".into(),
            definition: FeatureDefinition::Pocket {
                target: source.clone(), profile: FeatureId::new("profile"),
                depth: ParameterValue::Scalar { value: 2.0, unit: ParameterUnit::Millimeter },
                extent: PocketExtent::UpToFace, termination_face: Some(face.clone()),
            }, suppressed: false, state: FeatureState::UpToDate, last_error: None,
        });
        document.features.insert(FeatureId::new("shell-foreign"), FeatureNode {
            id: FeatureId::new("shell-foreign"), body: BodyId::new("other-body"), name: "Foreign Shell".into(),
            definition: FeatureDefinition::Shell {
                source: FeatureId::new("other-solid"),
                thickness: ParameterValue::Scalar { value: 1.0, unit: ParameterUnit::Millimeter },
                faces: vec![foreign],
            }, suppressed: false, state: FeatureState::UpToDate, last_error: None,
        });
        let bindings = document.topology_reference_bindings_for_source(&source);
        assert_eq!(bindings.len(), 2);
        assert!(bindings.iter().any(|(owner, reference)| owner == &FeatureId::new("fillet-a")
            && reference.kind == super::super::feature::TopologyReferenceKind::Edge));
        assert!(bindings.iter().any(|(owner, reference)| owner == &FeatureId::new("pocket-a")
            && reference.kind == super::super::feature::TopologyReferenceKind::Face));

        let references = document.topology_references_for_source(&source);
        assert_eq!(references, vec![edge, face]);
    }

}
