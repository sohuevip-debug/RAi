use std::{cell::RefCell, collections::BTreeSet};

use super::{
    document::{Body, CadDocument, CadLengthUnit, FeatureState},
    feature::{AxisReference, SketchLocalAxis, BodyId, FeatureDefinition, FeatureId, FeatureNode, ParameterUnit, ParameterValue, PocketExtent, TopologyReference, TopologyReferenceKind},
    topology::{capture_edge_reference, capture_face_reference},
    sketch::{DatumPlane, DatumPlaneAttachment, SketchDefinition, SketchEntity, SketchEntityGeometry, SketchPlane},
    profile::{evaluate_profile, polygon_points, polygon_sketch, profile_to_text, validate_polygon},
};
use cadrum::Solid;

const BODY_ID: &str = "body-main";
const SKETCH_ID: &str = "sketch-profile";
const EXTRUDE_ID: &str = "extrude-main";
const REVOLVE_ID: &str = "revolve-main";
const POCKET_SKETCH_ID: &str = "z-pocket-sketch";
const POCKET_ID: &str = "pocket-main";
const FILLET_ID: &str = "fillet-main";
const CHAMFER_ID: &str = "chamfer-main";

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RectExtrudeParameters {
    pub width: f64,
    pub height: f64,
    pub depth: f64,
}

impl Default for RectExtrudeParameters {
    fn default() -> Self {
        Self { width: 80.0, height: 55.0, depth: 35.0 }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureDependencyEntry {
    pub id: FeatureId,
    pub name: String,
    pub kind: &'static str,
    pub dependencies: Vec<FeatureId>,
    pub downstream: Vec<FeatureId>,
    pub is_body_tip: bool,
    pub is_suppressed: bool,
}

/// Stable, UI-neutral projection of the native feature dependency graph.
/// The graph remains authoritative; this is a revision-stamped read model for
/// tree widgets, inspectors, diagnostics, and future external automation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureTreeEntry {
    pub id: FeatureId,
    pub name: String,
    pub kind: &'static str,
    pub ordinal: usize,
    pub depth: usize,
    pub dependencies: Vec<FeatureId>,
    pub downstream: Vec<FeatureId>,
    pub state: FeatureState,
    pub last_error: Option<String>,
    pub is_body_tip: bool,
    pub is_suppressed: bool,
}

/// Machine-readable result for one downstream persistent-topology binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopologyReferenceHealth {
    Valid,
    MissingSourceOutput,
    StaleOrAmbiguous,
}

/// One owner-attributed topology reference in a source feature's impact set.
/// The report is read-only and never evaluates geometry or invents replacements.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopologyReferenceImpactEntry {
    pub owner_feature: FeatureId,
    pub reference: TopologyReference,
    pub health: TopologyReferenceHealth,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureTreeSnapshot {
    pub document_revision: u64,
    pub body_id: BodyId,
    pub body_tip: Option<FeatureId>,
    /// Last completed native evaluator pass for tree/inspector diagnostics.
    pub recompute_cache: super::evaluator::FeatureOutputCacheStats,
    pub entries: Vec<FeatureTreeEntry>,
    /// Document construction geometry is shown alongside, not mixed into,
    /// the solid-producing feature dependency graph.
    pub construction_planes: Vec<DatumPlaneTreeEntry>,
}

/// Construction-geometry row for the native Feature Tree. Datum planes remain
/// document objects (not solid-producing FeatureNodes), but are exposed through
/// the same revisioned read model with explicit Sketch consumers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatumPlaneTreeEntry {
    pub id: String,
    pub name: String,
    pub ordinal: usize,
    pub referenced_sketches: Vec<FeatureId>,
}

/// Stable Body-level projection for the model tree and Body selector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BodyTreeEntry {
    pub id: BodyId,
    pub name: String,
    pub tip: Option<FeatureId>,
    pub feature_count: usize,
    pub is_active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureDeletionPlan {
    pub target: FeatureId,
    pub removal_order: Vec<FeatureId>,
    pub removes_entire_body: bool,
}

#[derive(Debug, Clone)]
pub struct NativeModelingSession {
    pub document: CadDocument,
    /// UI/modeling context: the Body receiving the next native feature.
    /// Selection is session state; Body identity and feature ownership remain document data.
    active_body_id: Option<BodyId>,
    undo: Vec<CadDocument>,
    redo: Vec<CadDocument>,
    output_cache: RefCell<super::evaluator::FeatureOutputCache>,
}

impl Default for NativeModelingSession {
    fn default() -> Self { Self::new() }
}

fn expression_identifiers(source: &str) -> BTreeSet<String> {
    super::expression::referenced_identifiers(source)
}

fn sync_countersink_source_parameters(document: &mut CadDocument) {
    let hole_parameters: std::collections::BTreeMap<FeatureId, (ParameterValue, ParameterValue)> =
        document.features.iter().filter_map(|(id, node)| match &node.definition {
            FeatureDefinition::Hole { diameter, depth, .. } =>
                Some((id.clone(), (diameter.clone(), depth.clone()))),
            _ => None,
        }).collect();
    for node in document.features.values_mut() {
        if let FeatureDefinition::Countersink {
            target, hole_diameter, hole_depth, ..
        } = &mut node.definition {
            if let Some((diameter, depth)) = hole_parameters.get(target) {
                *hole_diameter = diameter.clone();
                *hole_depth = depth.clone();
            }
        }
    }
}

fn feature_parameter_expressions(definition: &FeatureDefinition) -> Vec<&str> {
    use FeatureDefinition::*;
    let values: Vec<&ParameterValue> = match definition {
        Extrude { distance, .. } => vec![distance],
        Revolve { angle, .. } => vec![angle],
        Pocket { depth, .. } | CircularPocketPattern { depth, .. } => vec![depth],
        LinearPocketPattern { depth, spacing, .. } => vec![depth, spacing],
        Hole { diameter, depth, .. } | Counterbore { diameter, depth, .. } => vec![diameter, depth],
        Countersink { outer_diameter, included_angle, .. } => vec![outer_diameter, included_angle],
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

/// Dirty only features whose named inputs changed, plus their downstream consumers.
fn mark_parameter_affected_features(document: &mut CadDocument, before: &CadDocument) -> Result<BTreeSet<FeatureId>, String> {
    let old_values = before.resolved_parameter_quantities()?;
    let new_values = document.resolved_parameter_quantities()?;
    let mut changed: BTreeSet<String> = old_values.keys().chain(new_values.keys())
        .filter(|name| old_values.get(*name) != new_values.get(*name))
        .cloned().collect();
    if changed.is_empty() { return Ok(BTreeSet::new()); }

    loop {
        let mut added = Vec::new();
        for (name, source) in &document.parameters {
            if !changed.contains(name) && !expression_identifiers(source).is_disjoint(&changed) {
                added.push(name.clone());
            }
        }
        if added.is_empty() { break; }
        changed.extend(added);
    }

    let mut affected = BTreeSet::new();
    for (id, feature) in &document.features {
        if feature_parameter_expressions(&feature.definition).iter()
            .any(|source| !expression_identifiers(source).is_disjoint(&changed)) {
            affected.insert(id.clone());
        }
    }
    loop {
        let before_count = affected.len();
        for (id, feature) in &document.features {
            if !affected.contains(id) && feature.definition.dependencies().iter().any(|dep| affected.contains(dep)) {
                affected.insert(id.clone());
            }
        }
        if affected.len() == before_count { break; }
    }
    for id in &affected {
        if let Some(feature) = document.features.get_mut(id) {
            if feature.suppressed {
                feature.state = FeatureState::Suppressed;
            } else {
                feature.state = FeatureState::Dirty;
                feature.last_error = None;
            }
        }
    }
    Ok(affected)
}

impl NativeModelingSession {
    pub fn new() -> Self {
        Self {
            document: CadDocument::new("rai-native-document", "未命名零件", CadLengthUnit::Millimeter),
            active_body_id: None,
            undo: Vec::new(),
            redo: Vec::new(),
            output_cache: RefCell::new(super::evaluator::FeatureOutputCache::default()),
        }
    }

    /// Add or update a named parameter expression as one undoable document transaction.
    pub fn set_parameter_expression(&mut self, name: impl Into<String>, expression: impl Into<String>) -> Result<(), String> {
        let name = name.into();
        let expression = expression.into();
        if name.trim().is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err("参数名称只能包含英文字母、数字和下划线，且不能为空。".into());
        }
        if expression.trim().is_empty() { return Err("参数表达式不能为空。".into()); }
        let before = self.document.clone();
        self.document.parameters.insert(name, expression);
        if let Err(error) = self.document.validate() {
            self.document = before;
            return Err(error.to_string());
        }
        self.document.revision = match self.document.revision.checked_add(1) {
            Some(revision) => revision,
            None => { self.document = before; return Err("文档 revision 溢出，拒绝修改参数。".into()); }
        };
        let affected = match mark_parameter_affected_features(&mut self.document, &before) {
            Ok(affected) => affected,
            Err(error) => { self.document = before; return Err(error); }
        };
        let history_sensitive: Vec<_> = affected.iter().filter(|feature_id| {
            self.document.topology_reference_bindings_for_source(feature_id)
                .iter().any(|(owner, _)| owner != *feature_id)
        }).cloned().collect();
        if !history_sensitive.is_empty() {
            self.document = before;
            return Err(format!(
                "命名参数会改变具有下游拓扑引用的特征 {:?}；为避免绕过跨输出 OCCT 历史迁移，请通过对应特征的参数编辑事务修改。",
                history_sensitive.iter().map(|id| id.0.as_str()).collect::<Vec<_>>()
            ));
        }
        self.undo.push(before);
        self.redo.clear();
        Ok(())
    }

    /// Update a named parameter and atomically rebuild every Body through the OCCT evaluator.
    /// On any recompute failure the document, undo history, and visible geometry remain unchanged.
    pub fn set_parameter_expression_and_recompute(
        &mut self, name: impl Into<String>, expression: impl Into<String>,
    ) -> Result<std::collections::BTreeMap<BodyId, Solid>, String> {
        let before = self.document.clone();
        let redo_before = self.redo.clone();
        let cache_before = self.output_cache.borrow().clone();
        self.set_parameter_expression(name, expression)?;
        match self.rebuild_current_body_solids().and_then(|solids| {
            self.mark_recomputed_features()?;
            Ok(solids)
        }) {
            Ok(solids) => Ok(solids),
            Err(error) => {
                self.document = before;
                self.undo.pop();
                self.redo = redo_before;
                *self.output_cache.borrow_mut() = cache_before;
                Err(format!("参数修改重算失败，已回滚：{error}"))
            }
        }
    }

    /// Bind a native feature dimension to an expression and rebuild all Bodies atomically.
    /// The evaluator validates the expression's physical dimension before OCCT receives it.
    pub fn set_feature_parameter_expression_and_recompute(
        &mut self, feature_id: &FeatureId, field: &str, expression: &str,
    ) -> Result<std::collections::BTreeMap<BodyId, Solid>, String> {
        if expression.trim().is_empty() {
            return Err("特征参数表达式不能为空。".into());
        }
        let history_sensitive = self.document.topology_reference_bindings_for_source(feature_id)
            .into_iter().any(|(owner, _)| owner != *feature_id);
        let old_feature_output = history_sensitive.then(|| self.cached_feature_solid_shallow(feature_id)).flatten();
        let before = self.document.clone();
        let cache_before = self.output_cache.borrow().clone();
        let Some(node) = self.document.features.get_mut(feature_id) else {
            return Err(format!("特征 '{}' 不存在。", feature_id.0));
        };
        let value = match (&mut node.definition, field) {
            (FeatureDefinition::Extrude { distance, .. }, "distance") => distance,
            (FeatureDefinition::Revolve { angle, .. }, "angle") => angle,
            (FeatureDefinition::Pocket { depth, .. }, "depth")
            | (FeatureDefinition::LinearPocketPattern { depth, .. }, "depth")
            | (FeatureDefinition::CircularPocketPattern { depth, .. }, "depth") => depth,
            (FeatureDefinition::Hole { diameter, .. }, "diameter") => diameter,
            (FeatureDefinition::Hole { depth, .. }, "depth") => depth,
            (FeatureDefinition::Counterbore { diameter, .. }, "diameter") => diameter,
            (FeatureDefinition::Counterbore { depth, .. }, "depth") => depth,
            (FeatureDefinition::Countersink { outer_diameter, .. }, "outer_diameter") => outer_diameter,
            (FeatureDefinition::Countersink { included_angle, .. }, "included_angle") => included_angle,
            (FeatureDefinition::LinearPocketPattern { spacing, .. }, "spacing") => spacing,
            (FeatureDefinition::Fillet { radius, .. }, "radius") => radius,
            (FeatureDefinition::Chamfer { distance, .. }, "distance") => distance,
            (FeatureDefinition::Shell { thickness, .. }, "thickness") => thickness,
            _ => return Err(format!("特征 '{}' 不支持参数字段 '{}'.", feature_id.0, field)),
        };
        *value = ParameterValue::Expression(expression.trim().to_string());
        if node.suppressed {
            node.state = FeatureState::Suppressed;
        } else {
            node.state = FeatureState::Dirty;
            node.last_error = None;
        }
        sync_countersink_source_parameters(&mut self.document);
        let mut affected = BTreeSet::from([feature_id.clone()]);
        loop {
            let count = affected.len();
            for (id, candidate) in &self.document.features {
                if !affected.contains(id)
                    && candidate.definition.dependencies().iter().any(|dependency| affected.contains(dependency)) {
                    affected.insert(id.clone());
                }
            }
            if affected.len() == count { break; }
        }
        let affected_for_history = affected.clone();
        for id in affected {
            if let Some(candidate) = self.document.features.get_mut(&id) {
                if candidate.suppressed {
                    candidate.state = FeatureState::Suppressed;
                } else {
                    candidate.state = FeatureState::Dirty;
                    candidate.last_error = None;
                }
            }
        }
        self.document.revision = match self.document.revision.checked_add(1) {
            Some(revision) => revision,
            None => { self.document = before; return Err("文档 revision 溢出，拒绝修改特征参数。".into()); }
        };
        if let Err(error) = self.document.validate() {
            self.document = before;
            return Err(error.to_string());
        }
        let recompute_result = (|| {
            if history_sensitive {
                self.recompute_and_migrate_edited_feature(feature_id, old_feature_output.as_ref())?;
            }
            if !self.document.features.get(feature_id).is_some_and(|node| node.suppressed) {
                self.recompute_downstream_topology_chain(feature_id, &affected_for_history)?;
            }
            let solids = self.rebuild_current_body_solids()?;
            self.mark_recomputed_features()?;
            Ok(solids)
        })();
        match recompute_result {
            Ok(solids) => {
                self.undo.push(before);
                self.redo.clear();
                Ok(solids)
            }
            Err(error) => {
                self.document = before;
                *self.output_cache.borrow_mut() = cache_before;
                Err(format!("特征参数修改重算失败，已回滚：{error}"))
            }
        }
    }

    /// Apply multiple feature-dimension expressions as one native transaction and one OCCT recompute.
    /// All edits share a single document revision and undo entry; any validation/recompute failure
    /// restores the exact pre-edit document and leaves the redo history intact.
    pub fn set_feature_parameter_expressions_batch_and_recompute(
        &mut self,
        changes: Vec<(FeatureId, String, String)>,
    ) -> Result<std::collections::BTreeMap<BodyId, Solid>, String> {
        if changes.is_empty() {
            return Err("批量特征参数修改不能为空。".into());
        }
        let mut unique = BTreeSet::new();
        for (feature_id, field, expression) in &changes {
            if !unique.insert((feature_id.clone(), field.clone())) {
                return Err(format!("批量事务重复修改特征参数：{} / {}", feature_id.0, field));
            }
            if expression.trim().is_empty() {
                return Err(format!("特征 '{}' 的参数表达式不能为空。", feature_id.0));
            }
            let node = self.document.features.get(feature_id)
                .ok_or_else(|| format!("特征 '{}' 不存在。", feature_id.0))?;
            let supported = matches!(
                (&node.definition, field.as_str()),
                (FeatureDefinition::Extrude { .. }, "distance")
                | (FeatureDefinition::Revolve { .. }, "angle")
                | (FeatureDefinition::Pocket { .. }, "depth")
                | (FeatureDefinition::LinearPocketPattern { .. }, "depth" | "spacing")
                | (FeatureDefinition::CircularPocketPattern { .. }, "depth")
                | (FeatureDefinition::Hole { .. }, "diameter" | "depth")
                | (FeatureDefinition::Counterbore { .. }, "diameter" | "depth")
                | (FeatureDefinition::Countersink { .. }, "outer_diameter" | "included_angle")
                | (FeatureDefinition::Fillet { .. }, "radius")
                | (FeatureDefinition::Chamfer { .. }, "distance")
                | (FeatureDefinition::Shell { .. }, "thickness")
            );
            if !supported {
                return Err(format!("特征 '{}' 不支持参数字段 '{}'.", feature_id.0, field));
            }
        }

        let history_candidates: BTreeSet<_> = changes.iter().filter_map(|(feature_id, _, _)| {
            self.document.topology_reference_bindings_for_source(feature_id)
                .into_iter().any(|(owner, _)| owner != *feature_id).then_some(feature_id.clone())
        }).collect();
        // A downstream history-sensitive edit is handled by the cascade rooted
        // at its earliest changed history-sensitive ancestor.
        let history_edits: Vec<_> = history_candidates.iter().filter(|candidate| {
            !history_candidates.iter().any(|other| other != *candidate
                && self.feature_depends_on(candidate, other))
        }).cloned().collect();
        let history_scopes = self.independent_history_scopes(&history_edits, changes.iter().map(|(id, _, _)| id))?;
        let old_feature_outputs: BTreeMap<_, _> = history_edits.iter().map(|feature_id| {
            (feature_id.clone(), self.cached_feature_solid_shallow(feature_id))
        }).collect();
        let before = self.document.clone();
        let redo_before = self.redo.clone();
        let cache_before = self.output_cache.borrow().clone();
        let result = (|| {
            let mut affected = BTreeSet::new();
            for (feature_id, field, expression) in &changes {
                let node = self.document.features.get_mut(feature_id)
                    .ok_or_else(|| format!("特征 '{}' 不存在。", feature_id.0))?;
                let value = match (&mut node.definition, field.as_str()) {
                    (FeatureDefinition::Extrude { distance, .. }, "distance") => distance,
                    (FeatureDefinition::Revolve { angle, .. }, "angle") => angle,
                    (FeatureDefinition::Pocket { depth, .. }, "depth")
                    | (FeatureDefinition::LinearPocketPattern { depth, .. }, "depth")
                    | (FeatureDefinition::CircularPocketPattern { depth, .. }, "depth") => depth,
                    (FeatureDefinition::Hole { diameter, .. }, "diameter") => diameter,
                    (FeatureDefinition::Hole { depth, .. }, "depth") => depth,
                    (FeatureDefinition::Counterbore { diameter, .. }, "diameter") => diameter,
                    (FeatureDefinition::Counterbore { depth, .. }, "depth") => depth,
                    (FeatureDefinition::Countersink { outer_diameter, .. }, "outer_diameter") => outer_diameter,
                    (FeatureDefinition::Countersink { included_angle, .. }, "included_angle") => included_angle,
                    (FeatureDefinition::LinearPocketPattern { spacing, .. }, "spacing") => spacing,
                    (FeatureDefinition::Fillet { radius, .. }, "radius") => radius,
                    (FeatureDefinition::Chamfer { distance, .. }, "distance") => distance,
                    (FeatureDefinition::Shell { thickness, .. }, "thickness") => thickness,
                    _ => unreachable!("validated feature parameter target"),
                };
                *value = ParameterValue::Expression(expression.trim().to_string());
                if node.suppressed {
                    node.state = FeatureState::Suppressed;
                } else {
                    node.state = FeatureState::Dirty;
                    node.last_error = None;
                }
                affected.insert(feature_id.clone());
            }
            loop {
                let previous = affected.len();
                for (id, candidate) in &self.document.features {
                    if !affected.contains(id)
                        && candidate.definition.dependencies().iter().any(|dependency| affected.contains(dependency)) {
                        affected.insert(id.clone());
                    }
                }
                if previous == affected.len() { break; }
            }
            for id in affected {
                if let Some(node) = self.document.features.get_mut(&id) {
                    if node.suppressed {
                        node.state = FeatureState::Suppressed;
                    } else {
                        node.state = FeatureState::Dirty;
                        node.last_error = None;
                    }
                }
            }
            sync_countersink_source_parameters(&mut self.document);
            self.document.revision = self.document.revision.checked_add(1)
                .ok_or_else(|| "文档 revision 溢出，拒绝提交特征编辑。".to_owned())?;
            self.document.validate().map_err(|error| error.to_string())?;
            for feature_id in &history_edits {
                let old_output = old_feature_outputs.get(feature_id).and_then(Option::as_ref);
                self.recompute_and_migrate_edited_feature(feature_id, old_output)?;
                if !self.document.features.get(feature_id).is_some_and(|node| node.suppressed) {
                    let scope = history_scopes.get(feature_id)
                        .ok_or_else(|| format!("拓扑历史根 '{}' 缺少独立重算范围。", feature_id.0))?;
                    self.recompute_downstream_topology_chain(feature_id, scope)?;
                }
            }
            let solids = self.rebuild_current_body_solids()?;
            self.mark_recomputed_features()?;
            Ok(solids)
        })();

        match result {
            Ok(solids) => {
                self.undo.push(before);
                self.redo.clear();
                Ok(solids)
            }
            Err(error) => {
                self.document = before;
                self.redo = redo_before;
                *self.output_cache.borrow_mut() = cache_before;
                Err(format!("批量特征参数事务失败，全部修改已回滚：{error}"))
            }
        }
    }

    /// Remove a named parameter only when no remaining expression depends on it.
    /// Remove a named parameter and atomically rebuild all dependent Bodies.
    pub fn remove_parameter_and_recompute(
        &mut self, name: &str,
    ) -> Result<std::collections::BTreeMap<BodyId, Solid>, String> {
        let before = self.document.clone();
        let redo_before = self.redo.clone();
        let cache_before = self.output_cache.borrow().clone();
        self.remove_parameter(name)?;
        match self.rebuild_current_body_solids().and_then(|solids| {
            self.mark_recomputed_features()?;
            Ok(solids)
        }) {
            Ok(solids) => Ok(solids),
            Err(error) => {
                self.document = before;
                self.undo.pop();
                self.redo = redo_before;
                *self.output_cache.borrow_mut() = cache_before;
                Err(format!("删除参数后的重算失败，已回滚：{error}"))
            }
        }
    }

    pub fn remove_parameter(&mut self, name: &str) -> Result<(), String> {
        if !self.document.parameters.contains_key(name) {
            return Err(format!("参数 '{}' 不存在。", name));
        }
        if self.document.features.values().any(|feature| {
            feature_parameter_expressions(&feature.definition).iter()
                .any(|source| expression_identifiers(source).contains(name))
        }) {
            return Err(format!("参数 '{}' 仍被 Feature Tree 中的特征尺寸引用，不能删除。", name));
        }
        let before = self.document.clone();
        self.document.parameters.remove(name);
        if let Err(error) = self.document.validate() {
            self.document = before;
            return Err(error.to_string());
        }
        self.document.revision = self.document.revision.saturating_add(1);
        mark_parameter_affected_features(&mut self.document, &before)?;
        self.undo.push(before);
        self.redo.clear();
        Ok(())
    }

    pub fn can_undo(&self) -> bool { !self.undo.is_empty() }
    pub fn can_redo(&self) -> bool { !self.redo.is_empty() }

    /// Current modeling target. This is deliberately session state, not serialized
    /// document data: opening a file must not silently change its geometry.
    pub fn active_body_id(&self) -> Option<&BodyId> {
        self.active_body_id.as_ref().filter(|id| self.document.bodies.contains_key(*id))
    }

    pub fn activate_body(&mut self, body_id: &BodyId) -> Result<(), String> {
        if !self.document.bodies.contains_key(body_id) {
            return Err(format!("Body '{}' 不存在。", body_id.0));
        }
        self.active_body_id = Some(body_id.clone());
        Ok(())
    }

    fn mark_recomputed_features(&mut self) -> Result<(), String> {
        let plan = self.document.recompute_plan().map_err(|error| error.to_string())?;
        for id in plan.ordered_features {
            let node = self.document.features.get_mut(&id).ok_or_else(|| format!("重算后特征节点丢失：{}", id.0))?;
            node.state = FeatureState::UpToDate;
            node.last_error = None;
        }
        for id in plan.skipped_suppressed {
            let node = self.document.features.get_mut(&id).ok_or_else(|| format!("抑制特征节点丢失：{}", id.0))?;
            node.state = FeatureState::Suppressed;
            node.last_error = None;
        }
        self.document.validate().map_err(|error| error.to_string())
    }

    /// Create an empty native Body. Geometry is still produced exclusively by OCCT
    /// evaluators; this operation only establishes an independent feature-history owner.
    pub fn create_body(&mut self, id: impl Into<String>, name: impl Into<String>) -> Result<BodyId, String> {
        let id = BodyId::new(id);
        let name = name.into();
        if id.0.trim().is_empty() || name.trim().is_empty() {
            return Err("Body ID 和名称不能为空。".into());
        }
        if self.document.bodies.contains_key(&id) {
            return Err(format!("Body '{}' 已存在。", id.0));
        }
        let before = self.document.clone();
        self.document.bodies.insert(id.clone(), Body { id: id.clone(), name, tip: None });
        self.document.revision = self.document.revision.saturating_add(1);
        if let Err(error) = self.document.validate() {
            self.document = before;
            return Err(error.to_string());
        }
        self.undo.push(before);
        self.redo.clear();
        self.active_body_id = Some(id.clone());
        Ok(id)
    }

    /// Add a native Sketch feature to an existing Body without creating a
    /// parallel geometry representation. Sketch-only edits are document
    /// transactions; solid geometry remains the responsibility of OCCT features.
    pub fn create_sketch_on_body(
        &mut self,
        body_id: &BodyId,
        feature_id: FeatureId,
        name: impl Into<String>,
        sketch: SketchDefinition,
    ) -> Result<(), String> {
        let name = name.into();
        if name.trim().is_empty() || feature_id.0.trim().is_empty() {
            return Err("Sketch Feature ID 和名称不能为空。".into());
        }
        if !self.document.bodies.contains_key(body_id) {
            return Err(format!("Body '{}' 不存在。", body_id.0));
        }
        if self.document.features.contains_key(&feature_id) {
            return Err(format!("Feature ID '{}' 已存在。", feature_id.0));
        }
        // Datum-backed Sketches validate against their resolved document frame,
        // while the native definition keeps the stable Datum Plane reference.
        let mut resolved_sketch = sketch.clone();
        if let SketchPlane::Datum(id) = &sketch.plane {
            resolved_sketch.plane = self.document.resolved_datum_plane(id)?.sketch_plane();
        }
        resolved_sketch.validate()?;
        let before = self.document.clone();
        self.document.features.insert(feature_id.clone(), FeatureNode {
            id: feature_id,
            body: body_id.clone(),
            name,
            definition: FeatureDefinition::Sketch { sketch },
            suppressed: false,
            state: FeatureState::Dirty,
            last_error: None,
        });
        self.document.revision = self.document.revision.saturating_add(1);
        if let Err(error) = self.document.validate() {
            self.document = before;
            return Err(error.to_string());
        }
        self.undo.push(before);
        self.redo.clear();
        self.active_body_id = Some(body_id.clone());
        Ok(())
    }

    pub fn rename_body(&mut self, body_id: &BodyId, name: impl Into<String>) -> Result<(), String> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err("Body 名称不能为空。".into());
        }
        let body = self.document.bodies.get(body_id)
            .ok_or_else(|| format!("Body '{}' 不存在。", body_id.0))?;
        if body.name == name { return Ok(()); }
        let before = self.document.clone();
        self.document.bodies.get_mut(body_id).expect("Body checked above").name = name;
        self.document.revision = self.document.revision.saturating_add(1);
        if let Err(error) = self.document.validate() {
            self.document = before;
            return Err(error.to_string());
        }
        self.undo.push(before);
        self.redo.clear();
        Ok(())
    }

    /// Empty Bodies can be removed; a Body with feature history must be deleted
    /// through the feature-deletion workflow so downstream dependencies are handled.
    pub fn delete_empty_body(&mut self, body_id: &BodyId) -> Result<(), String> {
        let body = self.document.bodies.get(body_id)
            .ok_or_else(|| format!("Body '{}' 不存在。", body_id.0))?;
        if body.tip.is_some() || self.document.features.values().any(|feature| &feature.body == body_id) {
            return Err(format!("Body '{}' 已有特征历史，不能按空 Body 删除。", body_id.0));
        }
        let before = self.document.clone();
        self.document.bodies.remove(body_id);
        self.document.revision = self.document.revision.saturating_add(1);
        if let Err(error) = self.document.validate() {
            self.document = before;
            return Err(error.to_string());
        }
        self.undo.push(before);
        self.redo.clear();
        if self.active_body_id.as_ref() == Some(body_id) {
            self.active_body_id = self.document.bodies.keys().next().cloned();
        }
        Ok(())
    }

    pub fn body_feature_ids(&self, body_id: &BodyId) -> Result<Vec<FeatureId>, String> {
        if !self.document.bodies.contains_key(body_id) {
            return Err(format!("Body '{}' 不存在。", body_id.0));
        }
        let plan = self.document.recompute_plan().map_err(|error| error.to_string())?;
        Ok(plan.ordered_features.into_iter()
            .filter(|id| self.document.features.get(id).is_some_and(|node| &node.body == body_id))
            .collect())
    }

    pub fn body_tree_entries(&self) -> Vec<BodyTreeEntry> {
        self.document.bodies.values().map(|body| BodyTreeEntry {
            id: body.id.clone(),
            name: body.name.clone(),
            tip: body.tip.clone(),
            feature_count: self.document.features.values()
                .filter(|feature| feature.body == body.id).count(),
            is_active: self.active_body_id() == Some(&body.id),
        }).collect()
    }

    /// Body-scoped Feature Tree projection. Unlike the legacy single-body
    /// inspector, this read model works on a multi-Body document and preserves
    /// document dependency order without flattening Body ownership.
    pub fn feature_tree_snapshot_for_body(&self, body_id: &BodyId) -> Result<FeatureTreeSnapshot, String> {
        let body = self.document.bodies.get(body_id)
            .ok_or_else(|| format!("Body '{}' 不存在。", body_id.0))?;
        let plan = self.document.recompute_plan().map_err(|error| error.to_string())?;
        let mut ordered = plan.ordered_features;
        ordered.extend(plan.skipped_suppressed);
        let body_order: Vec<_> = ordered.into_iter()
            .filter(|id| self.document.features.get(id).is_some_and(|node| &node.body == body_id))
            .collect();
        let mut depths = std::collections::HashMap::<FeatureId, usize>::new();
        let mut entries = Vec::with_capacity(body_order.len());
        for (ordinal, id) in body_order.iter().enumerate() {
            let node = self.document.features.get(id)
                .ok_or_else(|| format!("Feature Tree 引用了不存在的特征：{}", id.0))?;
            let dependencies = node.definition.dependencies();
            let depth = dependencies.iter()
                .filter_map(|dependency| depths.get(dependency))
                .map(|parent_depth| parent_depth.saturating_add(1))
                .max().unwrap_or(0);
            depths.insert(id.clone(), depth);
            let downstream = body_order.iter().filter(|candidate| {
                self.document.features.get(*candidate).is_some_and(|other| {
                    other.definition.dependencies().iter().any(|dependency| dependency == id)
                })
            }).cloned().collect();
            entries.push(FeatureTreeEntry {
                id: id.clone(), name: node.name.clone(),
                kind: Self::feature_kind_label(&node.definition), ordinal, depth,
                dependencies, downstream, state: node.state,
                last_error: node.last_error.clone(),
                is_body_tip: body.tip.as_ref() == Some(id),
                is_suppressed: node.suppressed,
            });
        }
        Ok(FeatureTreeSnapshot {
            document_revision: self.document.revision,
            body_id: body.id.clone(), body_tip: body.tip.clone(),
            recompute_cache: self.recompute_cache_stats(),
            entries, construction_planes: self.datum_plane_tree_entries(),
        })
    }

    /// Creates a persistent construction plane in the native document.
    pub fn create_datum_plane(&mut self, plane: DatumPlane) -> Result<(), String> {
        plane.validate()?;
        if self.document.datum_planes.contains_key(&plane.id) {
            return Err(format!("Datum Plane '{}' already exists.", plane.id));
        }
        let datum_plane_id = plane.id.clone();
        self.edit_datum_plane_transaction(&datum_plane_id, move |document| {
            document.datum_planes.insert(plane.id.clone(), plane);
            Ok(())
        })
    }

    /// Creates a construction plane at a signed normal offset from another Datum Plane.
    pub fn create_offset_datum_plane(
        &mut self,
        id: impl Into<String>,
        name: impl Into<String>,
        parent_id: impl Into<String>,
        offset_mm: f64,
    ) -> Result<(), String> {
        self.create_angled_offset_datum_plane(id, name, parent_id, offset_mm, 0.0)
    }

    /// Creates a child plane with a normal offset and an in-plane angular attachment.
    pub fn create_angled_offset_datum_plane(
        &mut self,
        id: impl Into<String>,
        name: impl Into<String>,
        parent_id: impl Into<String>,
        offset_mm: f64,
        rotation_degrees: f64,
    ) -> Result<(), String> {
        let id = id.into();
        let name = name.into();
        let parent_id = parent_id.into();
        if !offset_mm.is_finite() || !rotation_degrees.is_finite() {
            return Err("Datum Plane offset and rotation angle must be finite.".into());
        }
        if self.document.datum_planes.contains_key(&id) {
            return Err(format!("Datum Plane '{}' already exists.", id));
        }
        let parent = self.document.resolved_datum_plane(&parent_id)?;
        let (_, _, _, normal) = parent.sketch_plane().frame()?;
        let angle = rotation_degrees.to_radians();
        let (sin, cos) = angle.sin_cos();
        let plane = DatumPlane {
            id: id.clone(),
            name,
            origin: [
                parent.origin[0] + normal[0] * offset_mm,
                parent.origin[1] + normal[1] * offset_mm,
                parent.origin[2] + normal[2] * offset_mm,
            ],
            u_axis: std::array::from_fn(|axis| parent.u_axis[axis] * cos + parent.v_axis[axis] * sin),
            v_axis: std::array::from_fn(|axis| parent.v_axis[axis] * cos - parent.u_axis[axis] * sin),
        };
        plane.validate()?;
        let transaction_id = id.clone();
        self.edit_datum_plane_transaction(&transaction_id, move |document| {
            document.datum_planes.insert(id.clone(), plane);
            document.datum_plane_attachments.insert(id, DatumPlaneAttachment {
                parent_id,
                offset_mm,
                rotation_degrees,
            });
            Ok(())
        })
    }

    /// Renames a document-owned Datum Plane without changing its frame or attachments.
    pub fn rename_datum_plane(&mut self, id: &str, name: impl Into<String>) -> Result<(), String> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err("Datum Plane name must not be empty.".into());
        }
        if !self.document.datum_planes.contains_key(id) {
            return Err(format!("Datum Plane '{}' does not exist.", id));
        }
        let id_owned = id.to_string();
        self.edit_datum_plane_transaction(id, move |document| {
            let plane = document.datum_planes.get_mut(&id_owned)
                .ok_or_else(|| format!("Datum Plane '{}' does not exist.", id_owned))?;
            plane.name = name;
            Ok(())
        })
    }

    /// Updates a construction plane's absolute frame. Attached planes must be edited
    /// through update_offset_datum_plane so their parametric relationship is preserved.
    pub fn update_datum_plane(&mut self, plane: DatumPlane) -> Result<(), String> {
        plane.validate()?;
        if self.document.datum_plane_attachments.contains_key(&plane.id) {
            return Err(format!("Datum Plane '{}' is attached; edit its offset relationship instead.", plane.id));
        }
        if !self.document.datum_planes.contains_key(&plane.id) {
            return Err(format!("Datum Plane '{}' does not exist.", plane.id));
        }
        let datum_plane_id = plane.id.clone();
        self.edit_datum_plane_transaction(&datum_plane_id, move |document| {
            document.datum_planes.insert(plane.id.clone(), plane);
            Ok(())
        })
    }

    pub fn update_offset_datum_plane(&mut self, id: &str, offset_mm: f64) -> Result<(), String> {
        if !offset_mm.is_finite() {
            return Err("Datum Plane offset must be finite.".into());
        }
        if !self.document.datum_plane_attachments.contains_key(id) {
            return Err(format!("Datum Plane '{}' has no offset attachment.", id));
        }
        let id_owned = id.to_string();
        self.edit_datum_plane_transaction(id, move |document| {
            document.datum_plane_attachments.get_mut(&id_owned)
                .ok_or_else(|| format!("Datum Plane '{}' has no offset attachment.", id_owned))?
                .offset_mm = offset_mm;
            Ok(())
        })
    }

    pub fn update_datum_plane_attachment(
        &mut self,
        id: &str,
        offset_mm: f64,
        rotation_degrees: f64,
    ) -> Result<(), String> {
        if !offset_mm.is_finite() || !rotation_degrees.is_finite() {
            return Err("Datum Plane offset and rotation angle must be finite.".into());
        }
        if !self.document.datum_plane_attachments.contains_key(id) {
            return Err(format!("Datum Plane '{}' has no parametric attachment.", id));
        }
        let id_owned = id.to_string();
        self.edit_datum_plane_transaction(id, move |document| {
            let attachment = document.datum_plane_attachments.get_mut(&id_owned)
                .ok_or_else(|| format!("Datum Plane '{}' has no parametric attachment.", id_owned))?;
            attachment.offset_mm = offset_mm;
            attachment.rotation_degrees = rotation_degrees;
            Ok(())
        })
    }

    /// Deletes an unused construction plane; referenced planes cannot be removed.
    pub fn delete_datum_plane(&mut self, id: &str) -> Result<(), String> {
        if !self.document.datum_planes.contains_key(id) {
            return Err(format!("Datum Plane '{}' does not exist.", id));
        }
        let referenced_by_sketch = self.document.features.values().any(|node| {
            matches!(&node.definition, FeatureDefinition::Sketch { sketch }
                if matches!(&sketch.plane, SketchPlane::Datum(datum_id) if datum_id == id))
        });
        let referenced_by_plane = self.document.datum_plane_attachments.values()
            .any(|attachment| attachment.parent_id == id);
        if referenced_by_sketch || referenced_by_plane {
            return Err(format!("Datum Plane '{}' is still referenced by a Sketch or attached Datum Plane.", id));
        }
        self.edit_datum_plane_transaction(id, |document| {
            document.datum_planes.remove(id);
            document.datum_plane_attachments.remove(id);
            Ok(())
        })
    }

    fn resolve_sketch_plane(&self, sketch: &SketchDefinition) -> Result<SketchDefinition, String> {
        let mut resolved = sketch.clone();
        if let SketchPlane::Datum(id) = &sketch.plane {
            let plane = self.document.resolved_datum_plane(id)?;
            resolved.plane = plane.sketch_plane();
        }
        resolved.validate()?;
        Ok(resolved)
    }

    fn edit_datum_plane_transaction(
        &mut self,
        datum_plane_id: &str,
        edit: impl FnOnce(&mut CadDocument) -> Result<(), String>,
    ) -> Result<(), String> {
        let cache_before = self.output_cache.borrow().clone();
        let before = self.document.clone();
        let result = (|| {
            edit(&mut self.document)?;
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            let affected_plane_ids = self.document.datum_plane_dependency_closure(datum_plane_id);
            let affected: Vec<_> = self.document.features.values().filter_map(|node| {
                let plane = match &node.definition {
                    FeatureDefinition::Sketch { sketch } => Some(&sketch.plane),
                    FeatureDefinition::Hole { plane, .. }
                    | FeatureDefinition::Counterbore { plane, .. }
                    | FeatureDefinition::Countersink { plane, .. } => Some(plane),
                    _ => None,
                };
                matches!(plane, Some(SketchPlane::Datum(id)) if affected_plane_ids.contains(id))
                    .then_some(node.id.clone())
            }).collect();
            for id in affected {
                self.document.mark_dirty_from(&id).map_err(|error| error.to_string())?;
            }
            // A document may contain construction Sketches without any solid
            // producer yet. Recompute only when a Body has actual solid history.
            let has_solid_features = self.document.features.values().any(|node| {
                !matches!(&node.definition, FeatureDefinition::Sketch { .. })
            });
            if has_solid_features {
                self.rebuild_current_body_solids()?;
            }
            Ok(())
        })();
        match result {
            Ok(()) => {
                self.undo.push(before);
                self.redo.clear();
                Ok(())
            }
            Err(error) => {
                self.document = before;
                *self.output_cache.borrow_mut() = cache_before;
                Err(error)
            }
        }
    }

    /// Create a new independent Body from an arbitrary closed planar profile.
    /// The polygon is stored as a native Sketch feature and extruded by OCCT.
    pub fn create_body_profile_extrusion(
        &mut self, body_id: impl Into<String>, body_name: impl Into<String>,
        points: Vec<[f64; 2]>, depth_mm: f64,
    ) -> Result<Solid, String> {
        validate_profile_extrusion(&points, depth_mm)?;
        let body_id = BodyId::new(body_id);
        let body_name = body_name.into();
        if body_id.0.trim().is_empty() || body_name.trim().is_empty() {
            return Err("Body ID 和名称不能为空。".into());
        }
        if self.document.bodies.contains_key(&body_id) {
            return Err(format!("Body '{}' 已存在。", body_id.0));
        }
        let sketch_id = FeatureId::new(format!("{}-sketch", body_id.0));
        let extrude_id = FeatureId::new(format!("{}-extrude", body_id.0));
        if self.document.features.contains_key(&sketch_id) || self.document.features.contains_key(&extrude_id) {
            return Err(format!("Body '{}' 的特征 ID 与现有文档冲突。", body_id.0));
        }
        let sketch = polygon_sketch(&points)?;
        let cache_before = self.output_cache.borrow().clone();
        let before = self.document.clone();
        let result = (|| {
            self.document.bodies.insert(body_id.clone(), Body {
                id: body_id.clone(), name: body_name, tip: Some(extrude_id.clone()),
            });
            self.document.features.insert(sketch_id.clone(), FeatureNode {
                id: sketch_id.clone(), body: body_id.clone(), name: format!("{} 轮廓草图", body_id.0),
                definition: FeatureDefinition::Sketch { sketch },
                suppressed: false, state: FeatureState::Dirty, last_error: None,
            });
            self.document.features.insert(extrude_id.clone(), FeatureNode {
                id: extrude_id, body: body_id.clone(), name: format!("{} 拉伸", body_id.0),
                definition: FeatureDefinition::Extrude {
                    profile: sketch_id,
                    distance: ParameterValue::Scalar { value: depth_mm, unit: ParameterUnit::Millimeter },
                    symmetric: false,
                },
                suppressed: false, state: FeatureState::Dirty, last_error: None,
            });
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            let mut solids = self.rebuild_current_body_solids()?;
            self.mark_recomputed_features()?;
            solids.remove(&body_id).ok_or_else(|| format!("新建 Body '{}' 未产生 OCCT 实体。", body_id.0))
        })();
        match result {
            Ok(solid) => {
                self.undo.push(before);
                self.redo.clear();
                self.active_body_id = Some(body_id);
                Ok(solid)
            }
            Err(error) => {
                self.document = before;
                *self.output_cache.borrow_mut() = cache_before;
                Err(error)
            }
        }
    }

    pub fn create_body_rectangle_extrusion(
        &mut self, body_id: impl Into<String>, body_name: impl Into<String>,
        parameters: RectExtrudeParameters,
    ) -> Result<Solid, String> {
        validate_parameters(parameters)?;
        let body_id = BodyId::new(body_id);
        let body_name = body_name.into();
        if body_id.0.trim().is_empty() || body_name.trim().is_empty() {
            return Err("Body ID 和名称不能为空。".into());
        }
        if self.document.bodies.contains_key(&body_id) {
            return Err(format!("Body '{}' 已存在。", body_id.0));
        }
        let sketch_id = FeatureId::new(format!("{}-sketch", body_id.0));
        let extrude_id = FeatureId::new(format!("{}-extrude", body_id.0));
        if self.document.features.contains_key(&sketch_id) || self.document.features.contains_key(&extrude_id) {
            return Err(format!("Body '{}' 的特征 ID 与现有文档冲突。", body_id.0));
        }
        let cache_before = self.output_cache.borrow().clone();
        let before = self.document.clone();
        let result = (|| {
            self.document.bodies.insert(body_id.clone(), Body {
                id: body_id.clone(), name: body_name, tip: Some(extrude_id.clone()),
            });
            self.document.features.insert(sketch_id.clone(), FeatureNode {
                id: sketch_id.clone(), body: body_id.clone(), name: format!("{} 草图", body_id.0),
                definition: FeatureDefinition::Sketch {
                    sketch: rectangle_sketch(parameters.width, parameters.height),
                },
                suppressed: false, state: FeatureState::Dirty, last_error: None,
            });
            self.document.features.insert(extrude_id.clone(), FeatureNode {
                id: extrude_id, body: body_id.clone(), name: format!("{} 拉伸", body_id.0),
                definition: FeatureDefinition::Extrude {
                    profile: sketch_id,
                    distance: ParameterValue::Scalar { value: parameters.depth, unit: ParameterUnit::Millimeter },
                    symmetric: false,
                },
                suppressed: false, state: FeatureState::Dirty, last_error: None,
            });
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            let mut solids = self.rebuild_current_body_solids()?;
            self.mark_recomputed_features()?;
            solids.remove(&body_id).ok_or_else(|| format!("新建 Body '{}' 未产生 OCCT 实体。", body_id.0))
        })();
        match result {
            Ok(solid) => {
                self.undo.push(before);
                self.redo.clear();
                self.active_body_id = Some(body_id);
                Ok(solid)
            }
            Err(error) => {
                self.document = before;
                *self.output_cache.borrow_mut() = cache_before;
                Err(error)
            }
        }
    }

    /// Edit one or more native features and rebuild every Body atomically.
    pub fn edit_feature_definitions_all_bodies(
        &mut self, changes: Vec<(FeatureId, FeatureDefinition)>,
    ) -> Result<std::collections::BTreeMap<BodyId, Solid>, String> {
        if changes.is_empty() { return Err("至少需要一个特征定义变更。".into()); }
        let mut unique = std::collections::HashSet::with_capacity(changes.len());
        for (feature_id, definition) in &changes {
            if !unique.insert(feature_id.clone()) {
                return Err(format!("同一事务重复修改特征：{}", feature_id.0));
            }
            let existing = self.document.features.get(feature_id)
                .ok_or_else(|| format!("找不到待编辑特征：{}", feature_id.0))?;
            if std::mem::discriminant(&existing.definition) != std::mem::discriminant(definition) {
                return Err("特征编辑不能改变节点类型。".into());
            }
            definition.validate()?;
        }
        let history_candidates: BTreeSet<_> = changes.iter().filter_map(|(id, _)| {
            self.document.topology_reference_bindings_for_source(id)
                .into_iter().any(|(owner, _)| owner != *id).then_some(id.clone())
        }).collect();
        let history_edits: Vec<_> = history_candidates.iter().filter(|candidate| {
            !history_candidates.iter().any(|other| other != *candidate
                && self.feature_depends_on(candidate, other))
        }).cloned().collect();
        let history_scopes = self.independent_history_scopes(&history_edits, changes.iter().map(|(id, _)| id))?;
        let old_feature_outputs: BTreeMap<_, _> = history_edits.iter().map(|feature_id| {
            (feature_id.clone(), self.cached_feature_solid_shallow(feature_id))
        }).collect();
        let before = self.document.clone();
        let cache_before = self.output_cache.borrow().clone();
        let result = (|| {
            let mut impacted_features = BTreeSet::new();
            for (feature_id, definition) in &changes {
                self.document.features.get_mut(feature_id)
                    .ok_or_else(|| format!("找不到待编辑特征：{}", feature_id.0))?
                    .definition = definition.clone();
                impacted_features.extend(self.document.mark_dirty_from(feature_id).map_err(|error| error.to_string())?);
            }
            self.document.revision = self.document.revision.checked_add(1)
                .ok_or_else(|| "文档 revision 溢出，拒绝提交特征定义编辑。".to_owned())?;
            self.document.validate().map_err(|error| error.to_string())?;

            for feature_id in &history_edits {
                let old_output = old_feature_outputs.get(feature_id).and_then(Option::as_ref);
                self.recompute_and_migrate_edited_feature(feature_id, old_output)?;
                if !self.document.features.get(feature_id).is_some_and(|node| node.suppressed) {
                    let scope = history_scopes.get(feature_id)
                        .ok_or_else(|| format!("拓扑历史根 '{}' 缺少独立重算范围。", feature_id.0))?;
                    self.recompute_downstream_topology_chain(feature_id, scope)?;
                }
            }
            let solids = self.rebuild_current_body_solids()?;
            self.mark_recomputed_features()?;
            Ok(solids)
        })();
        match result {
            Ok(solids) => {
                self.undo.push(before);
                self.redo.clear();
                Ok(solids)
            }
            Err(error) => {
                self.document = before;
                *self.output_cache.borrow_mut() = cache_before;
                Err(error)
            }
        }
    }

    pub fn edit_modifier_parameter_all_bodies(
        &mut self, feature_id: &FeatureId, value_mm: f64,
    ) -> Result<std::collections::BTreeMap<BodyId, Solid>, String> {
        validate_depth(value_mm)?;
        let node = self.document.features.get(feature_id).ok_or("修饰特征不存在")?;
        let mut definition = node.definition.clone();
        match &mut definition {
            FeatureDefinition::Fillet { radius, .. } =>
                *radius = ParameterValue::Scalar { value: value_mm, unit: ParameterUnit::Millimeter },
            FeatureDefinition::Chamfer { distance, .. } =>
                *distance = ParameterValue::Scalar { value: value_mm, unit: ParameterUnit::Millimeter },
            _ => return Err("指定特征不是 Fillet/Chamfer".into()),
        }
        self.edit_feature_definitions_all_bodies(vec![(feature_id.clone(), definition)])
    }

    pub fn edit_shell_thickness_all_bodies(
        &mut self, feature_id: &FeatureId, thickness_mm: f64,
    ) -> Result<std::collections::BTreeMap<BodyId, Solid>, String> {
        if !thickness_mm.is_finite() || thickness_mm.abs() <= 1.0e-9 || thickness_mm.abs() > 1.0e6 {
            return Err("Shell 壁厚必须是非零有限毫米数值。".into());
        }
        let node = self.document.features.get(feature_id).ok_or("Shell 特征不存在")?;
        let FeatureDefinition::Shell { source, faces, .. } = &node.definition else {
            return Err("指定特征不是 Shell。".into());
        };
        self.edit_feature_definitions_all_bodies(vec![(
            feature_id.clone(),
            FeatureDefinition::Shell {
                source: source.clone(),
                thickness: ParameterValue::Scalar { value: thickness_mm, unit: ParameterUnit::Millimeter },
                faces: faces.clone(),
            },
        )])
    }

    pub fn edit_pocket_all_bodies(
        &mut self, pocket_id: &FeatureId, sketch: SketchDefinition,
        depth_mm: f64, extent: PocketExtent,
    ) -> Result<std::collections::BTreeMap<BodyId, Solid>, String> {
        if extent != PocketExtent::UpToFace { validate_depth(depth_mm)?; }
        let resolved = self.resolve_sketch_plane(&sketch)?;
        evaluate_profile(&resolved)?;
        let node = self.document.features.get(pocket_id).ok_or("Pocket 特征不存在")?;
        let FeatureDefinition::Pocket { target, profile, termination_face, .. } = &node.definition else {
            return Err("指定特征不是 Pocket。".into());
        };
        let definition = FeatureDefinition::Pocket {
            target: target.clone(), profile: profile.clone(),
            depth: ParameterValue::Scalar { value: depth_mm, unit: ParameterUnit::Millimeter },
            extent,
            termination_face: if extent == PocketExtent::UpToFace { termination_face.clone() } else { None },
        };
        self.edit_feature_definitions_all_bodies(vec![
            (profile.clone(), FeatureDefinition::Sketch { sketch }),
            (pocket_id.clone(), definition),
        ])
    }

    /// Append an OCCT solid-producing feature to an explicitly selected Body.
    /// The operation is atomic: document, Body tip, and cache roll back together.
    fn append_feature_to_body(
        &mut self,
        body_id: &BodyId,
        feature_id: FeatureId,
        feature_name: String,
        definition: FeatureDefinition,
    ) -> Result<Solid, String> {
        let body = self.document.bodies.get(body_id)
            .ok_or_else(|| format!("Body '{}' 不存在。", body_id.0))?;
        let previous_tip = body.tip.clone().ok_or_else(|| format!("Body '{}' 尚无实体 Tip。", body_id.0))?;
        if !definition.dependencies().contains(&previous_tip) {
            return Err("新特征必须显式依赖目标 Body 当前 Tip。".into());
        }
        if self.document.features.contains_key(&feature_id) {
            return Err(format!("Feature ID '{}' 已存在。", feature_id.0));
        }
        let old_source_solid = self.cached_feature_solid_shallow(&previous_tip);
        let cache_before = self.output_cache.borrow().clone();
        let before = self.document.clone();
        let result = (|| {
            self.document.features.insert(feature_id.clone(), FeatureNode {
                id: feature_id.clone(), body: body_id.clone(), name: feature_name,
                definition, suppressed: false, state: FeatureState::Dirty, last_error: None,
            });
            self.document.bodies.get_mut(body_id).expect("Body validated").tip = Some(feature_id.clone());
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            let mut solids = self.rebuild_current_body_solids()?;
            self.mark_recomputed_features()?;
            let downstream_bindings = self.document.topology_reference_bindings_for_source(&previous_tip)
                .into_iter().any(|(owner, _)| owner != feature_id);
            if downstream_bindings {
                let old_source = old_source_solid.as_ref().ok_or_else(|| format!(
                    "无法追加特征 '{}'：前序实体 '{}' 缺少 OCCT 缓存，不能安全迁移下游拓扑引用。",
                    feature_id.0, previous_tip.0
                ))?;
                let new_result = self.cached_feature_solid_shallow(&feature_id).ok_or_else(|| format!(
                    "新特征 '{}' 没有缓存 OCCT Solid，无法迁移下游拓扑引用。", feature_id.0
                ))?;
                if self.apply_topology_history_for_feature(&previous_tip, &feature_id, old_source, &new_result)? {
                    solids = self.rebuild_current_body_solids()?;
                    self.mark_recomputed_features()?;
                }
            }
            solids.remove(body_id).ok_or_else(|| format!("Body '{}' 重算后没有 OCCT 实体。", body_id.0))
        })();
        match result {
            Ok(solid) => {
                self.undo.push(before);
                self.redo.clear();
                self.active_body_id = Some(body_id.clone());
                Ok(solid)
            }
            Err(error) => {
                self.document = before;
                *self.output_cache.borrow_mut() = cache_before;
                Err(error)
            }
        }
    }

    pub fn create_pocket_on_body(
        &mut self, body_id: &BodyId, sketch: SketchDefinition, depth_mm: f64,
        extent: PocketExtent, termination_face: Option<TopologyReference>,
    ) -> Result<Solid, String> {
        if extent != PocketExtent::UpToFace { validate_depth(depth_mm)?; }
        let resolved = self.resolve_sketch_plane(&sketch)?;
        evaluate_profile(&resolved)?;
        let target = self.document.bodies.get(body_id)
            .and_then(|body| body.tip.clone())
            .ok_or_else(|| format!("Body '{}' 没有可切除的实体 Tip。", body_id.0))?;
        if let Some(face) = &termination_face {
            if extent != PocketExtent::UpToFace || face.source_feature != target
                || face.kind != TopologyReferenceKind::Face {
                return Err("Pocket 终止面必须是目标 Body 当前 Tip 的持久化 Face 引用。".into());
            }
        } else if extent == PocketExtent::UpToFace {
            return Err("Up To Face 必须提供持久化终止面引用。".into());
        }
        let sketch_id = self.next_pocket_feature_id(&format!("{}-pocket-sketch", body_id.0));
        let pocket_id = self.next_pocket_feature_id(&format!("{}-pocket", body_id.0));
        let sketch_node = FeatureNode {
            id: sketch_id.clone(), body: body_id.clone(), name: format!("{} Pocket 草图", body_id.0),
            definition: FeatureDefinition::Sketch { sketch },
            suppressed: false, state: FeatureState::Dirty, last_error: None,
        };
        let definition = FeatureDefinition::Pocket {
            target, profile: sketch_id.clone(),
            depth: ParameterValue::Scalar { value: depth_mm, unit: ParameterUnit::Millimeter },
            extent, termination_face,
        };
        let cache_before = self.output_cache.borrow().clone();
        let before = self.document.clone();
        let result = (|| {
            self.document.features.insert(sketch_id, sketch_node);
            self.append_feature_to_body(body_id, pocket_id.clone(),
                format!("{} Pocket", body_id.0), definition)
        })();
        match result {
            Ok(solid) => {
                let _ = self.undo.pop();
                self.undo.push(before);
                Ok(solid)
            }
            Err(error) => {
                self.document = before;
                *self.output_cache.borrow_mut() = cache_before;
                Err(error)
            }
        }
    }

    /// Create a Pocket from an existing first-class Sketch Feature.
    /// Unlike create_pocket_on_body, this does not clone/reinsert the sketch;
    /// the Pocket references the exact Sketch node already visible in the Feature Tree.
    pub fn create_pocket_from_sketch_feature(
        &mut self,
        body_id: &BodyId,
        sketch_feature_id: &FeatureId,
        depth_mm: f64,
        extent: PocketExtent,
        termination_face: Option<TopologyReference>,
    ) -> Result<Solid, String> {
        if extent != PocketExtent::UpToFace { validate_depth(depth_mm)?; }
        let sketch_node = self.document.features.get(sketch_feature_id)
            .ok_or_else(|| format!("Sketch Feature '{}' 不存在。", sketch_feature_id.0))?;
        if &sketch_node.body != body_id {
            return Err(format!("Sketch Feature '{}' 不属于 Body '{}'。", sketch_feature_id.0, body_id.0));
        }
        let FeatureDefinition::Sketch { sketch } = &sketch_node.definition else {
            return Err(format!("Feature '{}' 不是 Sketch，不能作为 Pocket 轮廓。", sketch_feature_id.0));
        };
        let resolved = self.resolve_sketch_plane(sketch)?;
        evaluate_profile(&resolved)?;
        let target = self.document.bodies.get(body_id)
            .and_then(|body| body.tip.clone())
            .ok_or_else(|| format!("Body '{}' 没有可切除的实体 Tip。", body_id.0))?;
        if target == *sketch_feature_id {
            return Err("Sketch Feature 不能同时作为实体 Tip 和 Pocket 输入轮廓。".into());
        }
        if let Some(face) = &termination_face {
            if extent != PocketExtent::UpToFace || face.source_feature != target
                || face.kind != TopologyReferenceKind::Face {
                return Err("Pocket 终止面必须是目标 Body 当前 Tip 的持久化 Face 引用。".into());
            }
        } else if extent == PocketExtent::UpToFace {
            return Err("Up To Face 必须提供持久化终止面引用。".into());
        }
        let pocket_id = self.next_pocket_feature_id(&format!("{}-pocket", body_id.0));
        self.append_feature_to_body(
            body_id,
            pocket_id,
            format!("{} Pocket（引用 {}）", body_id.0, sketch_feature_id.0),
            FeatureDefinition::Pocket {
                target,
                profile: sketch_feature_id.clone(),
                depth: ParameterValue::Scalar { value: depth_mm, unit: ParameterUnit::Millimeter },
                extent,
                termination_face,
            },
        )
    }

    /// Boolean two independently modeled Bodies through the OCCT evaluator.
    /// The target Body receives the Boolean feature; the tool Body and its
    /// original feature history remain independently addressable and visible.
    pub fn boolean_bodies(
        &mut self, target_body_id: &BodyId, tool_body_id: &BodyId,
        operation: super::feature::BooleanOperation,
    ) -> Result<Solid, String> {
        if target_body_id == tool_body_id {
            return Err("Boolean 的目标 Body 与工具 Body 必须不同。".into());
        }
        let target = self.document.bodies.get(target_body_id)
            .and_then(|body| body.tip.clone())
            .ok_or_else(|| format!("目标 Body '{}' 没有实体 Tip。", target_body_id.0))?;
        let tool = self.document.bodies.get(tool_body_id)
            .and_then(|body| body.tip.clone())
            .ok_or_else(|| format!("工具 Body '{}' 没有实体 Tip。", tool_body_id.0))?;
        let id = self.next_modifier_feature_id(&format!("{}-boolean", target_body_id.0));
        self.append_feature_to_body(
            target_body_id, id, format!("{} Boolean（{operation:?}）", target_body_id.0),
            FeatureDefinition::Boolean { target, tool, operation },
        )
    }


    /// Create a native parametric Hole feature on the current Body Tip.
    /// The circle cutter is generated from persisted center/diameter parameters
    /// and evaluated through the existing OCCT Pocket kernel path.
    pub fn create_hole_on_body(
        &mut self,
        body_id: &BodyId,
        center: [f64; 2],
        diameter_mm: f64,
        depth_mm: f64,
        extent: PocketExtent,
    ) -> Result<Solid, String> {
        self.create_hole_on_body_on_plane(body_id, SketchPlane::GlobalXy, center, diameter_mm, depth_mm, extent)
    }

    /// Create a native Hole on an explicit, stable local sketch frame.
    /// Placed frames support side bores and angled bores without a second kernel.
    pub fn create_hole_on_body_on_plane(
        &mut self,
        body_id: &BodyId,
        plane: SketchPlane,
        center: [f64; 2],
        diameter_mm: f64,
        depth_mm: f64,
        extent: PocketExtent,
    ) -> Result<Solid, String> {
        self.create_hole_on_body_internal(body_id, plane, center, diameter_mm, depth_mm, extent, None)
    }

    /// Create a native Hole that terminates at a persistent planar Face.
    pub fn create_hole_up_to_face(
        &mut self,
        body_id: &BodyId,
        plane: SketchPlane,
        center: [f64; 2],
        diameter_mm: f64,
        termination_face: TopologyReference,
    ) -> Result<Solid, String> {
        if termination_face.kind != TopologyReferenceKind::Face {
            return Err("Up To Face Hole requires a persistent Face reference.".into());
        }
        self.create_hole_on_body_internal(
            body_id, plane, center, diameter_mm, 1.0, PocketExtent::UpToFace, Some(termination_face),
        )
    }

    fn create_hole_on_body_internal(
        &mut self,
        body_id: &BodyId,
        plane: SketchPlane,
        center: [f64; 2],
        diameter_mm: f64,
        depth_mm: f64,
        extent: PocketExtent,
        termination_face: Option<TopologyReference>,
    ) -> Result<Solid, String> {
        if center.iter().any(|value| !value.is_finite()) {
            return Err("孔中心坐标必须是有限数值。".into());
        }
        match &plane {
            SketchPlane::Datum(id) => { self.document.resolved_datum_plane(id)?; }
            _ => plane.validate()?,
        }
        validate_depth(diameter_mm)?;
        if diameter_mm <= 0.0 {
            return Err("孔径必须是正数。".into());
        }
        if extent != PocketExtent::UpToFace { validate_depth(depth_mm)?; }
        let target = self.document.bodies.get(body_id)
            .and_then(|body| body.tip.clone())
            .ok_or_else(|| format!("Body '{}' 没有实体 Tip。", body_id.0))?;
        match (extent, termination_face.as_ref()) {
            (PocketExtent::UpToFace, Some(face))
                if face.source_feature == target && face.kind == TopologyReferenceKind::Face => {
                    let solid = self.current_body_solid(body_id)?;
                    super::topology::resolve_face_reference(&target, &solid, face)
                        .map_err(|error| format!("Hole 终止面无法解析：{error}"))?;
                }
            (PocketExtent::UpToFace, _) => return Err("Up To Face Hole 必须引用当前 Body Tip 上的持久化 Face。".into()),
            (_, Some(_)) => return Err("只有 Up To Face Hole 可以指定终止面。".into()),
            (_, None) => {}
        }
        let id = self.next_modifier_feature_id(&format!("{}-hole", body_id.0));
        self.append_feature_to_body(
            body_id, id, format!("{} Hole Ø{:.3}", body_id.0, diameter_mm),
            FeatureDefinition::Hole {
                target, plane, center,
                diameter: ParameterValue::Scalar { value: diameter_mm, unit: ParameterUnit::Millimeter },
                depth: ParameterValue::Scalar { value: if extent == PocketExtent::UpToFace { 1.0 } else { depth_mm }, unit: ParameterUnit::Millimeter },
                extent, termination_face,
            },
        )
    }

    /// Add a counterbore that is parametrically derived from the current blind Hole feature.
    /// The seat inherits the pilot hole's placement; callers cannot accidentally create
    /// an eccentric or undersized counterbore through this API.
    pub fn create_counterbore_for_hole(
        &mut self,
        body_id: &BodyId,
        hole_feature_id: &FeatureId,
        diameter_mm: f64,
        depth_mm: f64,
    ) -> Result<Solid, String> {
        let current_tip = self.document.bodies.get(body_id)
            .and_then(|body| body.tip.as_ref())
            .ok_or_else(|| format!("Body '{}' 没有实体 Tip。", body_id.0))?;
        if current_tip != hole_feature_id {
            return Err("沉孔必须直接建立在指定的当前 Hole 特征之后；请先检查 Body Tip。".into());
        }
        let hole = self.document.features.get(hole_feature_id)
            .ok_or_else(|| format!("Hole Feature '{}' 不存在。", hole_feature_id.0))?;
        if &hole.body != body_id {
            return Err("指定的 Hole Feature 不属于目标 Body。".into());
        }
        let (plane, center, hole_diameter, hole_depth) = match &hole.definition {
            FeatureDefinition::Hole {
                plane, center,
                diameter: ParameterValue::Scalar { value: hole_diameter, unit: ParameterUnit::Millimeter },
                depth: ParameterValue::Scalar { value: hole_depth, unit: ParameterUnit::Millimeter },
                extent: PocketExtent::Blind,
                ..
            } => (plane.clone(), *center, *hole_diameter, *hole_depth),
            FeatureDefinition::Hole { extent: PocketExtent::ThroughAll, .. } =>
                return Err("当前沉孔关联 API 暂只接受 Blind Hole；Through All 孔没有可验证的盲孔深度关系。".into()),
            FeatureDefinition::Hole { .. } =>
                return Err("关联沉孔要求 Hole 的直径和深度为已求值的毫米数值，且必须是 Blind。".into()),
            _ => return Err("指定的前序 Feature 不是原生 Hole。".into()),
        };
        validate_depth(diameter_mm)?;
        validate_depth(depth_mm)?;
        if !diameter_mm.is_finite() || diameter_mm <= hole_diameter + 1.0e-9 {
            return Err(format!("沉孔直径必须大于底孔直径 {:.6} mm。", hole_diameter));
        }
        if !depth_mm.is_finite() || depth_mm >= hole_depth - 1.0e-9 {
            return Err(format!("沉孔深度必须小于底孔深度 {:.6} mm。", hole_depth));
        }
        self.create_counterbore_on_body(body_id, plane, center, diameter_mm, depth_mm)
    }

    /// Create a true conical countersink derived from a preceding blind Hole.
    /// The included angle is the full cone angle (common standards: 82°, 90°, 100°, 120°).
    pub fn create_countersink_for_hole(
        &mut self,
        body_id: &BodyId,
        hole_feature_id: &FeatureId,
        outer_diameter_mm: f64,
        included_angle_degrees: f64,
    ) -> Result<Solid, String> {
        let current_tip = self.document.bodies.get(body_id)
            .and_then(|body| body.tip.as_ref())
            .ok_or_else(|| format!("Body '{}' 没有实体 Tip。", body_id.0))?;
        if current_tip != hole_feature_id {
            return Err("沉头孔必须直接建立在指定的当前 Hole 特征之后。".into());
        }
        let hole = self.document.features.get(hole_feature_id)
            .ok_or_else(|| format!("Hole Feature '{}' 不存在。", hole_feature_id.0))?;
        if &hole.body != body_id {
            return Err("指定的 Hole Feature 不属于目标 Body。".into());
        }
        let (plane, center, hole_diameter, hole_depth) = match &hole.definition {
            FeatureDefinition::Hole {
                plane, center, diameter, depth, extent: PocketExtent::Blind, ..
            } => {
                diameter.validate_positive("底孔直径")?;
                depth.validate_positive("底孔深度")?;
                (plane.clone(), *center, diameter.clone(), depth.clone())
            }
            _ => return Err("关联沉头孔目前要求前序特征为 Blind Hole。".into()),
        };
        validate_depth(outer_diameter_mm)?;
        if !included_angle_degrees.is_finite() || !(60.0..=120.0).contains(&included_angle_degrees) {
            return Err("沉头全角目前限定为 60°–120°（常用 82°/90°/100°/120°）。".into());
        }
        if let (
            ParameterValue::Scalar { value: hole_diameter_mm, unit: ParameterUnit::Millimeter },
            ParameterValue::Scalar { value: hole_depth_mm, unit: ParameterUnit::Millimeter },
        ) = (&hole_diameter, &hole_depth) {
            if !hole_diameter_mm.is_finite() || *hole_diameter_mm <= 0.0
                || outer_diameter_mm <= *hole_diameter_mm + 1.0e-9 {
                return Err("沉头大端直径必须大于底孔直径。".into());
            }
            let axial_depth = (outer_diameter_mm - *hole_diameter_mm) * 0.5
                / (included_angle_degrees.to_radians() * 0.5).tan();
            if !axial_depth.is_finite() || !hole_depth_mm.is_finite()
                || axial_depth <= 0.0 || axial_depth >= *hole_depth_mm - 1.0e-9 {
                return Err(format!(
                    "沉头锥深 {:.6} mm 必须小于底孔盲深 {:.6} mm。",
                    axial_depth, hole_depth_mm
                ));
            }
        }
        let target = hole_feature_id.clone();
        let id = self.next_modifier_feature_id(&format!("{}-countersink", body_id.0));
        self.append_feature_to_body(
            body_id, id,
            format!("{} Countersink Ø{:.3} × {:.1}°", body_id.0, outer_diameter_mm, included_angle_degrees),
            FeatureDefinition::Countersink {
                target,
                plane,
                center,
                hole_diameter,
                hole_depth,
                outer_diameter: ParameterValue::Scalar {
                    value: outer_diameter_mm, unit: ParameterUnit::Millimeter,
                },
                included_angle: ParameterValue::Scalar {
                    value: included_angle_degrees, unit: ParameterUnit::Degree,
                },
            },
        )
    }


    /// Add a native counterbore seat cut to the current Body Tip.
    /// Geometry is evaluated through the existing OCCT Pocket kernel path.
    fn create_counterbore_on_body(
        &mut self,
        body_id: &BodyId,
        plane: SketchPlane,
        center: [f64; 2],
        diameter_mm: f64,
        depth_mm: f64,
    ) -> Result<Solid, String> {
        if center.iter().any(|value| !value.is_finite()) {
            return Err("沉孔中心坐标必须是有限数值。".into());
        }
        match &plane {
            SketchPlane::Datum(id) => { self.document.resolved_datum_plane(id)?; }
            _ => plane.validate()?,
        }
        validate_depth(diameter_mm)?;
        validate_depth(depth_mm)?;
        if diameter_mm <= 0.0 || depth_mm <= 0.0 {
            return Err("沉孔直径和深度必须是正数。".into());
        }
        let target = self.document.bodies.get(body_id)
            .and_then(|body| body.tip.clone())
            .ok_or_else(|| format!("Body '{}' 没有实体 Tip。", body_id.0))?;
        let id = self.next_modifier_feature_id(&format!("{}-counterbore", body_id.0));
        self.append_feature_to_body(
            body_id, id, format!("{} Counterbore Ø{:.3} × {:.3}", body_id.0, diameter_mm, depth_mm),
            FeatureDefinition::Counterbore {
                target,
                plane,
                center,
                diameter: ParameterValue::Scalar { value: diameter_mm, unit: ParameterUnit::Millimeter },
                depth: ParameterValue::Scalar { value: depth_mm, unit: ParameterUnit::Millimeter },
            },
        )
    }

    pub fn create_fillet_on_body(
        &mut self, body_id: &BodyId, edges: &[TopologyReference], radius_mm: f64,
    ) -> Result<Solid, String> {
        validate_depth(radius_mm)?;
        let source = self.document.bodies.get(body_id).and_then(|body| body.tip.clone())
            .ok_or_else(|| format!("Body '{}' 没有实体 Tip。", body_id.0))?;
        if edges.is_empty() || edges.iter().any(|r| r.source_feature != source || r.kind != TopologyReferenceKind::Edge) {
            return Err("Fillet 边引用必须全部属于目标 Body 当前 Tip。".into());
        }
        let id = self.next_modifier_feature_id(&format!("{}-fillet", body_id.0));
        self.append_feature_to_body(body_id, id, format!("{} Fillet", body_id.0),
            FeatureDefinition::Fillet { source, radius: ParameterValue::Scalar { value: radius_mm, unit: ParameterUnit::Millimeter }, edges: edges.to_vec() })
    }

    pub fn create_chamfer_on_body(
        &mut self, body_id: &BodyId, edges: &[TopologyReference], distance_mm: f64,
    ) -> Result<Solid, String> {
        validate_depth(distance_mm)?;
        let source = self.document.bodies.get(body_id).and_then(|body| body.tip.clone())
            .ok_or_else(|| format!("Body '{}' 没有实体 Tip。", body_id.0))?;
        if edges.is_empty() || edges.iter().any(|r| r.source_feature != source || r.kind != TopologyReferenceKind::Edge) {
            return Err("Chamfer 边引用必须全部属于目标 Body 当前 Tip。".into());
        }
        let id = self.next_modifier_feature_id(&format!("{}-chamfer", body_id.0));
        self.append_feature_to_body(body_id, id, format!("{} Chamfer", body_id.0),
            FeatureDefinition::Chamfer { source, distance: ParameterValue::Scalar { value: distance_mm, unit: ParameterUnit::Millimeter }, edges: edges.to_vec() })
    }

    pub fn create_shell_on_body(
        &mut self, body_id: &BodyId, faces: &[TopologyReference], thickness_mm: f64,
    ) -> Result<Solid, String> {
        if !thickness_mm.is_finite() || thickness_mm.abs() <= 1.0e-9 || thickness_mm.abs() > 1.0e6 {
            return Err("Shell 壁厚必须是非零有限毫米数值。".into());
        }
        let source = self.document.bodies.get(body_id).and_then(|body| body.tip.clone())
            .ok_or_else(|| format!("Body '{}' 没有实体 Tip。", body_id.0))?;
        if faces.is_empty() || faces.iter().any(|r| r.source_feature != source || r.kind != TopologyReferenceKind::Face) {
            return Err("Shell 开口面引用必须属于目标 Body 当前 Tip。".into());
        }
        let id = self.next_modifier_feature_id(&format!("{}-shell", body_id.0));
        self.append_feature_to_body(body_id, id, format!("{} Shell", body_id.0),
            FeatureDefinition::Shell { source, thickness: ParameterValue::Scalar { value: thickness_mm, unit: ParameterUnit::Millimeter }, faces: faces.to_vec() })
    }


    pub fn create_rectangle_extrusion(&mut self, parameters: RectExtrudeParameters) -> Result<Solid, String> {
        validate_parameters(parameters)?;
        if !self.document.features.is_empty() || !self.document.bodies.is_empty() {
            return Err("当前原生文档已有特征；请使用参数编辑命令更新现有拉伸".into());
        }
        let before = self.document.clone();
        let result = (|| {
            let body_id = BodyId::new(BODY_ID);
            let sketch_id = FeatureId::new(SKETCH_ID);
            let extrude_id = FeatureId::new(EXTRUDE_ID);
            let sketch = rectangle_sketch(parameters.width, parameters.height);
            self.document.bodies.insert(body_id.clone(), Body {
                id: body_id.clone(), name: "主体".into(), tip: Some(extrude_id.clone()),
            });
            self.document.features.insert(sketch_id.clone(), FeatureNode {
                id: sketch_id.clone(), body: body_id.clone(), name: "草图（矩形）".into(),
                definition: FeatureDefinition::Sketch { sketch },
                suppressed: false, state: FeatureState::UpToDate, last_error: None,
            });
            self.document.features.insert(extrude_id.clone(), FeatureNode {
                id: extrude_id, body: body_id, name: "拉伸".into(),
                definition: FeatureDefinition::Extrude {
                    profile: sketch_id,
                    distance: ParameterValue::Scalar { value: parameters.depth, unit: ParameterUnit::Millimeter },
                    symmetric: false,
                },
                suppressed: false, state: FeatureState::UpToDate, last_error: None,
            });
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            self.rebuild_current_solid()
        })();
        match result {
            Ok(solid) => { self.undo.push(before); self.redo.clear(); Ok(solid) }
            Err(error) => { self.document = before; Err(error) }
        }
    }

    pub fn create_profile_extrusion(&mut self, points: Vec<[f64; 2]>, depth: f64) -> Result<Solid, String> {
        validate_profile_extrusion(&points, depth)?;
        if !self.document.features.is_empty() || !self.document.bodies.is_empty() {
            return Err("当前原生文档已有特征；请新建文档后创建轮廓拉伸".into());
        }
        let before = self.document.clone();
        let result = (|| {
            let body_id = BodyId::new(BODY_ID);
            let sketch_id = FeatureId::new(SKETCH_ID);
            let extrude_id = FeatureId::new(EXTRUDE_ID);
            let sketch = polygon_sketch(&points)?;
            self.document.bodies.insert(body_id.clone(), Body {
                id: body_id.clone(), name: "主体".into(), tip: Some(extrude_id.clone()),
            });
            self.document.features.insert(sketch_id.clone(), FeatureNode {
                id: sketch_id.clone(), body: body_id.clone(),
                name: format!("草图（{} 边轮廓）", points.len()),
                definition: FeatureDefinition::Sketch { sketch },
                suppressed: false, state: FeatureState::UpToDate, last_error: None,
            });
            self.document.features.insert(extrude_id, FeatureNode {
                id: FeatureId::new(EXTRUDE_ID), body: body_id, name: "拉伸".into(),
                definition: FeatureDefinition::Extrude {
                    profile: sketch_id,
                    distance: ParameterValue::Scalar { value: depth, unit: ParameterUnit::Millimeter },
                    symmetric: false,
                },
                suppressed: false, state: FeatureState::UpToDate, last_error: None,
            });
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            self.rebuild_current_solid()
        })();
        match result {
            Ok(solid) => { self.undo.push(before); self.redo.clear(); Ok(solid) }
            Err(error) => { self.document = before; Err(error) }
        }
    }

    /// Create a native Sketch → Revolve body from a closed XY profile.
    pub fn create_revolve(
        &mut self, sketch: SketchDefinition, axis: AxisReference, angle_degrees: f64,
    ) -> Result<Solid, String> {
        let resolved_sketch = self.resolve_sketch_plane(&sketch)?;
        validate_revolve_parameters(&resolved_sketch, &axis, angle_degrees)?;
        if !self.document.features.is_empty() || !self.document.bodies.is_empty() {
            return Err("当前原生文档已有特征；请新建文档后创建旋转实体".into());
        }
        let before = self.document.clone();
        let result = (|| {
            let body_id = BodyId::new(BODY_ID);
            let sketch_id = FeatureId::new(SKETCH_ID);
            let revolve_id = FeatureId::new(REVOLVE_ID);
            self.document.bodies.insert(body_id.clone(), Body {
                id: body_id.clone(), name: "主体".into(), tip: Some(revolve_id.clone()),
            });
            self.document.features.insert(sketch_id.clone(), FeatureNode {
                id: sketch_id.clone(), body: body_id.clone(),
                name: format!("旋转草图（{} 个曲线实体）", sketch.entities.len()),
                definition: FeatureDefinition::Sketch { sketch },
                suppressed: false, state: FeatureState::UpToDate, last_error: None,
            });
            self.document.features.insert(revolve_id.clone(), FeatureNode {
                id: revolve_id, body: body_id, name: format!("旋转（{angle_degrees:.3}°）"),
                definition: FeatureDefinition::Revolve {
                    profile: sketch_id,
                    axis,
                    angle: ParameterValue::Scalar { value: angle_degrees, unit: ParameterUnit::Degree },
                },
                suppressed: false, state: FeatureState::UpToDate, last_error: None,
            });
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            self.rebuild_current_solid()
        })();
        match result {
            Ok(solid) => { self.undo.push(before); self.redo.clear(); Ok(solid) }
            Err(error) => { self.document = before; Err(error) }
        }
    }

    /// Create a Revolve whose axis is stored in the profile Sketch's local frame.
    /// Datum Plane movement transforms the axis together with the Sketch.
    pub fn create_revolve_on_sketch_axis(
        &mut self, sketch: SketchDefinition, axis_origin_local: [f64; 2],
        axis_direction_local: [f64; 2], angle_degrees: f64,
    ) -> Result<Solid, String> {
        let resolved = self.resolve_sketch_plane(&sketch)?;
        let (origin, u, v, _) = resolved.plane.frame()?;
        let local = SketchLocalAxis { origin: axis_origin_local, direction: axis_direction_local };
        local.validate()?;
        let axis = AxisReference {
            origin: [
                origin[0] + u[0] * local.origin[0] + v[0] * local.origin[1],
                origin[1] + u[1] * local.origin[0] + v[1] * local.origin[1],
                origin[2] + u[2] * local.origin[0] + v[2] * local.origin[1],
            ],
            direction: [
                u[0] * local.direction[0] + v[0] * local.direction[1],
                u[1] * local.direction[0] + v[1] * local.direction[1],
                u[2] * local.direction[0] + v[2] * local.direction[1],
            ],
            sketch_local: Some(local),
        };
        self.create_revolve(sketch, axis, angle_degrees)
    }

    /// Create the first OCCT solid from an existing native Sketch Feature.
    /// The Sketch remains the single source of profile geometry in the Feature Tree.
    pub fn create_extrude_from_sketch_feature(
        &mut self,
        body_id: &BodyId,
        sketch_feature_id: &FeatureId,
        distance_mm: f64,
        symmetric: bool,
    ) -> Result<Solid, String> {
        validate_depth(distance_mm)?;
        let sketch_node = self.document.features.get(sketch_feature_id)
            .ok_or_else(|| format!("Sketch Feature '{}' 不存在。", sketch_feature_id.0))?;
        if &sketch_node.body != body_id {
            return Err(format!("Sketch Feature '{}' 不属于 Body '{}'。", sketch_feature_id.0, body_id.0));
        }
        let FeatureDefinition::Sketch { sketch } = &sketch_node.definition else {
            return Err(format!("Feature '{}' 不是 Sketch，不能作为 Extrude 轮廓。", sketch_feature_id.0));
        };
        let resolved = self.resolve_sketch_plane(sketch)?;
        evaluate_profile(&resolved)?;
        let body = self.document.bodies.get(body_id)
            .ok_or_else(|| format!("Body '{}' 不存在。", body_id.0))?;
        if body.tip.is_some() || self.document.features.values().any(|node| {
            &node.body == body_id && !matches!(&node.definition, FeatureDefinition::Sketch { .. })
        }) {
            return Err(format!("Body '{}' 已有实体特征；Extrude 只能作为首个实体特征。", body_id.0));
        }
        let extrude_id = self.next_pocket_feature_id(&format!("{}-extrude", body_id.0));
        let cache_before = self.output_cache.borrow().clone();
        let before = self.document.clone();
        let result = (|| {
            self.document.features.insert(extrude_id.clone(), FeatureNode {
                id: extrude_id.clone(),
                body: body_id.clone(),
                name: format!("{} 拉伸（{distance_mm:.3} mm）", body_id.0),
                definition: FeatureDefinition::Extrude {
                    profile: sketch_feature_id.clone(),
                    distance: ParameterValue::Scalar { value: distance_mm, unit: ParameterUnit::Millimeter },
                    symmetric,
                },
                suppressed: false,
                state: FeatureState::Dirty,
                last_error: None,
            });
            self.document.bodies.get_mut(body_id)
                .ok_or_else(|| format!("Body '{}' 不存在。", body_id.0))?.tip = Some(extrude_id);
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            let solids = self.rebuild_current_body_solids()?;
            self.mark_recomputed_features()?;
            solids.get(body_id).cloned()
                .ok_or_else(|| format!("Body '{}' 的 Extrude 未生成 OCCT 实体。", body_id.0))
        })();
        match result {
            Ok(solid) => {
                self.undo.push(before);
                self.redo.clear();
                self.active_body_id = Some(body_id.clone());
                Ok(solid)
            }
            Err(error) => {
                self.document = before;
                *self.output_cache.borrow_mut() = cache_before;
                Err(error)
            }
        }
    }

    /// Create a Revolve as the first solid-producing feature of an explicitly selected Body.
    /// The resulting B-Rep is built by the same OCCT evaluator as the legacy single-Body path.
    pub fn create_revolve_on_body(
        &mut self,
        body_id: &BodyId,
        sketch: SketchDefinition,
        axis: AxisReference,
        angle_degrees: f64,
    ) -> Result<Solid, String> {
        let resolved = self.resolve_sketch_plane(&sketch)?;
        validate_revolve_parameters(&resolved, &axis, angle_degrees)?;
        let body = self.document.bodies.get(body_id)
            .ok_or_else(|| format!("Body '{}' 不存在。", body_id.0))?;
        if body.tip.is_some() || self.document.features.values().any(|node| &node.body == body_id) {
            return Err(format!("Body '{}' 已有特征历史；Revolve 只能作为该 Body 的首个实体特征。", body_id.0));
        }
        let sketch_id = self.next_pocket_feature_id(&format!("{}-revolve-sketch", body_id.0));
        let revolve_id = self.next_pocket_feature_id(&format!("{}-revolve", body_id.0));
        let cache_before = self.output_cache.borrow().clone();
        let before = self.document.clone();
        let result = (|| {
            self.document.features.insert(sketch_id.clone(), FeatureNode {
                id: sketch_id.clone(), body: body_id.clone(),
                name: format!("{} 旋转草图", body_id.0),
                definition: FeatureDefinition::Sketch { sketch },
                suppressed: false, state: FeatureState::Dirty, last_error: None,
            });
            self.document.features.insert(revolve_id.clone(), FeatureNode {
                id: revolve_id.clone(), body: body_id.clone(),
                name: format!("{} 旋转（{angle_degrees:.3}°）", body_id.0),
                definition: FeatureDefinition::Revolve {
                    profile: sketch_id, axis,
                    angle: ParameterValue::Scalar { value: angle_degrees, unit: ParameterUnit::Degree },
                },
                suppressed: false, state: FeatureState::Dirty, last_error: None,
            });
            self.document.bodies.get_mut(body_id)
                .ok_or_else(|| format!("Body '{}' 不存在。", body_id.0))?.tip = Some(revolve_id);
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            let solids = self.rebuild_current_body_solids()?;
            self.mark_recomputed_features()?;
            solids.get(body_id).cloned()
                .ok_or_else(|| format!("Body '{}' 的 Revolve 未生成 OCCT 实体。", body_id.0))
        })();
        match result {
            Ok(solid) => {
                self.undo.push(before);
                self.redo.clear();
                self.active_body_id = Some(body_id.clone());
                Ok(solid)
            }
            Err(error) => {
                self.document = before;
                *self.output_cache.borrow_mut() = cache_before;
                Err(error)
            }
        }
    }

    /// Create the first solid feature from an existing native Sketch Feature.
    /// Existing Sketch nodes are retained and referenced directly by the Revolve history.
    pub fn create_revolve_from_sketch_feature(
        &mut self,
        body_id: &BodyId,
        sketch_feature_id: &FeatureId,
        axis: AxisReference,
        angle_degrees: f64,
    ) -> Result<Solid, String> {
        let sketch_node = self.document.features.get(sketch_feature_id)
            .ok_or_else(|| format!("Sketch Feature '{}' 不存在。", sketch_feature_id.0))?;
        if &sketch_node.body != body_id {
            return Err(format!("Sketch Feature '{}' 不属于 Body '{}'。", sketch_feature_id.0, body_id.0));
        }
        let FeatureDefinition::Sketch { sketch } = &sketch_node.definition else {
            return Err(format!("Feature '{}' 不是 Sketch，不能作为 Revolve 轮廓。", sketch_feature_id.0));
        };
        let resolved = self.resolve_sketch_plane(sketch)?;
        validate_revolve_parameters(&resolved, &axis, angle_degrees)?;
        let body = self.document.bodies.get(body_id)
            .ok_or_else(|| format!("Body '{}' 不存在。", body_id.0))?;
        if body.tip.is_some() || self.document.features.values().any(|node| {
            &node.body == body_id && !matches!(&node.definition, FeatureDefinition::Sketch { .. })
        }) {
            return Err(format!("Body '{}' 已有实体特征；Revolve 只能作为首个实体特征。", body_id.0));
        }
        let revolve_id = self.next_pocket_feature_id(&format!("{}-revolve", body_id.0));
        let cache_before = self.output_cache.borrow().clone();
        let before = self.document.clone();
        let result = (|| {
            self.document.features.insert(revolve_id.clone(), FeatureNode {
                id: revolve_id.clone(),
                body: body_id.clone(),
                name: format!("{} 旋转（{angle_degrees:.3}°）", body_id.0),
                definition: FeatureDefinition::Revolve {
                    profile: sketch_feature_id.clone(),
                    axis,
                    angle: ParameterValue::Scalar { value: angle_degrees, unit: ParameterUnit::Degree },
                },
                suppressed: false,
                state: FeatureState::Dirty,
                last_error: None,
            });
            self.document.bodies.get_mut(body_id)
                .ok_or_else(|| format!("Body '{}' 不存在。", body_id.0))?.tip = Some(revolve_id);
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            let solids = self.rebuild_current_body_solids()?;
            self.mark_recomputed_features()?;
            solids.get(body_id).cloned()
                .ok_or_else(|| format!("Body '{}' 的 Revolve 未生成 OCCT 实体。", body_id.0))
        })();
        match result {
            Ok(solid) => {
                self.undo.push(before);
                self.redo.clear();
                self.active_body_id = Some(body_id.clone());
                Ok(solid)
            }
            Err(error) => {
                self.document = before;
                *self.output_cache.borrow_mut() = cache_before;
                Err(error)
            }
        }
    }

    /// Revolve axis expressed in the source Sketch's local 2D frame.
    /// Datum Plane movement transforms the axis together with the Sketch.
    pub fn create_revolve_on_body_sketch_axis(
        &mut self,
        body_id: &BodyId,
        sketch: SketchDefinition,
        axis_origin_local: [f64; 2],
        axis_direction_local: [f64; 2],
        angle_degrees: f64,
    ) -> Result<Solid, String> {
        let resolved = self.resolve_sketch_plane(&sketch)?;
        let (origin, u, v, _) = resolved.plane.frame()?;
        let local = SketchLocalAxis { origin: axis_origin_local, direction: axis_direction_local };
        local.validate()?;
        let axis = AxisReference {
            origin: [
                origin[0] + u[0] * local.origin[0] + v[0] * local.origin[1],
                origin[1] + u[1] * local.origin[0] + v[1] * local.origin[1],
                origin[2] + u[2] * local.origin[0] + v[2] * local.origin[1],
            ],
            direction: [
                u[0] * local.direction[0] + v[0] * local.direction[1],
                u[1] * local.direction[0] + v[1] * local.direction[1],
                u[2] * local.direction[0] + v[2] * local.direction[1],
            ],
            sketch_local: Some(local),
        };
        self.create_revolve_on_body(body_id, sketch, axis, angle_degrees)
    }

    /// Atomically edit the profile, axis and angle of an existing native Revolve.
    /// Edit the Revolve and its driving Sketch in the selected Body, then
    /// atomically recompute every dependent Body (including downstream Booleans).
    pub fn edit_revolve_on_body(
        &mut self,
        body_id: &BodyId,
        sketch: SketchDefinition,
        axis: AxisReference,
        angle_degrees: f64,
    ) -> Result<std::collections::BTreeMap<BodyId, Solid>, String> {
        let resolved = self.resolve_sketch_plane(&sketch)?;
        validate_revolve_parameters(&resolved, &axis, angle_degrees)?;
        let tip = self.document.bodies.get(body_id)
            .and_then(|body| body.tip.as_ref())
            .ok_or_else(|| format!("Body '{}' 没有可编辑的 Revolve Tip。", body_id.0))?;
        let node = self.document.features.get(tip).ok_or("Body Tip 特征不存在")?;
        let FeatureDefinition::Revolve { profile, .. } = &node.definition else {
            return Err("当前 Body 的 Tip 不是 Revolve；不能用 Revolve 编辑器修改。".into());
        };
        let profile_id = profile.clone();
        self.edit_feature_definitions_all_bodies(vec![
            (profile_id.clone(), FeatureDefinition::Sketch { sketch }),
            (tip.clone(), FeatureDefinition::Revolve {
                profile: profile_id,
                axis,
                angle: ParameterValue::Scalar { value: angle_degrees, unit: ParameterUnit::Degree },
            }),
        ])
    }

    pub fn edit_revolve(
        &mut self,
        sketch: SketchDefinition,
        axis: AxisReference,
        angle_degrees: f64,
    ) -> Result<Solid, String> {
        self.validate_supported_document()?;
        let resolved_sketch = self.resolve_sketch_plane(&sketch)?;
        validate_revolve_parameters(&resolved_sketch, &axis, angle_degrees)?;
        let revolve_id = FeatureId::new(REVOLVE_ID);
        let revolve_node = self.document.features.get(&revolve_id)
            .ok_or("当前文档没有可编辑的 Revolve 特征")?;
        let FeatureDefinition::Revolve { profile, .. } = &revolve_node.definition else {
            return Err("旋转特征定义类型不匹配".into());
        };
        let sketch_id = profile.clone();
        let definition = FeatureDefinition::Revolve {
            profile: sketch_id.clone(),
            axis,
            angle: ParameterValue::Scalar { value: angle_degrees, unit: ParameterUnit::Degree },
        };
        self.edit_feature_definitions(vec![
            (sketch_id, FeatureDefinition::Sketch { sketch }),
            (revolve_id, definition),
        ])
    }

    /// Append a sketch-driven Boolean feature. The tool is a real OCCT-backed
    /// secondary Body in the feature graph; only the Boolean result remains the
    /// primary Body tip, so the tool is not emitted as a second viewport solid.
    /// Create a native swept solid from two independent sketch definitions.
    /// OCCT owns the swept surface and resulting B-Rep; this method only records
    /// the parametric inputs and commits the feature transaction.
    /// Create a positioned multi-section Loft using OCCT's native B-Rep builder.
    /// Create an OCCT Loft as the first solid feature of an explicitly selected Body.
    pub fn create_loft_on_body(
        &mut self,
        body_id: &BodyId,
        sections: Vec<SketchDefinition>,
        offsets: Vec<[f64; 3]>,
        ruled: bool,
    ) -> Result<Solid, String> {
        if sections.len() < 2 || sections.len() != offsets.len() {
            return Err("Loft 至少需要两个截面，并为每个截面指定一个三维偏移。".into());
        }
        for (index, section) in sections.iter().enumerate() {
            section.validate()?;
            if !matches!(&section.plane, SketchPlane::GlobalXy) {
                return Err(format!("Loft 截面 {} 首版仅支持 GlobalXY 草图。", index + 1));
            }
            evaluate_profile(section)?;
            if offsets[index].iter().any(|value| !value.is_finite()) {
                return Err(format!("Loft 截面 {} 的偏移必须是有限数值。", index + 1));
            }
        }
        if offsets.windows(2).any(|pair| {
            (pair[1][0] - pair[0][0]).hypot(pair[1][1] - pair[0][1]).hypot(pair[1][2] - pair[0][2]) <= 1.0e-9
        }) {
            return Err("相邻 Loft 截面必须位于不同位置。".into());
        }
        let body = self.document.bodies.get(body_id)
            .ok_or_else(|| format!("Body '{}' 不存在。", body_id.0))?;
        if body.tip.is_some() || self.document.features.values().any(|node| &node.body == body_id) {
            return Err(format!("Body '{}' 已有特征历史；Loft 只能作为该 Body 的首个实体特征。", body_id.0));
        }
        let section_ids: Vec<_> = (0..sections.len()).map(|index| {
            self.next_pocket_feature_id(&format!("{}-loft-section-{}", body_id.0, index + 1))
        }).collect();
        let loft_id = self.next_pocket_feature_id(&format!("{}-loft", body_id.0));
        let cache_before = self.output_cache.borrow().clone();
        let before = self.document.clone();
        let result = (|| {
            for (index, (id, sketch)) in section_ids.iter().cloned().zip(sections).enumerate() {
                self.document.features.insert(id.clone(), FeatureNode {
                    id, body: body_id.clone(), name: format!("{} Loft 截面 {}", body_id.0, index + 1),
                    definition: FeatureDefinition::Sketch { sketch },
                    suppressed: false, state: FeatureState::Dirty, last_error: None,
                });
            }
            self.document.features.insert(loft_id.clone(), FeatureNode {
                id: loft_id.clone(), body: body_id.clone(), name: format!("{} 放样", body_id.0),
                definition: FeatureDefinition::Loft { profiles: section_ids, offsets, ruled },
                suppressed: false, state: FeatureState::Dirty, last_error: None,
            });
            self.document.bodies.get_mut(body_id)
                .ok_or_else(|| format!("Body '{}' 不存在。", body_id.0))?.tip = Some(loft_id);
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            let solids = self.rebuild_current_body_solids()?;
            self.mark_recomputed_features()?;
            solids.get(body_id).cloned()
                .ok_or_else(|| format!("Body '{}' 的 Loft 未生成 OCCT 实体。", body_id.0))
        })();
        match result {
            Ok(solid) => {
                self.undo.push(before);
                self.redo.clear();
                self.active_body_id = Some(body_id.clone());
                Ok(solid)
            }
            Err(error) => {
                self.document = before;
                *self.output_cache.borrow_mut() = cache_before;
                Err(error)
            }
        }
    }

    pub fn create_loft(
        &mut self,
        sections: Vec<SketchDefinition>,
        offsets: Vec<[f64; 3]>,
        ruled: bool,
    ) -> Result<Solid, String> {
        if sections.len() < 2 || sections.len() != offsets.len() {
            return Err("Loft 至少需要两个截面，并为每个截面指定一个三维偏移。".into());
        }
        for (index, section) in sections.iter().enumerate() {
            section.validate()?;
            if !matches!(&section.plane, SketchPlane::GlobalXy) {
                return Err(format!("Loft 截面 {} 首版仅支持 GlobalXY 草图。", index + 1));
            }
            evaluate_profile(section)?;
            if offsets[index].iter().any(|value| !value.is_finite()) {
                return Err(format!("Loft 截面 {} 的偏移必须是有限数值。", index + 1));
            }
        }
        if offsets.windows(2).any(|pair| {
            (pair[1][0] - pair[0][0]).hypot(pair[1][1] - pair[0][1]).hypot(pair[1][2] - pair[0][2]) <= 1.0e-9
        }) {
            return Err("相邻 Loft 截面必须位于不同位置。".into());
        }
        if !self.document.features.is_empty() || !self.document.bodies.is_empty() {
            return Err("当前 Loft 创建入口用于独立原生 Body；暂不隐式改写现有实体链。".into());
        }
        let before = self.document.clone();
        let result = (|| {
            let body_id = BodyId::new(BODY_ID);
            let section_ids: Vec<_> = (0..sections.len())
                .map(|index| FeatureId::new(format!("loft-section-{index}")))
                .collect();
            let loft_id = FeatureId::new("loft-main");
            self.document.bodies.insert(body_id.clone(), Body {
                id: body_id.clone(),
                name: "Loft Body".into(),
                tip: None,
            });
            for (index, (id, sketch)) in section_ids.iter().cloned().zip(sections).enumerate() {
                self.document.features.insert(id.clone(), FeatureNode {
                    id,
                    body: body_id.clone(),
                    name: format!("Loft 截面 {}", index + 1),
                    definition: FeatureDefinition::Sketch { sketch },
                    suppressed: false,
                    state: FeatureState::Dirty,
                    last_error: None,
                });
            }
            self.document.features.insert(loft_id.clone(), FeatureNode {
                id: loft_id.clone(),
                body: body_id.clone(),
                name: "放样".into(),
                definition: FeatureDefinition::Loft {
                    profiles: section_ids,
                    offsets,
                    ruled,
                },
                suppressed: false,
                state: FeatureState::Dirty,
                last_error: None,
            });
            self.document.bodies.get_mut(&body_id).ok_or("Loft Body 创建失败")?.tip = Some(loft_id);
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            self.validate_loft_document()?;
            let solid = self.rebuild_current_solid()?;
            for node in self.document.features.values_mut() {
                node.state = FeatureState::UpToDate;
                node.last_error = None;
            }
            Ok(solid)
        })();
        match result {
            Ok(solid) => {
                self.undo.push(before);
                self.redo.clear();
                Ok(solid)
            }
            Err(error) => {
                self.document = before;
                Err(error)
            }
        }
    }

    fn validate_loft_document(&self) -> Result<(), String> {
        self.document.validate().map_err(|error| error.to_string())?;
        if self.document.bodies.len() != 1 {
            return Err("当前 Loft 闭环要求一个 Body。".into());
        }
        let body = self.document.bodies.get(&BodyId::new(BODY_ID)).ok_or("Loft Body 不存在")?;
        let loft = self.document.features.get(&FeatureId::new("loft-main")).ok_or("Loft 特征不存在")?;
        let FeatureDefinition::Loft { profiles, offsets, .. } = &loft.definition else {
            return Err("末端特征不是 Loft。".into());
        };
        if body.tip.as_ref() != Some(&loft.id) || loft.body != body.id || loft.suppressed {
            return Err("Loft 必须是唯一 Body 的有效末端特征。".into());
        }
        if profiles.len() < 2 || profiles.len() != offsets.len()
            || self.document.features.len() != profiles.len() + 1 {
            return Err("Loft 文档必须由多个独立截面和一个 Loft 特征组成。".into());
        }
        for profile in profiles {
            let node = self.document.features.get(profile).ok_or("Loft 截面不存在")?;
            if node.body != body.id || node.suppressed {
                return Err("Loft 截面必须属于同一 Body 且未被抑制。".into());
            }
            let FeatureDefinition::Sketch { sketch } = &node.definition else {
                return Err("Loft 输入必须是 Sketch 特征。".into());
            };
            sketch.validate()?;
            evaluate_profile(sketch)?;
        }
        let plan = self.document.recompute_plan().map_err(|error| error.to_string())?;
        if plan.ordered_features.len() != profiles.len() + 1 {
            return Err("Loft 依赖图必须包含所有截面和一个 Loft 特征。".into());
        }
        Ok(())
    }

    /// Create an OCCT Sweep as the first solid feature of an explicitly selected Body.
    pub fn create_sweep_on_body(
        &mut self,
        body_id: &BodyId,
        profile: SketchDefinition,
        path: SketchDefinition,
    ) -> Result<Solid, String> {
        profile.validate()?;
        path.validate()?;
        evaluate_profile(&profile)?;
        if !matches!(&profile.plane, SketchPlane::GlobalXy)
            || !matches!(&path.plane, SketchPlane::GlobalXy) {
            return Err("Sweep 首版仅支持 GlobalXY 截面与路径草图。".into());
        }
        if path.entities.is_empty() || path.entities.iter().any(|entity| {
            !matches!(&entity.geometry, SketchEntityGeometry::Line { .. })
        }) {
            return Err("Sweep 路径必须由至少一条直线组成。".into());
        }
        let body = self.document.bodies.get(body_id)
            .ok_or_else(|| format!("Body '{}' 不存在。", body_id.0))?;
        if body.tip.is_some() || self.document.features.values().any(|node| &node.body == body_id) {
            return Err(format!("Body '{}' 已有特征历史；Sweep 只能作为该 Body 的首个实体特征。", body_id.0));
        }
        let profile_id = self.next_pocket_feature_id(&format!("{}-sweep-profile", body_id.0));
        let path_id = self.next_pocket_feature_id(&format!("{}-sweep-path", body_id.0));
        let sweep_id = self.next_pocket_feature_id(&format!("{}-sweep", body_id.0));
        let cache_before = self.output_cache.borrow().clone();
        let before = self.document.clone();
        let result = (|| {
            for (id, name, sketch) in [
                (profile_id.clone(), format!("{} Sweep 截面", body_id.0), profile),
                (path_id.clone(), format!("{} Sweep 路径", body_id.0), path),
            ] {
                self.document.features.insert(id.clone(), FeatureNode {
                    id, body: body_id.clone(), name,
                    definition: FeatureDefinition::Sketch { sketch },
                    suppressed: false, state: FeatureState::Dirty, last_error: None,
                });
            }
            self.document.features.insert(sweep_id.clone(), FeatureNode {
                id: sweep_id.clone(), body: body_id.clone(), name: format!("{} 扫掠", body_id.0),
                definition: FeatureDefinition::Sweep { profile: profile_id, path: path_id },
                suppressed: false, state: FeatureState::Dirty, last_error: None,
            });
            self.document.bodies.get_mut(body_id)
                .ok_or_else(|| format!("Body '{}' 不存在。", body_id.0))?.tip = Some(sweep_id);
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            let solids = self.rebuild_current_body_solids()?;
            self.mark_recomputed_features()?;
            solids.get(body_id).cloned()
                .ok_or_else(|| format!("Body '{}' 的 Sweep 未生成 OCCT 实体。", body_id.0))
        })();
        match result {
            Ok(solid) => {
                self.undo.push(before);
                self.redo.clear();
                self.active_body_id = Some(body_id.clone());
                Ok(solid)
            }
            Err(error) => {
                self.document = before;
                *self.output_cache.borrow_mut() = cache_before;
                Err(error)
            }
        }
    }

    pub fn create_sweep(
        &mut self,
        profile: SketchDefinition,
        path: SketchDefinition,
    ) -> Result<Solid, String> {
        profile.validate()?;
        path.validate()?;
        evaluate_profile(&profile)?;
        if !matches!(&profile.plane, SketchPlane::GlobalXy)
            || !matches!(&path.plane, SketchPlane::GlobalXy) {
            return Err("Sweep 首版仅支持 GlobalXY 截面与路径草图。".into());
        }
        if path.entities.is_empty() || path.entities.iter().any(|entity| {
            !matches!(&entity.geometry, SketchEntityGeometry::Line { .. })
        }) {
            return Err("Sweep 路径必须由至少一条直线组成。".into());
        }
        if !self.document.features.is_empty() || !self.document.bodies.is_empty() {
            return Err("当前 Sweep 创建入口用于独立原生 Body；请在空白文档中创建，避免隐式改写现有实体链。".into());
        }
        let before = self.document.clone();
        let result = (|| {
            let body_id = BodyId::new(BODY_ID);
            let profile_id = FeatureId::new("sweep-profile");
            let path_id = FeatureId::new("sweep-path");
            let sweep_id = FeatureId::new("sweep-main");
            self.document.bodies.insert(body_id.clone(), Body {
                id: body_id.clone(),
                name: "Sweep Body".into(),
                tip: None,
            });
            for (id, name, sketch) in [
                (profile_id.clone(), "Sweep 截面".to_string(), profile),
                (path_id.clone(), "Sweep 路径".to_string(), path),
            ] {
                self.document.features.insert(id.clone(), FeatureNode {
                    id,
                    body: body_id.clone(),
                    name,
                    definition: FeatureDefinition::Sketch { sketch },
                    suppressed: false,
                    state: FeatureState::Dirty,
                    last_error: None,
                });
            }
            self.document.features.insert(sweep_id.clone(), FeatureNode {
                id: sweep_id.clone(),
                body: body_id.clone(),
                name: "扫掠".into(),
                definition: FeatureDefinition::Sweep { profile: profile_id, path: path_id },
                suppressed: false,
                state: FeatureState::Dirty,
                last_error: None,
            });
            self.document.bodies.get_mut(&body_id).ok_or("Sweep Body 创建失败")?.tip = Some(sweep_id);
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            self.validate_sweep_document()?;
            let solid = self.rebuild_current_solid()?;
            for node in self.document.features.values_mut() {
                node.state = FeatureState::UpToDate;
                node.last_error = None;
            }
            Ok(solid)
        })();
        match result {
            Ok(solid) => {
                self.undo.push(before);
                self.redo.clear();
                Ok(solid)
            }
            Err(error) => {
                self.document = before;
                Err(error)
            }
        }
    }

    fn validate_sweep_document(&self) -> Result<(), String> {
        self.document.validate().map_err(|error| error.to_string())?;
        if self.document.bodies.len() != 1 || self.document.features.len() != 3 {
            return Err("当前 Sweep 闭环要求一个 Body、两个 Sketch 和一个 Sweep。".into());
        }
        let body = self.document.bodies.get(&BodyId::new(BODY_ID)).ok_or("Sweep Body 不存在")?;
        let sweep = self.document.features.get(&FeatureId::new("sweep-main")).ok_or("Sweep 特征不存在")?;
        let FeatureDefinition::Sweep { profile, path } = &sweep.definition else {
            return Err("末端特征不是 Sweep。".into());
        };
        if body.tip.as_ref() != Some(&sweep.id) || sweep.body != body.id || sweep.suppressed {
            return Err("Sweep 必须是唯一 Body 的有效末端特征。".into());
        }
        for (id, expected) in [(profile, "sweep-profile"), (path, "sweep-path")] {
            if id.0 != expected { return Err("Sweep 必须引用独立的截面和路径草图。".into()); }
            let node = self.document.features.get(id).ok_or("Sweep 输入草图不存在")?;
            if node.body != body.id || node.suppressed {
                return Err("Sweep 输入草图必须属于同一 Body 且未被抑制。".into());
            }
            let FeatureDefinition::Sketch { sketch } = &node.definition else {
                return Err("Sweep 输入必须是 Sketch 特征。".into());
            };
            sketch.validate()?;
        }
        let FeatureDefinition::Sketch { sketch: profile_sketch } =
            &self.document.features.get(profile).ok_or("Sweep 截面草图不存在")?.definition else { unreachable!() };
        evaluate_profile(profile_sketch)?;
        let FeatureDefinition::Sketch { sketch: path_sketch } =
            &self.document.features.get(path).ok_or("Sweep 路径草图不存在")?.definition else { unreachable!() };
        if path_sketch.entities.is_empty() || path_sketch.entities.iter().any(|entity| {
            !matches!(&entity.geometry, SketchEntityGeometry::Line { .. })
        }) {
            return Err("Sweep 路径仅支持有序直线段。".into());
        }
        let plan = self.document.recompute_plan().map_err(|error| error.to_string())?;
        if plan.ordered_features.len() != 3 {
            return Err("Sweep 依赖图必须包含两个草图和一个 Sweep 特征。".into());
        }
        Ok(())
    }

    pub fn create_boolean_from_sketch(
        &mut self,
        tool_sketch: SketchDefinition,
        tool_depth_mm: f64,
        operation: super::feature::BooleanOperation,
    ) -> Result<Solid, String> {
        validate_depth(tool_depth_mm)?;
        evaluate_profile(&tool_sketch)?;
        self.validate_supported_document()?;
        if self.document.bodies.is_empty()
            || !self.document.bodies.contains_key(&BodyId::new(BODY_ID))
        {
            return Err("Boolean 创建命令需要已有的主 Body。".into());
        }

        let before = self.document.clone();
        let result = (|| {
            let primary_body = BodyId::new(BODY_ID);
            let target_id = self.document.bodies.get(&primary_body)
                .and_then(|body| body.tip.clone())
                .ok_or("Boolean 主 Body 没有末端实体特征")?;

            let mut body_suffix = 1usize;
            let tool_body = loop {
                let candidate = BodyId::new(format!("boolean-tool-body-{body_suffix}"));
                if !self.document.bodies.contains_key(&candidate) { break candidate; }
                body_suffix += 1;
            };
            let tool_sketch_id = self.next_pocket_feature_id("boolean-tool-sketch");
            let tool_extrude_id = self.next_pocket_feature_id("boolean-tool-extrude");
            let boolean_id = self.next_modifier_feature_id("boolean-main");

            self.document.bodies.insert(tool_body.clone(), Body {
                id: tool_body.clone(),
                name: "布尔工具".into(),
                tip: None,
            });
            self.document.features.insert(tool_sketch_id.clone(), FeatureNode {
                id: tool_sketch_id.clone(),
                body: tool_body.clone(),
                name: "布尔工具草图".into(),
                definition: FeatureDefinition::Sketch { sketch: tool_sketch },
                suppressed: false,
                state: FeatureState::Dirty,
                last_error: None,
            });
            self.document.features.insert(tool_extrude_id.clone(), FeatureNode {
                id: tool_extrude_id.clone(),
                body: tool_body,
                name: "布尔工具拉伸".into(),
                definition: FeatureDefinition::Extrude {
                    profile: tool_sketch_id,
                    distance: ParameterValue::Scalar {
                        value: tool_depth_mm,
                        unit: ParameterUnit::Millimeter,
                    },
                    symmetric: false,
                },
                suppressed: false,
                state: FeatureState::Dirty,
                last_error: None,
            });
            self.document.features.insert(boolean_id.clone(), FeatureNode {
                id: boolean_id.clone(),
                body: primary_body.clone(),
                name: format!("布尔运算（{operation:?}）"),
                definition: FeatureDefinition::Boolean {
                    target: target_id,
                    tool: tool_extrude_id,
                    operation,
                },
                suppressed: false,
                state: FeatureState::Dirty,
                last_error: None,
            });
            self.document.bodies.get_mut(&primary_body)
                .ok_or("Boolean 主 Body 不存在")?.tip = Some(boolean_id);
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            self.validate_boolean_document()?;
            let solid = self.rebuild_current_solid()?;
            for node in self.document.features.values_mut() {
                node.state = FeatureState::UpToDate;
                node.last_error = None;
            }
            Ok(solid)
        })();

        match result {
            Ok(solid) => {
                self.undo.push(before);
                self.redo.clear();
                Ok(solid)
            }
            Err(error) => {
                self.document = before;
                Err(error)
            }
        }
    }

    pub fn create_pocket(&mut self, sketch: SketchDefinition, depth: f64) -> Result<Solid, String> {
        self.create_pocket_with_extent(sketch, depth, PocketExtent::Blind)
    }

    pub fn create_through_all_pocket(&mut self, sketch: SketchDefinition) -> Result<Solid, String> {
        self.create_pocket_with_extent(sketch, 1.0, PocketExtent::ThroughAll)
    }

    /// Create a true Up To Face Pocket from a persistent reference on the current Body tip.
    pub fn create_pocket_up_to_face(&mut self, sketch: SketchDefinition, face_index: usize) -> Result<Solid, String> {
        let references = self.capture_current_face_references(&[face_index])?;
        let face = references.into_iter().next().ok_or("未能捕获 Pocket 终止面。")?;
        self.create_pocket_with_termination_face(sketch, face)
    }

    pub fn create_pocket_with_termination_face(
        &mut self, sketch: SketchDefinition, termination_face: TopologyReference,
    ) -> Result<Solid, String> {
        let target = self.document.bodies.get(&BodyId::new(BODY_ID))
            .and_then(|body| body.tip.clone()).ok_or("原生主体没有有效末端实体特征")?;
        if termination_face.source_feature != target || termination_face.kind != TopologyReferenceKind::Face {
            return Err("Pocket 终止面必须引用当前 Body 末端的实体面。".into());
        }
        self.create_pocket_with_definition(sketch, 1.0, PocketExtent::UpToFace, Some(termination_face))
    }

    fn create_pocket_with_extent(
        &mut self,
        sketch: SketchDefinition,
        depth: f64,
        extent: PocketExtent,
    ) -> Result<Solid, String> {
        self.create_pocket_with_definition(sketch, depth, extent, None)
    }

    fn create_pocket_with_definition(
        &mut self, sketch: SketchDefinition, depth: f64, extent: PocketExtent,
        termination_face: Option<TopologyReference>,
    ) -> Result<Solid, String> {
        if extent != PocketExtent::UpToFace { validate_depth(depth)?; }
        let resolved_sketch = self.resolve_sketch_plane(&sketch)?;
        evaluate_profile(&resolved_sketch)?;
        self.validate_supported_document()?;
        if !self.document.bodies.contains_key(&BodyId::new(BODY_ID)) {
            return Err("Pocket 需要已有的主 Body。".into());
        }
        let body_id = BodyId::new(BODY_ID);
        let target_id = self.document.bodies.get(&body_id)
            .and_then(|body| body.tip.clone()).ok_or("原生主体没有有效末端实体特征")?;
        let target_node = self.document.features.get(&target_id).ok_or("Pocket 目标特征不存在")?;
        if !matches!(&target_node.definition,
            FeatureDefinition::Extrude { .. }
                | FeatureDefinition::Pocket { .. }
                | FeatureDefinition::Boolean { .. }
                | FeatureDefinition::Fillet { .. }
                | FeatureDefinition::Chamfer { .. }
                | FeatureDefinition::Shell { .. }) {
            return Err("Pocket 必须串联在当前主 Body 的有效实体特征之后。".into());
        }
        let before = self.document.clone();
        let result = (|| {
            let pocket_sketch_id = self.next_pocket_feature_id(POCKET_SKETCH_ID);
            let pocket_id = self.next_pocket_feature_id(POCKET_ID);
            self.document.features.insert(pocket_sketch_id.clone(), FeatureNode {
                id: pocket_sketch_id.clone(), body: body_id.clone(),
                name: format!("Pocket 草图（{} 个曲线实体）", sketch.entities.len()),
                definition: FeatureDefinition::Sketch { sketch },
                suppressed: false, state: FeatureState::UpToDate, last_error: None,
            });
            self.document.features.insert(pocket_id.clone(), FeatureNode {
                id: pocket_id.clone(), body: body_id.clone(), name: format!("Pocket（{}）", pocket_id.0),
                definition: FeatureDefinition::Pocket {
                    target: target_id, profile: pocket_sketch_id,
                    depth: ParameterValue::Scalar { value: depth, unit: ParameterUnit::Millimeter },
                    extent,
                    termination_face,
                },
                suppressed: false, state: FeatureState::UpToDate, last_error: None,
            });
            self.document.bodies.get_mut(&body_id).ok_or("原生文档缺少主体 Body")?.tip = Some(pocket_id);
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            self.validate_supported_document()?;
            self.rebuild_current_solid()
        })();
        match result {
            Ok(solid) => { self.undo.push(before); self.redo.clear(); Ok(solid) }
            Err(error) => { self.document = before; Err(error) }
        }
    }

    /// Store a linear Pocket array as one editable native feature; instances are regenerated on recompute.
    /// Create a linear Pocket pattern on an explicitly selected Body.
    /// The seed Sketch and pattern remain in that Body's native feature history.
    pub fn create_linear_pocket_pattern_on_body(
        &mut self, body_id: &BodyId, sketch: SketchDefinition, depth_mm: f64,
        count: u32, spacing_mm: f64, direction: [f64; 2],
    ) -> Result<Solid, String> {
        validate_depth(depth_mm)?;
        let resolved = self.resolve_sketch_plane(&sketch)?;
        evaluate_profile(&resolved)?;
        if !(2..=128).contains(&count) || !spacing_mm.is_finite() || spacing_mm <= 0.0 {
            return Err("线性孔阵列数量须为 2–128，间距必须为正数。".into());
        }
        let length = direction[0].hypot(direction[1]);
        if !length.is_finite() || direction.iter().any(|v| !v.is_finite()) || length <= 1.0e-12 {
            return Err("线性孔阵列方向必须是有效的 XY 非零向量。".into());
        }
        let direction = [direction[0] / length, direction[1] / length];
        let target = self.document.bodies.get(body_id).and_then(|body| body.tip.clone())
            .ok_or_else(|| format!("Body '{}' 没有可供阵列切除的实体 Tip。", body_id.0))?;
        if self.document.features.values().any(|node| node.body == *body_id
            && matches!(&node.definition, FeatureDefinition::Fillet { .. } | FeatureDefinition::Chamfer { .. } | FeatureDefinition::Shell { .. })) {
            return Err("线性孔阵列必须位于 Fillet/Chamfer/Shell 修饰链之前。".into());
        }
        let sketch_id = self.next_pocket_feature_id(&format!("{}-linear-pattern-sketch", body_id.0));
        let pattern_id = self.next_pocket_feature_id(&format!("{}-linear-pattern", body_id.0));
        let cache_before = self.output_cache.borrow().clone();
        let before = self.document.clone();
        let result = (|| {
            self.document.features.insert(sketch_id.clone(), FeatureNode {
                id: sketch_id.clone(), body: body_id.clone(), name: format!("{} 线性阵列种子草图", body_id.0),
                definition: FeatureDefinition::Sketch { sketch }, suppressed: false, state: FeatureState::Dirty, last_error: None,
            });
            self.document.features.insert(pattern_id.clone(), FeatureNode {
                id: pattern_id.clone(), body: body_id.clone(),
                name: format!("线性 Pocket 阵列（{} × {:.3} mm）", count, spacing_mm),
                definition: FeatureDefinition::LinearPocketPattern {
                    target, profile: sketch_id,
                    depth: ParameterValue::Scalar { value: depth_mm, unit: ParameterUnit::Millimeter },
                    count, spacing: ParameterValue::Scalar { value: spacing_mm, unit: ParameterUnit::Millimeter }, direction,
                },
                suppressed: false, state: FeatureState::Dirty, last_error: None,
            });
            self.document.bodies.get_mut(body_id).ok_or("目标 Body 不存在")?.tip = Some(pattern_id);
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|e| e.to_string())?;
            let solids = self.rebuild_current_body_solids()?;
            self.mark_recomputed_features()?;
            solids.get(body_id).cloned().ok_or("线性阵列没有生成目标 Body 实体")
        })();
        match result {
            Ok(solid) => { self.undo.push(before); self.redo.clear(); self.active_body_id = Some(body_id.clone()); Ok(solid) }
            Err(error) => { self.document = before; *self.output_cache.borrow_mut() = cache_before; Err(error) }
        }
    }

    /// Create a circular Pocket pattern on an explicitly selected Body.
    pub fn create_circular_pocket_pattern_on_body(
        &mut self, body_id: &BodyId, sketch: SketchDefinition, depth_mm: f64,
        count: u32, center: [f64; 2],
    ) -> Result<Solid, String> {
        validate_depth(depth_mm)?;
        let resolved = self.resolve_sketch_plane(&sketch)?;
        evaluate_profile(&resolved)?;
        if !(2..=128).contains(&count) || center.iter().any(|value| !value.is_finite()) {
            return Err("圆周孔阵列数量须为 2–128，中心坐标必须有限。".into());
        }
        let target = self.document.bodies.get(body_id).and_then(|body| body.tip.clone())
            .ok_or_else(|| format!("Body '{}' 没有可供阵列切除的实体 Tip。", body_id.0))?;
        if self.document.features.values().any(|node| node.body == *body_id
            && matches!(&node.definition, FeatureDefinition::Fillet { .. } | FeatureDefinition::Chamfer { .. } | FeatureDefinition::Shell { .. })) {
            return Err("圆周孔阵列必须位于 Fillet/Chamfer/Shell 修饰链之前。".into());
        }
        let sketch_id = self.next_pocket_feature_id(&format!("{}-circular-pattern-sketch", body_id.0));
        let pattern_id = self.next_pocket_feature_id(&format!("{}-circular-pattern", body_id.0));
        let cache_before = self.output_cache.borrow().clone();
        let before = self.document.clone();
        let result = (|| {
            self.document.features.insert(sketch_id.clone(), FeatureNode {
                id: sketch_id.clone(), body: body_id.clone(), name: format!("{} 圆周阵列种子草图", body_id.0),
                definition: FeatureDefinition::Sketch { sketch }, suppressed: false, state: FeatureState::Dirty, last_error: None,
            });
            self.document.features.insert(pattern_id.clone(), FeatureNode {
                id: pattern_id.clone(), body: body_id.clone(), name: format!("圆周 Pocket 阵列（{} 个）", count),
                definition: FeatureDefinition::CircularPocketPattern {
                    target, profile: sketch_id,
                    depth: ParameterValue::Scalar { value: depth_mm, unit: ParameterUnit::Millimeter }, count, center,
                },
                suppressed: false, state: FeatureState::Dirty, last_error: None,
            });
            self.document.bodies.get_mut(body_id).ok_or("目标 Body 不存在")?.tip = Some(pattern_id);
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|e| e.to_string())?;
            let solids = self.rebuild_current_body_solids()?;
            self.mark_recomputed_features()?;
            solids.get(body_id).cloned().ok_or("圆周阵列没有生成目标 Body 实体")
        })();
        match result {
            Ok(solid) => { self.undo.push(before); self.redo.clear(); self.active_body_id = Some(body_id.clone()); Ok(solid) }
            Err(error) => { self.document = before; *self.output_cache.borrow_mut() = cache_before; Err(error) }
        }
    }

    pub fn create_linear_pocket_pattern(&mut self, sketch: SketchDefinition, depth_mm: f64, count: u32, spacing_mm: f64, direction: [f64; 2]) -> Result<Solid, String> {
        validate_depth(depth_mm)?;
        evaluate_profile(&sketch)?;
        if !(2..=128).contains(&count) || !spacing_mm.is_finite() || spacing_mm <= 0.0 { return Err("线性孔阵列数量须为 2–128，间距必须为正数。".into()); }
        let length = direction[0].hypot(direction[1]);
        if !length.is_finite() || direction.iter().any(|v| !v.is_finite()) || length <= 1.0e-12 { return Err("线性孔阵列方向必须是有效的 XY 非零向量。".into()); }
        let direction = [direction[0] / length, direction[1] / length];
        self.validate_supported_document()?;
        let body_id = BodyId::new(BODY_ID);
        let target_id = self.document.bodies.get(&body_id).and_then(|body| body.tip.clone()).ok_or("原生主体没有有效末端实体特征")?;
        if self.document.features.values().any(|node| matches!(&node.definition, FeatureDefinition::Fillet { .. } | FeatureDefinition::Chamfer { .. } | FeatureDefinition::Shell { .. })) {
            return Err("线性孔阵列必须添加在 Fillet/Chamfer 修饰链之前。".into());
        }
        let before = self.document.clone();
        let result = (|| {
            let sketch_id = self.next_pocket_feature_id("linear-pattern-sketch");
            let pattern_id = self.next_modifier_feature_id("linear-pocket-pattern");
            self.document.features.insert(sketch_id.clone(), FeatureNode { id: sketch_id.clone(), body: body_id.clone(), name: format!("线性阵列种子草图（{} 个曲线实体）", sketch.entities.len()), definition: FeatureDefinition::Sketch { sketch }, suppressed: false, state: FeatureState::UpToDate, last_error: None });
            self.document.features.insert(pattern_id.clone(), FeatureNode {
                id: pattern_id.clone(), body: body_id.clone(), name: format!("线性 Pocket 阵列（{} × {:.3} mm）", count, spacing_mm),
                definition: FeatureDefinition::LinearPocketPattern {
                    target: target_id, profile: sketch_id,
                    depth: ParameterValue::Scalar { value: depth_mm, unit: ParameterUnit::Millimeter },
                    count, spacing: ParameterValue::Scalar { value: spacing_mm, unit: ParameterUnit::Millimeter }, direction,
                }, suppressed: false, state: FeatureState::UpToDate, last_error: None,
            });
            self.document.bodies.get_mut(&body_id).ok_or("原生文档缺少主体 Body")?.tip = Some(pattern_id);
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|e| e.to_string())?;
            self.validate_supported_document()?;
            self.rebuild_current_solid()
        })();
        match result { Ok(solid) => { self.undo.push(before); self.redo.clear(); Ok(solid) }, Err(error) => { self.document = before; Err(error) } }
    }

    pub fn linear_pocket_pattern_parameters(&self, pattern_id: &FeatureId) -> Result<(SketchDefinition, f64, u32, f64, [f64; 2]), String> {
        self.validate_supported_document()?;
        let node = self.document.features.get(pattern_id).ok_or("找不到指定线性阵列特征")?;
        let FeatureDefinition::LinearPocketPattern { profile, depth, count, spacing, direction, .. } = &node.definition else {
            return Err("指定特征不是线性 Pocket 阵列".into());
        };
        let sketch_node = self.document.features.get(profile).ok_or("线性阵列种子草图不存在")?;
        let FeatureDefinition::Sketch { sketch } = &sketch_node.definition else { return Err("线性阵列轮廓不是草图".into()); };
        let scalar_mm = |value: &ParameterValue, label: &str| match value {
            ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter } if value.is_finite() && *value > 0.0 => Ok(*value),
            _ => Err(format!("{label}必须是有效的正毫米数值")),
        };
        Ok((sketch.clone(), scalar_mm(depth, "阵列 Pocket 深度")?, *count, scalar_mm(spacing, "阵列间距")?, *direction))
    }

    /// Edit the seed profile and shared pattern parameters, then recompute all
    /// downstream features transactionally. Stale downstream topology rolls back.
    pub fn edit_linear_pocket_pattern_all_bodies(
        &mut self, pattern_id: &FeatureId, sketch: SketchDefinition, depth_mm: f64,
        count: u32, spacing_mm: f64, direction: [f64; 2],
    ) -> Result<std::collections::BTreeMap<BodyId, Solid>, String> {
        validate_depth(depth_mm)?;
        let resolved = self.resolve_sketch_plane(&sketch)?;
        evaluate_profile(&resolved)?;
        if !(2..=128).contains(&count) || !spacing_mm.is_finite() || spacing_mm <= 0.0 {
            return Err("线性孔阵列数量须为 2–128，间距必须为正数。".into());
        }
        let length = direction[0].hypot(direction[1]);
        if !length.is_finite() || direction.iter().any(|v| !v.is_finite()) || length <= 1.0e-12 {
            return Err("线性孔阵列方向必须是有效的 XY 非零向量。".into());
        }
        let direction = [direction[0] / length, direction[1] / length];
        let node = self.document.features.get(pattern_id).ok_or("找不到指定线性阵列特征")?;
        let FeatureDefinition::LinearPocketPattern { target, profile, .. } = &node.definition else {
            return Err("指定特征不是线性 Pocket 阵列".into());
        };
        let target = target.clone();
        let profile_id = profile.clone();
        self.edit_feature_definitions_all_bodies(vec![
            (profile_id.clone(), FeatureDefinition::Sketch { sketch }),
            (pattern_id.clone(), FeatureDefinition::LinearPocketPattern {
                target, profile: profile_id,
                depth: ParameterValue::Scalar { value: depth_mm, unit: ParameterUnit::Millimeter },
                count, spacing: ParameterValue::Scalar { value: spacing_mm, unit: ParameterUnit::Millimeter }, direction,
            }),
        ])
    }

    pub fn edit_circular_pocket_pattern_all_bodies(
        &mut self, pattern_id: &FeatureId, sketch: SketchDefinition, depth_mm: f64,
        count: u32, center: [f64; 2],
    ) -> Result<std::collections::BTreeMap<BodyId, Solid>, String> {
        validate_depth(depth_mm)?;
        let resolved = self.resolve_sketch_plane(&sketch)?;
        evaluate_profile(&resolved)?;
        if !(2..=128).contains(&count) || center.iter().any(|value| !value.is_finite()) {
            return Err("圆周孔阵列数量须为 2–128，中心坐标必须有限。".into());
        }
        let node = self.document.features.get(pattern_id).ok_or("找不到指定圆周阵列特征")?;
        let FeatureDefinition::CircularPocketPattern { target, profile, .. } = &node.definition else {
            return Err("指定特征不是圆周 Pocket 阵列".into());
        };
        let target = target.clone();
        let profile_id = profile.clone();
        self.edit_feature_definitions_all_bodies(vec![
            (profile_id.clone(), FeatureDefinition::Sketch { sketch }),
            (pattern_id.clone(), FeatureDefinition::CircularPocketPattern {
                target, profile: profile_id,
                depth: ParameterValue::Scalar { value: depth_mm, unit: ParameterUnit::Millimeter }, count, center,
            }),
        ])
    }

    pub fn edit_linear_pocket_pattern(
        &mut self, pattern_id: &FeatureId, sketch: SketchDefinition, depth_mm: f64,
        count: u32, spacing_mm: f64, direction: [f64; 2],
    ) -> Result<Solid, String> {
        validate_depth(depth_mm)?;
        evaluate_profile(&sketch)?;
        if !(2..=128).contains(&count) || !spacing_mm.is_finite() || spacing_mm <= 0.0 {
            return Err("线性孔阵列数量须为 2–128，间距必须为正数。".into());
        }
        let length = direction[0].hypot(direction[1]);
        if !length.is_finite() || direction.iter().any(|v| !v.is_finite()) || length <= 1.0e-12 {
            return Err("线性孔阵列方向必须是有效的 XY 非零向量。".into());
        }
        let direction = [direction[0] / length, direction[1] / length];
        self.validate_supported_document()?;
        let node = self.document.features.get(pattern_id).ok_or("找不到指定线性阵列特征")?;
        let FeatureDefinition::LinearPocketPattern { target, profile, .. } = &node.definition else {
            return Err("指定特征不是线性 Pocket 阵列".into());
        };
        let profile_id = profile.clone();
        let definition = FeatureDefinition::LinearPocketPattern {
            target: target.clone(),
            profile: profile_id.clone(),
            depth: ParameterValue::Scalar { value: depth_mm, unit: ParameterUnit::Millimeter },
            count,
            spacing: ParameterValue::Scalar { value: spacing_mm, unit: ParameterUnit::Millimeter },
            direction,
        };
        self.edit_feature_definitions(vec![
            (profile_id, FeatureDefinition::Sketch { sketch }),
            (pattern_id.clone(), definition),
        ])
    }

    pub fn create_circular_pocket_pattern(&mut self, sketch: SketchDefinition, depth_mm: f64, count: u32, center: [f64; 2]) -> Result<Solid, String> {
        validate_depth(depth_mm)?;
        evaluate_profile(&sketch)?;
        if !(2..=128).contains(&count) || center.iter().any(|value| !value.is_finite()) { return Err("圆周孔阵列数量须为 2–128，中心坐标必须有限。".into()); }
        self.validate_supported_document()?;
        let body_id = BodyId::new(BODY_ID);
        let target_id = self.document.bodies.get(&body_id).and_then(|body| body.tip.clone()).ok_or("原生主体没有有效末端实体特征")?;
        if self.document.features.values().any(|node| matches!(&node.definition, FeatureDefinition::Fillet { .. } | FeatureDefinition::Chamfer { .. })) {
            return Err("圆周孔阵列必须添加在 Fillet/Chamfer 修饰链之前。".into());
        }
        let before = self.document.clone();
        let result = (|| {
            let sketch_id = self.next_pocket_feature_id("circular-pattern-sketch");
            let pattern_id = self.next_modifier_feature_id("circular-pocket-pattern");
            self.document.features.insert(sketch_id.clone(), FeatureNode { id: sketch_id.clone(), body: body_id.clone(), name: format!("圆周阵列种子草图（{} 个曲线实体）", sketch.entities.len()), definition: FeatureDefinition::Sketch { sketch }, suppressed: false, state: FeatureState::UpToDate, last_error: None });
            self.document.features.insert(pattern_id.clone(), FeatureNode {
                id: pattern_id.clone(), body: body_id.clone(), name: format!("圆周 Pocket 阵列（{} 个）", count),
                definition: FeatureDefinition::CircularPocketPattern {
                    target: target_id, profile: sketch_id,
                    depth: ParameterValue::Scalar { value: depth_mm, unit: ParameterUnit::Millimeter }, count, center,
                }, suppressed: false, state: FeatureState::UpToDate, last_error: None,
            });
            self.document.bodies.get_mut(&body_id).ok_or("原生文档缺少主体 Body")?.tip = Some(pattern_id);
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|e| e.to_string())?;
            self.validate_supported_document()?;
            self.rebuild_current_solid()
        })();
        match result { Ok(solid) => { self.undo.push(before); self.redo.clear(); Ok(solid) }, Err(error) => { self.document = before; Err(error) } }
    }

    pub fn circular_pocket_pattern_parameters(&self, pattern_id: &FeatureId) -> Result<(SketchDefinition, f64, u32, [f64; 2]), String> {
        self.validate_supported_document()?;
        let node = self.document.features.get(pattern_id).ok_or("找不到指定圆周阵列特征")?;
        let FeatureDefinition::CircularPocketPattern { profile, depth, count, center, .. } = &node.definition else { return Err("指定特征不是圆周 Pocket 阵列".into()); };
        let sketch_node = self.document.features.get(profile).ok_or("圆周阵列种子草图不存在")?;
        let FeatureDefinition::Sketch { sketch } = &sketch_node.definition else { return Err("圆周阵列轮廓不是草图".into()); };
        let depth_mm = match depth { ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter } if value.is_finite() && *value > 0.0 => *value, _ => return Err("圆周阵列深度必须是正毫米数值".into()) };
        Ok((sketch.clone(), depth_mm, *count, *center))
    }

    pub fn edit_circular_pocket_pattern(&mut self, pattern_id: &FeatureId, sketch: SketchDefinition, depth_mm: f64, count: u32, center: [f64; 2]) -> Result<Solid, String> {
        validate_depth(depth_mm)?;
        evaluate_profile(&sketch)?;
        if !(2..=128).contains(&count) || center.iter().any(|value| !value.is_finite()) {
            return Err("圆周孔阵列数量须为 2–128，中心坐标必须有限。".into());
        }
        self.validate_supported_document()?;
        let node = self.document.features.get(pattern_id).ok_or("找不到指定圆周阵列特征")?;
        let FeatureDefinition::CircularPocketPattern { target, profile, .. } = &node.definition else {
            return Err("指定特征不是圆周 Pocket 阵列".into());
        };
        let profile_id = profile.clone();
        let definition = FeatureDefinition::CircularPocketPattern {
            target: target.clone(),
            profile: profile_id.clone(),
            depth: ParameterValue::Scalar { value: depth_mm, unit: ParameterUnit::Millimeter },
            count,
            center,
        };
        self.edit_feature_definitions(vec![
            (profile_id, FeatureDefinition::Sketch { sketch }),
            (pattern_id.clone(), definition),
        ])
    }

    /// Create several serial Pockets as one failure-atomic native transaction.
    /// Undo history still records each accepted feature, matching ordinary modeling.
    pub fn create_pockets(&mut self, pockets: Vec<(SketchDefinition, f64)>) -> Result<Solid, String> {
        if pockets.is_empty() { return Err("Pocket 批次不能为空。".into()); }
        let mut isolated = self.clone();
        let mut final_solid = None;
        for (index, (sketch, depth)) in pockets.into_iter().enumerate() {
            let solid = isolated.create_pocket(sketch, depth)
                .map_err(|error| format!("第 {} 个 Pocket 创建失败，未提交批次：{}", index + 1, error))?;
            final_solid = Some(solid);
        }
        let solid = final_solid.ok_or("Pocket 批次没有可执行特征")?;
        *self = isolated;
        Ok(solid)
    }

    /// Resolve a selected Pocket or its owned Sketch to the owning Pocket feature.
    pub fn pocket_feature_for_editor(&self, selected: &FeatureId) -> Result<Option<FeatureId>, String> {
        let Some(node) = self.document.features.get(selected) else { return Ok(None); };
        match &node.definition {
            FeatureDefinition::Pocket { .. } => Ok(Some(selected.clone())),
            FeatureDefinition::Sketch { .. } => Ok(self.document.features.values().find_map(|candidate| {
                match &candidate.definition {
                    FeatureDefinition::Pocket { profile, .. } if profile == selected => Some(candidate.id.clone()),
                    _ => None,
                }
            })),
            _ => Ok(None),
        }
    }

    /// Return a Pocket's persisted sketch and depth by stable feature ID.
    pub fn pocket_parameters(&self, pocket_id: &FeatureId) -> Result<(SketchDefinition, f64), String> {
        let node = self.document.features.get(pocket_id).ok_or("找不到指定 Pocket 特征")?;
        let FeatureDefinition::Pocket { profile, depth, .. } = &node.definition else {
            return Err("指定特征不是 Pocket".into());
        };
        let sketch_node = self.document.features.get(profile).ok_or("Pocket 输入草图不存在")?;
        let FeatureDefinition::Sketch { sketch } = &sketch_node.definition else {
            return Err("Pocket 输入特征不是草图".into());
        };
        let depth_mm = match depth {
            ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter } if value.is_finite() && *value > 0.0 => *value,
            _ => return Err("Pocket 深度不是有效的毫米数值参数".into()),
        };
        Ok((sketch.clone(), depth_mm))
    }

    /// Whether the current Body tip can accept another serial Pocket.
    pub fn can_append_pocket_on_body(&self, body_id: &BodyId) -> bool {
        self.document.validate().is_ok()
            && self.document.bodies.get(body_id).and_then(|body| body.tip.as_ref())
                .is_some_and(|tip| self.document.features.get(tip).is_some_and(|node| {
                    !node.suppressed && !matches!(&node.definition, FeatureDefinition::Sketch { .. })
                }))
    }

    pub fn can_append_pocket(&self) -> bool {
        self.can_append_pocket_on_body(&BodyId::new(BODY_ID))
    }

    /// Compatibility entry point for editing the first Pocket.
    pub fn edit_pocket(&mut self, sketch: SketchDefinition, depth: f64) -> Result<Solid, String> {
        self.edit_pocket_feature(&FeatureId::new(POCKET_ID), sketch, depth)
    }

    /// Atomically edit any Pocket by stable feature ID and recompute its entire downstream chain.
    pub fn edit_pocket_feature(
        &mut self, pocket_id: &FeatureId, sketch: SketchDefinition, depth: f64,
    ) -> Result<Solid, String> {
        let extent = self.pocket_extent(pocket_id)?;
        self.edit_pocket_feature_with_extent(pocket_id, sketch, depth, extent)
    }

    /// Atomically edit a Pocket's profile, blind depth, and extent mode.
    /// ThroughAll ignores the stored depth placeholder; switching back to Blind
    /// restores the caller-supplied positive depth in the same undoable transaction.
    pub fn edit_pocket_feature_with_extent(
        &mut self, pocket_id: &FeatureId, sketch: SketchDefinition, depth: f64, extent: PocketExtent,
    ) -> Result<Solid, String> {
        validate_depth(depth)?;
        evaluate_profile(&sketch)?;
        self.validate_supported_document()?;
        let pocket_node = self.document.features.get(pocket_id).ok_or("找不到指定 Pocket 特征")?;
        let FeatureDefinition::Pocket { target, profile, .. } = &pocket_node.definition else {
            return Err("指定特征不是 Pocket".into());
        };
        let sketch_id = profile.clone();
        let termination_face = match &pocket_node.definition {
            FeatureDefinition::Pocket { termination_face, .. } => termination_face.clone(),
            _ => None,
        };
        let definition = FeatureDefinition::Pocket {
            target: target.clone(),
            profile: sketch_id.clone(),
            depth: ParameterValue::Scalar { value: depth, unit: ParameterUnit::Millimeter },
            extent,
            termination_face: if extent == PocketExtent::UpToFace { termination_face } else { None },
        };
        self.edit_feature_definitions(vec![
            (sketch_id, FeatureDefinition::Sketch { sketch }),
            (pocket_id.clone(), definition),
        ])
    }

    /// Atomically retarget an existing Pocket to a persistent termination face.
    pub fn edit_pocket_termination_face(
        &mut self, pocket_id: &FeatureId, sketch: SketchDefinition, face: TopologyReference,
    ) -> Result<Solid, String> {
        let node = self.document.features.get(pocket_id).ok_or("找不到指定 Pocket 特征")?;
        let FeatureDefinition::Pocket { target, profile, depth, .. } = &node.definition else {
            return Err("指定特征不是 Pocket".into());
        };
        let definition = FeatureDefinition::Pocket {
            target: target.clone(), profile: profile.clone(), depth: depth.clone(),
            extent: PocketExtent::UpToFace, termination_face: Some(face),
        };
        self.edit_feature_definitions(vec![
            (profile.clone(), FeatureDefinition::Sketch { sketch }),
            (pocket_id.clone(), definition),
        ])
    }

    /// Append a native OCCT Fillet to the current Body tip using transient edge indices.
    /// The indices are immediately converted to persistent RAi geometric references.
    /// Append a native OCCT Fillet from transient explorer indices.
    /// Indices are converted immediately; feature history stores only persistent references.
    pub fn create_fillet(&mut self, edge_indices: &[usize], radius_mm: f64) -> Result<Solid, String> {
        let references = self.capture_current_edge_references(edge_indices)?;
        self.create_fillet_from_references(&references, radius_mm)
    }

    /// Append a native Fillet using references already captured by the viewport.
    pub fn create_fillet_from_references(
        &mut self,
        edges: &[TopologyReference],
        radius_mm: f64,
    ) -> Result<Solid, String> {
        validate_depth(radius_mm)?;
        self.validate_supported_document()?;
        self.validate_modifier_edge_references(edges)?;
        let before = self.document.clone();
        let result = (|| {
            let body_id = BodyId::new(BODY_ID);
            let source = self.document.bodies.get(&body_id)
                .and_then(|body| body.tip.clone()).ok_or("原生主体没有末端实体特征")?;
            let id = self.next_modifier_feature_id(FILLET_ID);
            self.document.features.insert(id.clone(), FeatureNode {
                id: id.clone(), body: body_id.clone(), name: format!("圆角（R {radius_mm:.3} mm）"),
                definition: FeatureDefinition::Fillet {
                    source, radius: ParameterValue::Scalar { value: radius_mm, unit: ParameterUnit::Millimeter }, edges: edges.to_vec(),
                },
                suppressed: false, state: FeatureState::UpToDate, last_error: None,
            });
            self.document.bodies.get_mut(&body_id).ok_or("原生文档缺少主体 Body")?.tip = Some(id);
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            self.validate_supported_document()?;
            self.rebuild_current_solid()
        })();
        match result {
            Ok(solid) => { self.undo.push(before); self.redo.clear(); Ok(solid) }
            Err(error) => { self.document = before; Err(error) }
        }
    }

    /// Append a native OCCT Chamfer from transient explorer indices.
    pub fn create_chamfer(&mut self, edge_indices: &[usize], distance_mm: f64) -> Result<Solid, String> {
        let references = self.capture_current_edge_references(edge_indices)?;
        self.create_chamfer_from_references(&references, distance_mm)
    }

    /// Append a native Chamfer using references already captured by the viewport.
    pub fn create_chamfer_from_references(
        &mut self,
        edges: &[TopologyReference],
        distance_mm: f64,
    ) -> Result<Solid, String> {
        validate_depth(distance_mm)?;
        self.validate_supported_document()?;
        self.validate_modifier_edge_references(edges)?;
        let before = self.document.clone();
        let result = (|| {
            let body_id = BodyId::new(BODY_ID);
            let source = self.document.bodies.get(&body_id)
                .and_then(|body| body.tip.clone()).ok_or("原生主体没有末端实体特征")?;
            let id = self.next_modifier_feature_id(CHAMFER_ID);
            self.document.features.insert(id.clone(), FeatureNode {
                id: id.clone(), body: body_id.clone(), name: format!("倒角（{distance_mm:.3} mm）"),
                definition: FeatureDefinition::Chamfer {
                    source, distance: ParameterValue::Scalar { value: distance_mm, unit: ParameterUnit::Millimeter }, edges: edges.to_vec(),
                },
                suppressed: false, state: FeatureState::UpToDate, last_error: None,
            });
            self.document.bodies.get_mut(&body_id).ok_or("原生文档缺少主体 Body")?.tip = Some(id);
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            self.validate_supported_document()?;
            self.rebuild_current_solid()
        })();
        match result {
            Ok(solid) => { self.undo.push(before); self.redo.clear(); Ok(solid) }
            Err(error) => { self.document = before; Err(error) }
        }
    }

    /// Convenience entry point for native OCCT face explorer indices; indices are immediately persisted as geometric references.
    pub fn create_shell(&mut self, face_indices: &[usize], thickness_mm: f64) -> Result<Solid, String> {
        let faces = self.capture_current_face_references(face_indices)?;
        self.create_shell_from_references(&faces, thickness_mm)
    }

    pub fn create_shell_from_references(&mut self, faces: &[TopologyReference], thickness_mm: f64) -> Result<Solid, String> {
        if !thickness_mm.is_finite() || thickness_mm.abs() <= 1.0e-9 || thickness_mm.abs() > 1.0e6 { return Err("Shell 壁厚必须是非零有限毫米数值。".into()); }
        self.validate_supported_document()?; self.validate_modifier_face_references(faces)?;
        let before = self.document.clone();
        let result = (|| {
            let body_id = BodyId::new(BODY_ID);
            let source = self.document.bodies.get(&body_id).and_then(|body| body.tip.clone()).ok_or("原生主体没有末端实体特征")?;
            let id = self.next_modifier_feature_id("shell-main");
            self.document.features.insert(id.clone(), FeatureNode { id: id.clone(), body: body_id.clone(), name: format!("抽壳（{thickness_mm:.3} mm）"), definition: FeatureDefinition::Shell { source, thickness: ParameterValue::Scalar { value: thickness_mm, unit: ParameterUnit::Millimeter }, faces: faces.to_vec() }, suppressed: false, state: FeatureState::Dirty, last_error: None });
            self.document.bodies.get_mut(&body_id).ok_or("原生文档缺少主体 Body")?.tip = Some(id);
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|e| e.to_string())?; self.validate_supported_document()?; self.rebuild_current_solid()
        })();
        match result { Ok(solid) => { self.undo.push(before); self.redo.clear(); Ok(solid) }, Err(error) => { self.document = before; Err(error) } }
    }

    /// Read editable Shell parameters without exposing transient OCCT face indices.
    pub fn shell_parameters(&self, feature_id: &FeatureId) -> Result<(f64, Vec<TopologyReference>), String> {
        let node = self.document.features.get(feature_id)
            .ok_or_else(|| format!("找不到抽壳特征：{}", feature_id.0))?;
        let FeatureDefinition::Shell { thickness, faces, .. } = &node.definition else {
            return Err("指定特征不是 Shell 抽壳特征。".into());
        };
        let thickness_mm = match thickness {
            ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter }
                if value.is_finite() && value.abs() > 1.0e-9 && value.abs() <= 1.0e6 => *value,
            _ => return Err("Shell 壁厚参数必须是非零、有限的毫米数值。".into()),
        };
        Ok((thickness_mm, faces.clone()))
    }

    /// Edit Shell wall thickness while retaining its source and persistent opening-face
    /// references. The shared feature transaction recomputes downstream history and
    /// rolls back the entire edit if OCCT rejects the new thickness or topology.
    pub fn edit_shell_thickness(&mut self, feature_id: &FeatureId, thickness_mm: f64) -> Result<Solid, String> {
        if !thickness_mm.is_finite() || thickness_mm.abs() <= 1.0e-9 || thickness_mm.abs() > 1.0e6 {
            return Err("Shell 壁厚必须是非零有限毫米数值，绝对值不得超过 1,000,000 mm。".into());
        }
        let node = self.document.features.get(feature_id)
            .ok_or_else(|| format!("找不到抽壳特征：{}", feature_id.0))?;
        let FeatureDefinition::Shell { source, faces, .. } = &node.definition else {
            return Err("指定特征不是 Shell 抽壳特征。".into());
        };
        self.edit_feature_definition(feature_id, FeatureDefinition::Shell {
            source: source.clone(),
            thickness: ParameterValue::Scalar { value: thickness_mm, unit: ParameterUnit::Millimeter },
            faces: faces.clone(),
        })
    }

    /// Edit one feature through the shared multi-feature transaction path.
    pub fn edit_feature_definition(
        &mut self,
        feature_id: &FeatureId,
        definition: FeatureDefinition,
    ) -> Result<Solid, String> {
        self.edit_feature_definitions(vec![(feature_id.clone(), definition)])
    }

    /// Atomically replace several native feature definitions, then recompute the
    /// affected dependency graph once. This supports compound edits such as
    /// changing a sketch and its consuming feature together, while preserving a
    /// single undo step and rolling back the whole edit on any downstream failure.
    pub fn edit_feature_definitions(
        &mut self,
        changes: Vec<(FeatureId, FeatureDefinition)>,
    ) -> Result<Solid, String> {
        if changes.is_empty() {
            return Err("至少需要一个特征定义变更。".into());
        }
        let mut unique = std::collections::HashSet::with_capacity(changes.len());
        for (feature_id, definition) in &changes {
            if !unique.insert(feature_id.clone()) {
                return Err(format!("同一事务重复修改特征：{}", feature_id.0));
            }
            let existing = self.document.features.get(feature_id)
                .ok_or_else(|| format!("找不到待编辑特征：{}", feature_id.0))?;
            if std::mem::discriminant(&existing.definition) != std::mem::discriminant(definition) {
                return Err("特征编辑不能改变节点类型；请通过新建/删除特征命令改变建模历史。".into());
            }
            definition.validate()?;
        }

        let before = self.document.clone();
        let cache_before = self.output_cache.borrow().clone();
        let result = (|| {
            for (feature_id, definition) in &changes {
                let node = self.document.features.get_mut(feature_id)
                    .ok_or_else(|| format!("找不到待编辑特征：{}", feature_id.0))?;
                node.definition = definition.clone();
            }
            for (feature_id, _) in &changes {
                self.document.mark_dirty_from(feature_id).map_err(|error| error.to_string())?;
            }
            self.document.revision = self.document.revision.checked_add(1)
                .ok_or_else(|| "文档 revision 溢出，拒绝编辑特征。".to_owned())?;

            self.validate_supported_document()?;
            let solid = self.rebuild_current_solid()?;
            let plan = self.document.recompute_plan().map_err(|error| error.to_string())?;
            for id in plan.ordered_features {
                let node = self.document.features.get_mut(&id)
                    .ok_or_else(|| format!("重算后特征节点丢失：{}", id.0))?;
                node.state = FeatureState::UpToDate;
                node.last_error = None;
            }
            for id in plan.skipped_suppressed {
                let node = self.document.features.get_mut(&id)
                    .ok_or_else(|| format!("抑制特征节点丢失：{}", id.0))?;
                node.state = FeatureState::Suppressed;
                node.last_error = None;
            }
            self.document.validate().map_err(|error| error.to_string())?;
            Ok(solid)
        })();

        match result {
            Ok(solid) => {
                self.undo.push(before);
                self.redo.clear();
                Ok(solid)
            }
            Err(error) => {
                self.document = before;
                *self.output_cache.borrow_mut() = cache_before;
                Err(error)
            }
        }
    }

    /// Suppress or restore a terminal solid modifier without deleting its history.
    /// The current implementation deliberately refuses intermediate features: downstream
    /// dependency rewrites require a true graph-bypass operation, not a boolean flag.
    /// Apply an OCCT-history-derived topology remap as a native modeling transaction.
    /// Downstream features are dirtied and recomputed before the new document/cache
    /// state is committed; any failure restores both the document and OCCT cache.
    /// Transfer every stored downstream Edge/Face selection using the actual
    /// OCCT history attached to a completed builder result, then transactionally
    /// recompute all affected features. Ambiguous or missing lineage aborts the edit.
    /// Return persistent topology selections together with the Feature Tree node
    /// that owns each selection, for impact previews and stale-reference diagnostics.
    pub fn topology_reference_bindings_for_source(
        &self,
        source_feature: &FeatureId,
    ) -> Vec<(FeatureId, TopologyReference)> {
        self.document.topology_reference_bindings_for_source(source_feature)
    }

    /// Build a deterministic, owner-aware impact report for every downstream
    /// topology binding that references a source feature. No recompute, mutation,
    /// automatic repair, or geometric-guess fallback is performed.
    pub fn topology_reference_impact_for_source(
        &self,
        source_feature: &FeatureId,
    ) -> Vec<TopologyReferenceImpactEntry> {
        let bindings = self.document.topology_reference_bindings_for_source(source_feature);
        let source_solid = self.cached_feature_solid(source_feature);
        bindings.into_iter()
            .map(|(owner_feature, reference)| {
                let (health, detail) = match reference.kind {
                    TopologyReferenceKind::Edge | TopologyReferenceKind::Face | TopologyReferenceKind::Vertex if source_solid.is_none() => (
                        TopologyReferenceHealth::MissingSourceOutput,
                        Some("Source feature has no cached OCCT solid; recompute is required before validation.".into()),
                    ),
                    TopologyReferenceKind::Edge => super::topology::resolve_edge_reference(
                        source_feature, source_solid.as_ref().expect("checked above"), &reference,
                    ).map(|_| (TopologyReferenceHealth::Valid, None))
                     .unwrap_or_else(|error| (TopologyReferenceHealth::StaleOrAmbiguous, Some(format!("Edge reference is stale or ambiguous: {error:?}")))),
                    TopologyReferenceKind::Face => super::topology::resolve_face_reference(
                        source_feature, source_solid.as_ref().expect("checked above"), &reference,
                    ).map(|_| (TopologyReferenceHealth::Valid, None))
                     .unwrap_or_else(|error| (TopologyReferenceHealth::StaleOrAmbiguous, Some(format!("Face reference is stale or ambiguous: {error:?}")))),
                    TopologyReferenceKind::Vertex => super::topology::resolve_vertex_reference(
                        source_feature, source_solid.as_ref().expect("checked above"), &reference,
                    ).map(|_| (TopologyReferenceHealth::Valid, None))
                     .unwrap_or_else(|error| (TopologyReferenceHealth::StaleOrAmbiguous, Some(format!("Vertex reference is stale or ambiguous: {error:?}")))),
                };
                TopologyReferenceImpactEntry { owner_feature, reference, health, detail }
            })
            .collect()
    }

    /// Return a cloned cached OCCT solid for inspection without triggering evaluation.
    /// None means the feature has not been evaluated or currently has no solid output.
    /// Return a retained OCCT solid without rebuilding topology, preserving exact
    /// TShape identities and Builder History for downstream selection migration.
    pub fn cached_feature_solid(&self, feature_id: &FeatureId) -> Option<Solid> {
        self.output_cache.borrow().get_solid(feature_id).map(Solid::shallow_clone)
    }

    fn cached_feature_solid_shallow(&self, feature_id: &FeatureId) -> Option<Solid> {
        self.cached_feature_solid(feature_id)
    }

    /// Diagnose a Feature Tree selection against its currently cached source solid.
    /// This is read-only: it never triggers recompute or guesses a replacement.
    pub fn validate_topology_reference_binding(
        &self,
        owner_feature: &FeatureId,
        reference: &TopologyReference,
    ) -> Result<(), String> {
        let is_bound = self.document.topology_reference_bindings_for_source(&reference.source_feature)
            .iter()
            .any(|(owner, candidate)| owner == owner_feature && candidate == reference);
        if !is_bound {
            return Err(format!(
                "Topology selection is not stored by feature '{}'.",
                owner_feature.0
            ));
        }
        let source = self.cached_feature_solid(&reference.source_feature)
            .ok_or_else(|| format!(
                "Source feature '{}' has no cached OCCT solid; recompute before inspecting this selection.",
                reference.source_feature.0
            ))?;
        match reference.kind {
            TopologyReferenceKind::Edge => super::topology::resolve_edge_reference(
                &reference.source_feature, &source, reference,
            ).map(|_| ()).map_err(|error| format!("Edge reference is stale or ambiguous: {error:?}")),
            TopologyReferenceKind::Face => super::topology::resolve_face_reference(
                &reference.source_feature, &source, reference,
            ).map(|_| ()).map_err(|error| format!("Face reference is stale or ambiguous: {error:?}")),
            TopologyReferenceKind::Vertex => super::topology::resolve_vertex_reference(
                &reference.source_feature, &source, reference,
            ).map(|_| ()).map_err(|error| format!("Vertex reference is stale or ambiguous: {error:?}")),
        }
    }

    /// Re-evaluate one edited feature in isolation, then compose its previous
    /// and current OCCT output histories to migrate downstream persistent selections.
    /// The caller owns the surrounding document/cache transaction and rollback.
    fn recompute_and_migrate_edited_feature(
        &mut self,
        feature_id: &FeatureId,
        old_solid: Option<&Solid>,
    ) -> Result<(), String> {
        let node = self.document.features.get(feature_id)
            .ok_or_else(|| format!("特征 '{}' 不存在。", feature_id.0))?;
        if node.suppressed { return Ok(()); }
        let has_downstream_bindings = self.document.topology_reference_bindings_for_source(feature_id)
            .into_iter().any(|(owner, _)| owner != *feature_id);
        if !has_downstream_bindings { return Ok(()); }
        let old_solid = old_solid.ok_or_else(|| format!(
            "无法编辑特征 '{}'：存在下游拓扑引用，但缺少修改前的 OCCT 输出缓存；拒绝猜测迁移。", feature_id.0
        ))?;
        {
            let mut cache = self.output_cache.borrow_mut();
            super::evaluator::recompute_feature_output_with_cache(&self.document, feature_id, &mut cache)?;
        }
        let new_solid = self.cached_feature_solid_shallow(feature_id).ok_or_else(||
            format!("特征 '{}' 没有产生 OCCT Solid。", feature_id.0)
        )?;
        self.apply_topology_rebuild_history_for_feature(feature_id, old_solid, &new_solid)?;
        // The target-only evaluator has already produced the current feature
        // output. Keep it out of the following dirty closure so downstream
        // consumers reuse this exact TShape/history result instead of rebuilding it.
        if let Some(node) = self.document.features.get_mut(feature_id) {
            node.state = FeatureState::UpToDate;
            node.last_error = None;
        }
        Ok(())
    }

    /// Build isolated downstream scopes for independent OCCT topology-history roots.
    /// Shared descendants are rejected because two Builder histories cannot safely own
    /// the same migration/recompute pass in one batch.
    fn independent_history_scopes<'a>(
        &self,
        roots: &[FeatureId],
        changed_features: impl Iterator<Item = &'a FeatureId>,
    ) -> Result<BTreeMap<FeatureId, BTreeSet<FeatureId>>, String> {
        let changed: BTreeSet<_> = changed_features.cloned().collect();
        let mut scopes: BTreeMap<FeatureId, BTreeSet<FeatureId>> = BTreeMap::new();
        for root in roots {
            if changed.iter().any(|feature| feature != root && self.feature_depends_on(root, feature)) {
                return Err(format!(
                    "批量事务同时修改了拓扑历史根 '{}' 的上游输入；旧/新 Builder History 不再共享同一输入 TShape，必须分开提交。",
                    root.0
                ));
            }
            let mut scope = BTreeSet::from([root.clone()]);
            loop {
                let previous = scope.len();
                for (id, node) in &self.document.features {
                    if !scope.contains(id)
                        && node.definition.dependencies().iter().any(|dependency| scope.contains(dependency)) {
                        scope.insert(id.clone());
                    }
                }
                if scope.len() == previous { break; }
            }
            for (other_root, other_scope) in &scopes {
                if let Some(shared) = scope.intersection(other_scope).next() {
                    return Err(format!(
                        "独立拓扑历史根 '{}' 与 '{}' 共享下游特征 '{}'；本批次拒绝重复消费 OCCT Builder History。",
                        root.0, other_root.0, shared.0
                    ));
                }
            }
            scopes.insert(root.clone(), scope);
        }
        Ok(scopes)
    }

    /// Return true when a feature transitively consumes a candidate dependency.
    /// Reject batches that change a history root's input TShapes while trying to
    /// compose the root's old and new OCCT Builder History.
    fn feature_depends_on(
        &self,
        feature_id: &FeatureId,
        possible_dependency: &FeatureId,
    ) -> bool {
        let mut pending = self.document.features.get(feature_id)
            .map(|node| node.definition.dependencies())
            .unwrap_or_default();
        let mut visited = BTreeSet::new();
        while let Some(dependency) = pending.pop() {
            if &dependency == possible_dependency {
                return true;
            }
            if visited.insert(dependency.clone()) {
                if let Some(node) = self.document.features.get(&dependency) {
                    pending.extend(node.definition.dependencies());
                }
            }
        }
        false
    }

    /// Recompute topology-sensitive descendants in native dependency order.
    ///
    /// The upstream feature's OCCT history is migrated first. Each downstream
    /// feature then consumes the newly rebound persistent selections, rebuilds
    /// through its existing OCCT evaluator, and publishes its own output history
    /// for the next level. No geometric matching or explorer-index fallback is
    /// introduced: any missing/ambiguous Builder History aborts the outer
    /// document/cache transaction.
    fn recompute_downstream_topology_chain(
        &mut self,
        source_feature: &FeatureId,
        affected: &BTreeSet<FeatureId>,
    ) -> Result<(), String> {
        let plan = self.document.recompute_plan().map_err(|error| error.to_string())?;
        for feature_id in plan.ordered_features {
            if feature_id == *source_feature || !affected.contains(&feature_id) {
                continue;
            }
            let has_downstream_bindings = self.document
                .topology_reference_bindings_for_source(&feature_id)
                .into_iter()
                .any(|(owner, _)| owner != feature_id);
            if !has_downstream_bindings {
                continue;
            }
            let node = self.document.features.get(&feature_id)
                .ok_or_else(|| format!("拓扑历史链特征 '{}' 不存在。", feature_id.0))?;
            if node.suppressed {
                return Err(format!(
                    "拓扑历史链经过已抑制特征 '{}'；其输出是前序实体的直通别名，当前拒绝把旧输出缓存当作新 Builder History。",
                    feature_id.0
                ));
            }
            let old_output = self.cached_feature_solid_shallow(&feature_id)
                .ok_or_else(|| format!(
                    "多级拓扑迁移缺少特征 '{}' 修改前的 OCCT Solid 缓存；拒绝猜测历史。",
                    feature_id.0
                ))?;
            {
                let mut cache = self.output_cache.borrow_mut();
                super::evaluator::recompute_feature_output_with_cache(
                    &self.document, &feature_id, &mut cache,
                )?;
            }
            let new_output = self.cached_feature_solid_shallow(&feature_id)
                .ok_or_else(|| format!(
                    "多级拓扑迁移后特征 '{}' 没有产生 OCCT Solid。",
                    feature_id.0
                ))?;
            self.apply_topology_rebuild_history_for_feature(
                &feature_id, &old_output, &new_output,
            )?;
            if let Some(node) = self.document.features.get_mut(&feature_id) {
                node.state = FeatureState::UpToDate;
                node.last_error = None;
            }
        }
        Ok(())
    }

    /// Compose the previous and current outputs' OCCT histories for an edited
    /// feature. This maps old output descendants back to their common builder
    /// input and forward into the new output; it does not confuse old output IDs
    /// with the new builder's input IDs.
    fn apply_topology_rebuild_history_for_feature(
        &mut self,
        feature_id: &FeatureId,
        old_output: &Solid,
        new_output: &Solid,
    ) -> Result<bool, String> {
        let bindings: Vec<_> = self.document.topology_reference_bindings_for_source(feature_id)
            .into_iter().filter(|(owner, _)| owner != feature_id).collect();
        if bindings.is_empty() { return Ok(false); }
        let references_by_name: std::collections::BTreeMap<_, _> = bindings.into_iter()
            .map(|(_, reference)| (reference.persistent_name.clone(), reference)).collect();
        let references: Vec<_> = references_by_name.into_values().collect();
        let replacements = super::topology::transfer_topology_references_between_outputs(
            feature_id, old_output, new_output, &references,
        ).map_err(|error| format!("OCCT output-history composition rejected: {error}"))?;
        let changed = self.document.remap_topology_references(feature_id, feature_id, &replacements)
            .map_err(|error| error.to_string())?;
        Ok(changed > 0)
    }

    /// Apply an OCCT history map inside an already-open modeling transaction.
    /// Returns whether downstream bindings changed; does not create an undo entry.
    fn apply_topology_history_for_feature(
        &mut self,
        source_feature: &FeatureId,
        result_feature: &FeatureId,
        source_solid: &Solid,
        result_solid: &Solid,
    ) -> Result<bool, String> {
        let bindings: Vec<_> = self.document.topology_reference_bindings_for_source(source_feature)
            .into_iter().filter(|(owner, _)| owner != result_feature).collect();
        if bindings.is_empty() { return Ok(false); }
        let owners: BTreeSet<_> = bindings.iter().map(|(owner, _)| owner.clone()).collect();
        let chained_owners: Vec<_> = owners.iter().filter(|owner| {
            self.document.topology_reference_bindings_for_source(owner)
                .iter().any(|(downstream, _)| downstream != *owner)
        }).map(|owner| owner.0.clone()).collect();
        if !chained_owners.is_empty() {
            return Err(format!(
                "拓扑迁移涉及多级下游链 {:?}；当前事务只接受单层、直接 OCCT 历史，拒绝猜测级联映射。",
                chained_owners
            ));
        }
        let references: std::collections::BTreeMap<_, _> = bindings.into_iter()
            .map(|(_, reference)| (reference.persistent_name.clone(), reference)).collect();
        let replacements = super::topology::transfer_topology_references_through_history(
            source_feature, result_feature.clone(), source_solid, result_solid, &references,
        ).map_err(|error| format!("OCCT topology history transfer rejected: {error}"))?;
        let changed = self.document.remap_topology_references(
            source_feature, result_feature, &replacements,
        ).map_err(|error| error.to_string())?;
        Ok(changed > 0)
    }

    pub fn remap_topology_references_through_history(
        &mut self,
        source_feature: &FeatureId,
        result_feature: &FeatureId,
        source_solid: &Solid,
        result_solid: &Solid,
    ) -> Result<std::collections::BTreeMap<BodyId, Solid>, String> {
        // The result feature owns the selections consumed by its OCCT builder.
        // Those are inputs, not downstream references: transferring them can fail
        // legitimately when the selected edge/face is consumed by the operation.
        let references_by_name: std::collections::BTreeMap<_, _> = self.document
            .topology_reference_bindings_for_source(source_feature)
            .into_iter()
            .filter(|(owner, _)| owner != result_feature)
            .map(|(_, reference)| (reference.persistent_name.clone(), reference))
            .collect();
        let references: Vec<_> = references_by_name.into_values().collect();
        if references.is_empty() {
            return Ok(self.current_body_solids()?);
        }
        let replacements = super::topology::transfer_topology_references_through_history(
            source_feature, result_feature.clone(), source_solid, result_solid, &references,
        ).map_err(|error| format!("OCCT topology history transfer rejected: {error}"))?;
        self.remap_topology_references(source_feature, result_feature, &replacements)
    }

    pub fn remap_topology_references(
        &mut self,
        source_feature: &FeatureId,
        result_feature: &FeatureId,
        replacements: &std::collections::BTreeMap<String, TopologyReference>,
    ) -> Result<std::collections::BTreeMap<BodyId, Solid>, String> {
        let before = self.document.clone();
        let cache_before = self.output_cache.borrow().clone();
        let result = (|| {
            let changed = self.document.remap_topology_references(
                source_feature, result_feature, replacements,
            ).map_err(|error| error.to_string())?;
            if changed == 0 { return self.current_body_solids(); }
            let solids = self.rebuild_current_body_solids()?;
            self.mark_recomputed_features()?;
            Ok(solids)
        })();
        match result {
            Ok(solids) => {
                if self.document != before {
                    self.undo.push(before);
                    self.redo.clear();
                }
                Ok(solids)
            }
            Err(error) => {
                self.document = before;
                *self.output_cache.borrow_mut() = cache_before;
                Err(error)
            }
        }
    }

    pub fn set_feature_suppressed(
        &mut self,
        feature_id: &FeatureId,
        suppressed: bool,
    ) -> Result<std::collections::BTreeMap<BodyId, Solid>, String> {
        let node = self.document.features.get(feature_id)
            .ok_or_else(|| format!("找不到特征：{}", feature_id.0))?;
        if node.suppressed == suppressed {
            return self.current_body_solids();
        }
        let predecessor = node.definition.suppressed_solid_predecessor()
            .cloned()
            .ok_or_else(|| "该特征没有可安全旁路的前序实体输入，暂不支持抑制。".to_owned())?;
        let predecessor_node = self.document.features.get(&predecessor)
            .ok_or_else(|| format!("找不到前序实体特征：{}", predecessor.0))?;
        if predecessor_node.suppressed
            || matches!(&predecessor_node.definition, FeatureDefinition::Sketch { .. })
        {
            return Err("前序依赖不是可用的实体特征，拒绝抑制。".into());
        }
        let mut affected = BTreeSet::from([feature_id.clone()]);
        loop {
            let previous = affected.len();
            for (id, candidate) in &self.document.features {
                if !affected.contains(id) && candidate.definition.dependencies().iter().any(|dependency| affected.contains(dependency)) {
                    affected.insert(id.clone());
                }
            }
            if previous == affected.len() { break; }
        }
        let affected_for_history = affected.clone();
        let has_downstream_bindings = self.document.topology_reference_bindings_for_source(feature_id)
            .iter().any(|(owner, _)| owner != feature_id);
        let old_output = if has_downstream_bindings {
            Some(self.cached_feature_solid_shallow(feature_id).ok_or_else(|| format!(
                "特征 '{}' 存在下游拓扑引用，但缺少修改前的 OCCT Solid 缓存；拒绝抑制/恢复。", feature_id.0
            ))?)
        } else { None };

        let before = self.document.clone();
        // Geometry and reference migration are one transaction: a failed history
        // mapping must restore both the document and the exact cached OCCT outputs.
        let cache_before = self.output_cache.borrow().clone();
        let result = (|| {
            self.document.features.get_mut(feature_id)
                .ok_or_else(|| format!("找不到特征：{}", feature_id.0))?
                .suppressed = suppressed;
            self.document.revision = self.document.revision.checked_add(1)
                .ok_or_else(|| "文档 revision 溢出，拒绝抑制/恢复。".to_owned())?;
            self.document.validate().map_err(|error| error.to_string())?;

            // Recompute the toggled node before any descendant. This is required
            // even when it has no direct persistent selections of its own.
            {
                let mut cache = self.output_cache.borrow_mut();
                super::evaluator::recompute_feature_output_with_cache(&self.document, feature_id, &mut cache)?;
            }
            if let Some(old_output) = old_output.as_ref() {
                let new_output = self.cached_feature_solid_shallow(feature_id).ok_or_else(|| format!(
                    "特征 '{}' 抑制/恢复后没有产生 OCCT Solid。", feature_id.0
                ))?;
                let references_by_name: std::collections::BTreeMap<_, _> = self.document
                    .topology_reference_bindings_for_source(feature_id)
                    .into_iter()
                    .filter(|(owner, _)| owner != feature_id)
                    .map(|(_, reference)| (reference.persistent_name.clone(), reference))
                    .collect();
                if !references_by_name.is_empty() {
                    let references: Vec<_> = references_by_name.into_values().collect();
                    let replacements = if suppressed {
                        super::topology::transfer_topology_references_to_predecessor(
                            feature_id, old_output, &new_output, &references,
                        )?
                    } else {
                        super::topology::transfer_topology_references_from_predecessor(
                            feature_id, old_output, &new_output, &references,
                        )?
                    };
                    self.document.remap_topology_references(feature_id, feature_id, &replacements)
                        .map_err(|error| error.to_string())?;
                }
            }

            self.recompute_downstream_topology_chain(feature_id, &affected_for_history)?;
            let solids = self.rebuild_current_body_solids()?;
            self.mark_recomputed_features()?;
            Ok(solids)
        })();
        match result {
            Ok(solids) => {
                self.undo.push(before);
                self.redo.clear();
                Ok(solids)
            }
            Err(error) => {
                self.document = before;
                *self.output_cache.borrow_mut() = cache_before;
                Err(error)
            }
        }
    }

    /// Rename a native history node without changing its stable identity or geometry.
    /// The operation is revisioned and undoable, and the new label is persisted in the
    /// document rather than being a UI-only alias.
    pub fn rename_feature(&mut self, feature_id: &FeatureId, name: &str) -> Result<(), String> {
        let normalized = name.trim();
        if normalized.is_empty() {
            return Err("特征名称不能为空。".into());
        }
        if normalized.chars().count() > 128 {
            return Err("特征名称不能超过 128 个字符。".into());
        }
        if normalized.chars().any(char::is_control) {
            return Err("特征名称不能包含控制字符。".into());
        }
        let node = self.document.features.get(feature_id)
            .ok_or_else(|| format!("找不到待重命名特征：{}", feature_id.0))?;
        if node.name == normalized {
            return Ok(());
        }
        let before = self.document.clone();
        self.document.features.get_mut(feature_id)
            .ok_or_else(|| format!("找不到待重命名特征：{}", feature_id.0))?
            .name = normalized.to_owned();
        self.document.revision = self.document.revision.saturating_add(1);
        if let Err(error) = self.document.validate() {
            self.document = before;
            return Err(error.to_string());
        }
        self.undo.push(before);
        self.redo.clear();
        Ok(())
    }

    /// Build a deterministic Feature Tree read model from the validated native
    /// graph. Shared sketch dependencies remain explicit edges instead of being
    /// duplicated into fake tree nodes.
    pub fn feature_tree_snapshot(&self) -> Result<FeatureTreeSnapshot, String> {
        self.validate_supported_document()?;
        let plan = self.document.recompute_plan().map_err(|error| error.to_string())?;
        let body = self.document.bodies.get(&BodyId::new(BODY_ID))
            .ok_or("原生文档缺少主体 Body")?;
        let mut ordered = plan.ordered_features;
        ordered.extend(plan.skipped_suppressed);
        let mut depths = std::collections::HashMap::<FeatureId, usize>::new();
        let mut entries = Vec::with_capacity(ordered.len());

        for (ordinal, id) in ordered.iter().enumerate() {
            let node = self.document.features.get(id)
                .ok_or_else(|| format!("Feature Tree 引用了不存在的特征：{}", id.0))?;
            let dependencies = node.definition.dependencies();
            let depth = dependencies.iter()
                .filter_map(|dependency| depths.get(dependency))
                .map(|parent_depth| parent_depth.saturating_add(1))
                .max()
                .unwrap_or(0);
            depths.insert(id.clone(), depth);
            let downstream = ordered.iter().filter(|candidate| {
                self.document.features.get(*candidate).is_some_and(|other| {
                    other.definition.dependencies().iter().any(|dependency| dependency == id)
                })
            }).cloned().collect();
            let kind = Self::feature_kind_label(&node.definition);
            entries.push(FeatureTreeEntry {
                id: id.clone(),
                name: node.name.clone(),
                kind,
                ordinal,
                depth,
                dependencies,
                downstream,
                state: node.state,
                last_error: node.last_error.clone(),
                is_body_tip: body.tip.as_ref() == Some(id),
                is_suppressed: node.suppressed,
            });
        }

        Ok(FeatureTreeSnapshot {
            document_revision: self.document.revision,
            body_id: body.id.clone(),
            body_tip: body.tip.clone(),
            recompute_cache: self.recompute_cache_stats(),
            entries,
            construction_planes: self.datum_plane_tree_entries(),
        })
    }

    /// Return document-owned construction planes as stable Feature Tree rows.
    /// These rows deliberately remain separate from solid-producing feature nodes.
    pub fn datum_plane_tree_entries(&self) -> Vec<DatumPlaneTreeEntry> {
        self.document.datum_planes.iter().enumerate().map(|(ordinal, (id, plane))| {
            let referenced_sketches = self.document.features.values().filter_map(|node| {
                matches!(&node.definition, FeatureDefinition::Sketch { sketch }
                    if matches!(&sketch.plane, SketchPlane::Datum(datum_id) if datum_id == id))
                    .then_some(node.id.clone())
            }).collect();
            DatumPlaneTreeEntry {
                id: id.clone(),
                name: plane.name.clone(),
                ordinal,
                referenced_sketches,
            }
        }).collect()
    }

    /// Backward-compatible dependency-graph view projected from the canonical
    /// revision-stamped Feature Tree snapshot.
    pub fn feature_dependency_graph(&self) -> Result<Vec<FeatureDependencyEntry>, String> {
        Ok(self.feature_tree_snapshot()?.entries.into_iter().map(|entry| {
            FeatureDependencyEntry {
                id: entry.id,
                name: entry.name,
                kind: entry.kind,
                dependencies: entry.dependencies,
                downstream: entry.downstream,
                is_body_tip: entry.is_body_tip,
                is_suppressed: entry.is_suppressed,
            }
        }).collect())
    }

    pub fn plan_feature_cascade_delete(&self, target: &FeatureId) -> Result<FeatureDeletionPlan, String> {
        self.validate_supported_document()?;
        if !self.document.features.contains_key(target) {
            return Err(format!("找不到待删除特征：{}", target.0));
        }
        let recompute = self.document.recompute_plan().map_err(|error| error.to_string())?;
        let mut impacted = std::collections::HashSet::new();
        impacted.insert(target.clone());
        loop {
            let before = impacted.len();
            for node in self.document.features.values() {
                if node.definition.dependencies().iter().any(|dependency| impacted.contains(dependency)) {
                    impacted.insert(node.id.clone());
                }
            }
            if impacted.len() == before { break; }
        }
        let pocket_profiles: Vec<_> = impacted.iter().filter_map(|id| {
            self.document.features.get(id).and_then(|node| match &node.definition {
                FeatureDefinition::Pocket { profile, .. } | FeatureDefinition::LinearPocketPattern { profile, .. } | FeatureDefinition::CircularPocketPattern { profile, .. } => Some(profile.clone()),
                _ => None,
            })
        }).collect();
        impacted.extend(pocket_profiles);
        let solid_survives = self.document.features.values().any(|node| {
            !impacted.contains(&node.id) && !matches!(&node.definition, FeatureDefinition::Sketch { .. })
        });
        if !solid_survives {
            for node in self.document.features.values() {
                if matches!(&node.definition, FeatureDefinition::Sketch { .. }) {
                    impacted.insert(node.id.clone());
                }
            }
        }
        let mut all_order = recompute.ordered_features.clone();
        all_order.extend(recompute.skipped_suppressed.iter().cloned());
        let mut removal_order: Vec<_> = all_order.iter()
            .filter(|id| impacted.contains(*id)).cloned().collect();
        removal_order.reverse();
        Ok(FeatureDeletionPlan {
            target: target.clone(), removal_order, removes_entire_body: !solid_survives,
        })
    }

    pub fn delete_feature_cascade(&mut self, target: &FeatureId) -> Result<Option<Solid>, String> {
        let plan = self.plan_feature_cascade_delete(target)?;
        let before = self.document.clone();
        let cache_before = self.output_cache.borrow().clone();
        let result = (|| {
            for id in &plan.removal_order { self.document.features.remove(id); }
            if plan.removes_entire_body {
                self.document.features.clear();
                self.document.bodies.clear();
            } else {
                let recompute = self.document.recompute_plan().map_err(|error| error.to_string())?;
                let new_tip = recompute.ordered_features.iter().rev().find(|id| {
                    self.document.features.get(*id).is_some_and(|node| {
                        !matches!(&node.definition, FeatureDefinition::Sketch { .. })
                    })
                }).cloned().ok_or("级联删除后没有可用的实体末端特征")?;
                self.document.bodies.get_mut(&BodyId::new(BODY_ID))
                    .ok_or("级联删除后原生 Body 丢失")?.tip = Some(new_tip);
            }
            self.document.revision = self.document.revision.checked_add(1)
                .ok_or_else(|| "文档 revision 溢出，拒绝删除特征。".to_owned())?;
            self.document.validate().map_err(|error| error.to_string())?;
            if self.document.features.is_empty() { Ok(None) }
            else {
                self.validate_supported_document()?;
                self.rebuild_current_solid().map(Some)
            }
        })();
        match result {
            Ok(solid) => { self.undo.push(before); self.redo.clear(); Ok(solid) }
            Err(error) => {
                self.document = before;
                *self.output_cache.borrow_mut() = cache_before;
                Err(error)
            }
        }
    }

    pub fn plan_feature_cascade_delete_all_bodies(
        &self, target: &FeatureId,
    ) -> Result<FeatureDeletionPlan, String> {
        self.document.validate().map_err(|error| error.to_string())?;
        let target_node = self.document.features.get(target)
            .ok_or_else(|| format!("找不到待删除特征：{}", target.0))?;
        let target_body = target_node.body.clone();
        let recompute = self.document.recompute_plan().map_err(|error| error.to_string())?;
        let mut impacted = std::collections::HashSet::from([target.clone()]);
        loop {
            let previous = impacted.len();
            for node in self.document.features.values() {
                if node.definition.dependencies().iter().any(|dependency| impacted.contains(dependency)) {
                    impacted.insert(node.id.clone());
                }
            }
            if previous == impacted.len() { break; }
        }
        let profiles: Vec<_> = impacted.iter().filter_map(|id| {
            self.document.features.get(id).and_then(|node| match &node.definition {
                FeatureDefinition::Pocket { profile, .. }
                | FeatureDefinition::LinearPocketPattern { profile, .. }
                | FeatureDefinition::CircularPocketPattern { profile, .. } => Some(profile.clone()),
                _ => None,
            })
        }).collect();
        impacted.extend(profiles);
        let mut order = recompute.ordered_features;
        order.extend(recompute.skipped_suppressed);
        order.retain(|id| impacted.contains(id));
        order.reverse();
        let removes_entire_body = self.document.bodies.get(&target_body)
            .and_then(|body| body.tip.as_ref())
            .is_some_and(|tip| impacted.contains(tip))
            && !self.document.features.values().any(|node| {
                node.body == target_body && !impacted.contains(&node.id)
                    && !matches!(&node.definition, FeatureDefinition::Sketch { .. })
            });
        Ok(FeatureDeletionPlan {
            target: target.clone(), removal_order: order, removes_entire_body,
        })
    }

    /// Delete a feature and every downstream dependent across the entire document.
    /// Body tips are repaired independently; only Bodies with no remaining solid
    /// history are removed. This is safe for cross-Body Boolean dependency chains.
    pub fn delete_feature_cascade_all_bodies(
        &mut self, target: &FeatureId,
    ) -> Result<std::collections::BTreeMap<BodyId, Solid>, String> {
        if !self.document.features.contains_key(target) {
            return Err(format!("找不到待删除特征：{}", target.0));
        }
        let original_plan = self.document.recompute_plan().map_err(|error| error.to_string())?;
        let mut impacted = std::collections::HashSet::from([target.clone()]);
        loop {
            let previous = impacted.len();
            for node in self.document.features.values() {
                if node.definition.dependencies().iter().any(|dependency| impacted.contains(dependency)) {
                    impacted.insert(node.id.clone());
                }
            }
            if impacted.len() == previous { break; }
        }
        let dependent_profiles: Vec<_> = impacted.iter().filter_map(|id| {
            self.document.features.get(id).and_then(|node| match &node.definition {
                FeatureDefinition::Pocket { profile, .. }
                | FeatureDefinition::LinearPocketPattern { profile, .. }
                | FeatureDefinition::CircularPocketPattern { profile, .. } => Some(profile.clone()),
                _ => None,
            })
        }).collect();
        impacted.extend(dependent_profiles);
        let mut removal_order = original_plan.ordered_features.clone();
        removal_order.extend(original_plan.skipped_suppressed.iter().cloned());
        removal_order.retain(|id| impacted.contains(id));
        removal_order.reverse();
        let cache_before = self.output_cache.borrow().clone();
        let before = self.document.clone();
        let result = (|| {
            for id in &removal_order { self.document.features.remove(id); }
            let body_ids: Vec<_> = self.document.bodies.keys().cloned().collect();
            for body_id in body_ids {
                let old_tip = self.document.bodies.get(&body_id).and_then(|body| body.tip.clone());
                if old_tip.as_ref().is_some_and(|tip| impacted.contains(tip)) {
                    let replacement_tip = original_plan.ordered_features.iter().rev().find(|id| {
                        !impacted.contains(*id) && self.document.features.get(*id).is_some_and(|node| {
                            node.body == body_id && !matches!(&node.definition, FeatureDefinition::Sketch { .. })
                        })
                    }).cloned();
                    if let Some(tip) = replacement_tip {
                        self.document.bodies.get_mut(&body_id).expect("Body exists").tip = Some(tip);
                    } else {
                        self.document.features.retain(|_, node| node.body != body_id);
                        self.document.bodies.remove(&body_id);
                    }
                }
            }
            self.document.revision = self.document.revision.checked_add(1)
                .ok_or_else(|| "文档 revision 溢出，拒绝删除特征。".to_owned())?;
            self.document.validate().map_err(|error| error.to_string())?;
            let solids = if self.document.features.is_empty() {
                std::collections::BTreeMap::new()
            } else {
                self.rebuild_current_body_solids()?
            };
            if !self.document.features.is_empty() { self.mark_recomputed_features()?; }
            Ok(solids)
        })();
        match result {
            Ok(solids) => {
                self.undo.push(before);
                self.redo.clear();
                if self.active_body_id().is_none() {
                    self.active_body_id = self.document.bodies.keys().next().cloned();
                }
                Ok(solids)
            }
            Err(error) => {
                self.document = before;
                *self.output_cache.borrow_mut() = cache_before;
                Err(error)
            }
        }
    }

    /// Return the current terminal Fillet/Chamfer feature and its editable scalar parameter.
    /// Only the Body tip is editable here: changing an earlier modifier could invalidate
    /// all downstream persistent edge references.
    /// Suppress or restore the terminal Fillet/Chamfer without deleting its history.
    /// The Body tip always points at the last active solid feature; restoration reruns
    /// the stored persistent edge references and rolls back if they no longer resolve.
    /// Suppress or restore the current terminal solid feature without deleting its
    /// definition. The Body tip moves to the feature's source while suppressed and
    /// returns to the feature on restore. Only a terminal feature can be toggled:
    /// this prevents silently invalidating downstream topology references.
    pub fn set_terminal_feature_suppressed(&mut self, suppressed: bool) -> Result<Solid, String> {
        self.validate_supported_document()?;
        let body_id = BodyId::new(BODY_ID);
        let body_tip = self.document.bodies.get(&body_id)
            .and_then(|body| body.tip.clone())
            .ok_or("原生主体没有有效末端实体特征")?;

        let source_of = |definition: &FeatureDefinition| -> Option<FeatureId> {
            match definition {
                FeatureDefinition::LinearPocketPattern { target, .. }
                | FeatureDefinition::CircularPocketPattern { target, .. } => Some(target.clone()),
                FeatureDefinition::Fillet { source, .. }
                | FeatureDefinition::Chamfer { source, .. } => Some(source.clone()),
                _ => None,
            }
        };
        let supported = |definition: &FeatureDefinition| source_of(definition).is_some();

        let target_id = if suppressed {
            let node = self.document.features.get(&body_tip).ok_or("Body 末端特征不存在")?;
            if node.suppressed || !supported(&node.definition) {
                return Err("当前 Body 末端不是可抑制的 Pocket 阵列、Fillet 或 Chamfer".into());
            }
            node.id.clone()
        } else {
            let candidates: Vec<_> = self.document.features.values()
                .filter(|node| node.suppressed && supported(&node.definition)
                    && source_of(&node.definition).as_ref() == Some(&body_tip))
                .map(|node| node.id.clone())
                .collect();
            if candidates.len() != 1 {
                return Err("找不到唯一可恢复的末端抑制特征".into());
            }
            candidates[0].clone()
        };

        let before = self.document.clone();
        let result = (|| {
            let node = self.document.features.get_mut(&target_id).ok_or("目标特征不存在")?;
            let source = source_of(&node.definition).ok_or("目标特征不是可抑制的实体特征")?;
            if node.suppressed == suppressed {
                return Err(if suppressed { "该特征已经处于抑制状态".into() } else { "该特征当前未被抑制".into() });
            }
            node.suppressed = suppressed;
            node.state = if suppressed { FeatureState::Suppressed } else { FeatureState::UpToDate };
            node.last_error = None;
            self.document.bodies.get_mut(&body_id).ok_or("原生文档缺少主体 Body")?.tip =
                Some(if suppressed { source } else { target_id.clone() });
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            self.validate_supported_document()?;
            self.rebuild_current_solid()
        })();
        match result {
            Ok(solid) => { self.undo.push(before); self.redo.clear(); Ok(solid) }
            Err(error) => { self.document = before; Err(error) }
        }
    }

    /// Backward-compatible entry point for terminal Fillet/Chamfer modifiers.
    pub fn set_terminal_modifier_suppressed(&mut self, suppressed: bool) -> Result<Solid, String> {
        self.set_terminal_feature_suppressed(suppressed)
    }

    /// Backward-compatible entry point for terminal Pocket patterns.
    pub fn set_terminal_pattern_suppressed(&mut self, suppressed: bool) -> Result<Solid, String> {
        self.set_terminal_feature_suppressed(suppressed)
    }

    pub fn current_terminal_modifier(&self) -> Result<Option<(FeatureId, bool, f64)>, String> {
        self.validate_supported_document()?;
        let body = self.document.bodies.get(&BodyId::new(BODY_ID)).ok_or("原生文档缺少主体 Body")?;
        let Some(tip) = body.tip.as_ref() else { return Ok(None); };
        let Some(node) = self.document.features.get(tip) else { return Err("主体末端特征不存在".into()); };
        let parameter = match &node.definition {
            FeatureDefinition::Fillet { radius, .. } => (true, radius),
            FeatureDefinition::Chamfer { distance, .. } => (false, distance),
            _ => return Ok(None),
        };
        let value = match parameter.1 {
            ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter } if value.is_finite() && *value > 0.0 => *value,
            _ => return Err("末端圆角/倒角参数不是有效的毫米数值".into()),
        };
        Ok(Some((node.id.clone(), parameter.0, value)))
    }

    /// Return the parameter of any active Fillet/Chamfer node.
    pub fn modifier_parameter(&self, feature_id: &FeatureId) -> Result<Option<(bool, f64)>, String> {
        let Some(node) = self.document.features.get(feature_id) else {
            return Err(format!("修饰特征 '{}' 不存在", feature_id.0));
        };
        if node.suppressed {
            return Err("被抑制的修饰特征不能直接编辑；请先恢复它".into());
        }
        let (is_fillet, parameter) = match &node.definition {
            FeatureDefinition::Fillet { radius, .. } => (true, radius),
            FeatureDefinition::Chamfer { distance, .. } => (false, distance),
            _ => return Ok(None),
        };
        let value = match parameter {
            ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter }
                if value.is_finite() && *value > 0.0 => *value,
            _ => return Err("修饰参数必须是有效的正毫米数值".into()),
        };
        Ok(Some((is_fillet, value)))
    }

    /// Edit a Fillet/Chamfer anywhere in the serial modifier chain.
    /// All downstream modifiers are invalidated and recomputed. Their persistent
    /// references must resolve uniquely against the newly evaluated upstream shape;
    /// otherwise the whole edit is rolled back without guessing a replacement edge.
    pub fn edit_modifier_parameter(
        &mut self,
        feature_id: &FeatureId,
        value_mm: f64,
    ) -> Result<Solid, String> {
        validate_depth(value_mm)?;
        self.validate_supported_document()?;
        let Some((is_fillet, _)) = self.modifier_parameter(feature_id)? else {
            return Err("指定特征不是可编辑的 Fillet/Chamfer".into());
        };
        let node = self.document.features.get(feature_id).ok_or("修饰特征不存在")?;
        let mut definition = node.definition.clone();
        match &mut definition {
            FeatureDefinition::Fillet { radius, .. } => {
                *radius = ParameterValue::Scalar { value: value_mm, unit: ParameterUnit::Millimeter };
            }
            FeatureDefinition::Chamfer { distance, .. } => {
                *distance = ParameterValue::Scalar { value: value_mm, unit: ParameterUnit::Millimeter };
            }
            _ => return Err("指定特征不是 Fillet/Chamfer".into()),
        }
        self.edit_feature_definition(feature_id, definition).map_err(|error| {
            format!("{} 修改后，下游特征重算失败；未自动替换边引用：{error}",
                if is_fillet { "Fillet" } else { "Chamfer" })
        })
    }

    /// Update the terminal modifier parameter without changing its captured edge references.
    /// The complete dependent feature chain is recomputed before the transaction is committed.
    pub fn edit_terminal_modifier_parameter(&mut self, value_mm: f64) -> Result<Solid, String> {
        let Some((feature_id, _, _)) = self.current_terminal_modifier()? else {
            return Err("当前 Body 末端没有可编辑的 Fillet/Chamfer 特征".into());
        };
        self.edit_modifier_parameter(&feature_id, value_mm)
    }

    /// Remove only the terminal modifier. This preserves the validity of all earlier
    /// feature dependencies and restores the Body tip to the removed feature's source.
    pub fn delete_terminal_modifier(&mut self) -> Result<Solid, String> {
        let Some((feature_id, _, _)) = self.current_terminal_modifier()? else {
            return Err("当前 Body 末端没有可删除的 Fillet/Chamfer 特征".into());
        };
        let before = self.document.clone();
        let result = (|| {
            let node = self.document.features.get(&feature_id).ok_or("末端修饰特征不存在")?;
            let source = match &node.definition {
                FeatureDefinition::Fillet { source, .. } | FeatureDefinition::Chamfer { source, .. } => source.clone(),
                _ => return Err("当前末端特征不是 Fillet/Chamfer".into()),
            };
            let body = self.document.bodies.get_mut(&BodyId::new(BODY_ID)).ok_or("原生文档缺少主体 Body")?;
            if body.tip.as_ref() != Some(&feature_id) {
                return Err("只能删除当前 Body 末端的圆角/倒角，不能删除中间特征".into());
            }
            body.tip = Some(source);
            self.document.features.remove(&feature_id);
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            self.validate_supported_document()?;
            self.rebuild_current_solid()
        })();
        match result {
            Ok(solid) => { self.undo.push(before); self.redo.clear(); Ok(solid) }
            Err(error) => { self.document = before; Err(error) }
        }
    }

    /// Delete the current Body tip when it is a supported terminal feature.
    /// Modifiers are removed one at a time; deleting Pocket also removes its owned
    /// profile sketch and restores the Body tip to the source Extrude.
    pub fn delete_terminal_feature(&mut self) -> Result<Solid, String> {
        self.validate_supported_document()?;
        let body_id = BodyId::new(BODY_ID);
        let tip = self.document.bodies.get(&body_id)
            .and_then(|body| body.tip.clone())
            .ok_or("当前原生 Body 没有可删除的末端特征")?;
        let definition = &self.document.features.get(&tip)
            .ok_or("Body 末端特征不存在")?.definition;
        let is_modifier = matches!(
            definition,
            FeatureDefinition::Fillet { .. } | FeatureDefinition::Chamfer { .. } | FeatureDefinition::Shell { .. }
        );
        let is_pocket = matches!(definition, FeatureDefinition::Pocket { .. });
        let is_pattern = matches!(definition, FeatureDefinition::LinearPocketPattern { .. } | FeatureDefinition::CircularPocketPattern { .. });
        let is_hole_modifier = matches!(
            definition,
            FeatureDefinition::Hole { .. }
                | FeatureDefinition::Counterbore { .. }
                | FeatureDefinition::Countersink { .. }
        );
        if is_hole_modifier {
            let source = match definition {
                FeatureDefinition::Hole { target, .. }
                | FeatureDefinition::Counterbore { target, .. }
                | FeatureDefinition::Countersink { target, .. } => target.clone(),
                _ => unreachable!(),
            };
            let before = self.document.clone();
            let result = (|| {
                if self.document.bodies.get(&body_id).and_then(|body| body.tip.as_ref()) != Some(&tip) {
                    return Err("只能删除当前 Body 末端的孔系特征。".into());
                }
                self.document.bodies.get_mut(&body_id)
                    .ok_or("原生文档缺少主体 Body")?.tip = Some(source);
                self.document.features.remove(&tip);
                self.document.revision = self.document.revision.saturating_add(1);
                self.document.validate().map_err(|error| error.to_string())?;
                self.validate_supported_document()?;
                self.rebuild_current_solid()
            })();
            return match result {
                Ok(solid) => { self.undo.push(before); self.redo.clear(); Ok(solid) }
                Err(error) => { self.document = before; Err(error) }
            };
        }
        if matches!(definition, FeatureDefinition::Shell { .. }) {
            let before = self.document.clone();
            let result = (|| {
                let node = self.document.features.get(&tip).ok_or("Shell 末端特征不存在")?;
                let FeatureDefinition::Shell { source, .. } = &node.definition else { return Err("末端特征不是 Shell".into()); };
                self.document.bodies.get_mut(&body_id).ok_or("原生文档缺少主体 Body")?.tip = Some(source.clone());
                self.document.features.remove(&tip);
                self.document.revision = self.document.revision.saturating_add(1);
                self.document.validate().map_err(|e| e.to_string())?;
                self.validate_supported_document()?;
                self.rebuild_current_solid()
            })();
            return match result { Ok(solid) => { self.undo.push(before); self.redo.clear(); Ok(solid) }, Err(error) => { self.document = before; Err(error) } };
        }
        if is_modifier {
            return self.delete_terminal_modifier();
        }
        if is_pattern {
            let (target, profile) = match definition {
                FeatureDefinition::LinearPocketPattern { target, profile, .. }
                | FeatureDefinition::CircularPocketPattern { target, profile, .. } => (target.clone(), profile.clone()),
                _ => unreachable!(),
            };
            let before = self.document.clone();
            let result = (|| {
                self.document.features.remove(&tip);
                self.document.features.remove(&profile);
                self.document.bodies.get_mut(&body_id).ok_or("原生文档缺少主体 Body")?.tip = Some(target);
                self.document.revision = self.document.revision.saturating_add(1);
                self.document.validate().map_err(|e| e.to_string())?;
                self.validate_supported_document()?;
                self.rebuild_current_solid()
            })();
            return match result { Ok(solid) => { self.undo.push(before); self.redo.clear(); Ok(solid) }, Err(error) => { self.document = before; Err(error) } };
        }
        if !is_pocket {
            return Err("为保护基础实体及其依赖，目前只允许删除末端 Pocket、线性/圆周阵列或末端 Fillet/Chamfer。".into());
        }
        if tip != FeatureId::new(POCKET_ID)
            || self.document.features.len() != 4
            || !self.document.features.contains_key(&FeatureId::new(POCKET_SKETCH_ID))
        {
            return Err("Pocket 不是当前可独立删除的末端特征，或存在尚未移除的下游依赖。".into());
        }
        let before = self.document.clone();
        let result = (|| {
            let body = self.document.bodies.get_mut(&body_id).ok_or("原生文档缺少主体 Body")?;
            body.tip = Some(FeatureId::new(EXTRUDE_ID));
            self.document.features.remove(&FeatureId::new(POCKET_ID));
            self.document.features.remove(&FeatureId::new(POCKET_SKETCH_ID));
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            self.validate_supported_document()?;
            self.rebuild_current_solid()
        })();
        match result {
            Ok(solid) => {
                self.undo.push(before);
                self.redo.clear();
                Ok(solid)
            }
            Err(error) => {
                self.document = before;
                Err(error)
            }
        }
    }

    fn feature_kind_label(definition: &FeatureDefinition) -> &'static str {
        match definition {
            FeatureDefinition::Sketch { .. } => "Sketch",
            FeatureDefinition::Extrude { .. } => "Extrude",
            FeatureDefinition::Revolve { .. } => "Revolve",
            FeatureDefinition::Pocket { .. } => "Pocket",
            FeatureDefinition::Hole { .. } => "Hole",
            FeatureDefinition::Counterbore { .. } => "Counterbore",
            FeatureDefinition::Countersink { .. } => "Countersink",
            FeatureDefinition::LinearPocketPattern { .. } => "Linear Pattern",
            FeatureDefinition::CircularPocketPattern { .. } => "Circular Pattern",
            FeatureDefinition::Fillet { .. } => "Fillet",
            FeatureDefinition::Chamfer { .. } => "Chamfer",
            FeatureDefinition::Shell { .. } => "Shell",
            FeatureDefinition::Sweep { .. } => "Sweep",
            FeatureDefinition::Loft { .. } => "Loft",
            FeatureDefinition::Boolean { .. } => "Boolean",
        }
    }

fn validate_modifier_face_references(&self, faces: &[TopologyReference]) -> Result<(), String> {
        use std::collections::HashSet;
        if faces.is_empty() { return Err("请至少选择一个原生实体面作为 Shell 开口。".into()); }
        let body = self.document.bodies.get(&BodyId::new(BODY_ID)).ok_or("原生文档缺少主体 Body")?;
        let tip = body.tip.as_ref().ok_or("原生主体没有末端实体特征")?;
        let mut unique = HashSet::with_capacity(faces.len());
        for face in faces { if face.kind != TopologyReferenceKind::Face || &face.source_feature != tip { return Err("面引用类型或来源特征与当前 Body 末端不匹配。".into()); } if !unique.insert(face.persistent_name.as_str()) { return Err("Shell 面选择包含重复引用。".into()); } }
        Ok(())
    }

fn validate_modifier_edge_references(&self, edges: &[TopologyReference]) -> Result<(), String> {
        use std::collections::HashSet;
        if edges.is_empty() {
            return Err("请至少选择一条原生实体边。".into());
        }
        let body = self.document.bodies.get(&BodyId::new(BODY_ID))
            .ok_or("原生文档缺少主体 Body")?;
        let current_tip = body.tip.as_ref().ok_or("原生主体没有末端实体特征")?;
        let mut unique = HashSet::with_capacity(edges.len());
        for edge in edges {
            if edge.kind != TopologyReferenceKind::Edge || &edge.source_feature != current_tip {
                return Err("边引用类型或来源特征与当前 Body 末端不匹配，请重新选择边。".into());
            }
            if !unique.insert(edge.persistent_name.as_str()) {
                return Err("边选择包含重复的持久拓扑引用。".into());
            }
        }
        Ok(())
    }

    fn next_pocket_feature_id(&self, base_id: &str) -> FeatureId {
        if !self.document.features.contains_key(&FeatureId::new(base_id)) {
            return FeatureId::new(base_id);
        }
        // Zero-padded suffixes keep independent Sketch nodes in numeric order in
        // the document's BTree-backed deterministic topological traversal.
        let mut suffix = 2usize;
        loop {
            let candidate = FeatureId::new(format!("{base_id}-{suffix:02}"));
            if !self.document.features.contains_key(&candidate) {
                return candidate;
            }
            suffix += 1;
        }
    }

    fn next_modifier_feature_id(&self, base_id: &str) -> FeatureId {
        if !self.document.features.contains_key(&FeatureId::new(base_id)) {
            return FeatureId::new(base_id);
        }
        let mut suffix = 2usize;
        loop {
            let candidate = FeatureId::new(format!("{base_id}-{suffix}"));
            if !self.document.features.contains_key(&candidate) {
                return candidate;
            }
            suffix += 1;
        }
    }

    pub fn solve_and_update_sketch(
        &mut self, sketch: SketchDefinition, depth: f64,
    ) -> Result<(Solid, super::solver::SketchSolveReport), String> {
        let (solved, report) = super::solver::solve_sketch(&sketch)?;
        let solid = if self.document.features.is_empty() && self.document.bodies.is_empty() {
            self.create_sketch_extrusion(solved, depth)?
        } else {
            self.edit_sketch_extrusion(solved, depth)?
        };
        Ok((solid, report))
    }

    pub fn create_sketch_extrusion(&mut self, sketch: SketchDefinition, depth: f64) -> Result<Solid, String> {
        validate_depth(depth)?;
        let resolved_sketch = self.resolve_sketch_plane(&sketch)?;
        evaluate_profile(&resolved_sketch)?;
        if !self.document.features.is_empty() || !self.document.bodies.is_empty() {
            return Err("当前原生文档已有特征；请新建文档后创建轮廓拉伸".into());
        }
        let before = self.document.clone();
        let result = (|| {
            let body_id = BodyId::new(BODY_ID);
            let sketch_id = FeatureId::new(SKETCH_ID);
            let extrude_id = FeatureId::new(EXTRUDE_ID);
            self.document.bodies.insert(body_id.clone(), Body {
                id: body_id.clone(), name: "主体".into(), tip: Some(extrude_id.clone()),
            });
            self.document.features.insert(sketch_id.clone(), FeatureNode {
                id: sketch_id.clone(), body: body_id.clone(),
                name: format!("草图（{} 个曲线实体）", sketch.entities.len()),
                definition: FeatureDefinition::Sketch { sketch: sketch.clone() },
                suppressed: false, state: FeatureState::UpToDate, last_error: None,
            });
            self.document.features.insert(extrude_id.clone(), FeatureNode {
                id: extrude_id, body: body_id,
                name: "拉伸".into(),
                definition: FeatureDefinition::Extrude {
                    profile: sketch_id,
                    distance: ParameterValue::Scalar { value: depth, unit: ParameterUnit::Millimeter },
                    symmetric: false,
                },
                suppressed: false, state: FeatureState::UpToDate, last_error: None,
            });
            self.document.revision = self.document.revision.saturating_add(1);
            self.document.validate().map_err(|error| error.to_string())?;
            self.rebuild_current_solid()
        })();
        match result {
            Ok(solid) => { self.undo.push(before); self.redo.clear(); Ok(solid) }
            Err(error) => { self.document = before; Err(error) }
        }
    }

    pub fn edit_profile_extrusion(&mut self, points: Vec<[f64; 2]>, depth: f64) -> Result<Solid, String> {
        validate_profile_extrusion(&points, depth)?;
        if self.document.features.is_empty() && self.document.bodies.is_empty() {
            return self.create_profile_extrusion(points, depth);
        }
        self.validate_supported_document()?;
        let sketch_id = FeatureId::new(SKETCH_ID);
        let extrude_id = FeatureId::new(EXTRUDE_ID);
        let extrude_node = self.document.features.get(&extrude_id).ok_or("找不到拉伸特征")?;
        let FeatureDefinition::Extrude { profile, symmetric, .. } = &extrude_node.definition else {
            return Err("拉伸特征类型不匹配".into());
        };
        let extrusion = FeatureDefinition::Extrude {
            profile: profile.clone(),
            distance: ParameterValue::Scalar { value: depth, unit: ParameterUnit::Millimeter },
            symmetric: *symmetric,
        };
        self.edit_feature_definitions(vec![
            (sketch_id, FeatureDefinition::Sketch { sketch: polygon_sketch(&points)? }),
            (extrude_id, extrusion),
        ])
    }

    pub fn edit_sketch_extrusion(&mut self, sketch: SketchDefinition, depth: f64) -> Result<Solid, String> {
        validate_depth(depth)?;
        let resolved_sketch = self.resolve_sketch_plane(&sketch)?;
        evaluate_profile(&resolved_sketch)?;
        if self.document.features.is_empty() && self.document.bodies.is_empty() {
            return self.create_sketch_extrusion(sketch, depth);
        }
        self.validate_supported_document()?;
        let sketch_id = FeatureId::new(SKETCH_ID);
        let extrude_id = FeatureId::new(EXTRUDE_ID);
        let extrude_node = self.document.features.get(&extrude_id).ok_or("找不到拉伸特征")?;
        let FeatureDefinition::Extrude { profile, symmetric, .. } = &extrude_node.definition else {
            return Err("拉伸特征类型不匹配".into());
        };
        let extrusion = FeatureDefinition::Extrude {
            profile: profile.clone(),
            distance: ParameterValue::Scalar { value: depth, unit: ParameterUnit::Millimeter },
            symmetric: *symmetric,
        };
        self.edit_feature_definitions(vec![
            (sketch_id, FeatureDefinition::Sketch { sketch }),
            (extrude_id, extrusion),
        ])
    }

    pub fn open_profile_document(path: &std::path::Path) -> Result<(Self, Solid), String> {
        let json = std::fs::read_to_string(path).map_err(|error| format!("读取 .rai 文件失败：{error}"))?;
        let document = CadDocument::from_json(&json).map_err(|error| error.to_string())?;
        let session = Self { document: document.clone(), active_body_id: document.bodies.keys().next().cloned(), undo: Vec::new(), redo: Vec::new(), output_cache: RefCell::new(super::evaluator::FeatureOutputCache::default()), };
        session.validate_supported_document()?;
        let solid = session.rebuild_current_solid()?;
        Ok((session, solid))
    }

    pub fn edit_dimensions(&mut self, parameters: RectExtrudeParameters) -> Result<Solid, String> {
        validate_parameters(parameters)?;
        if self.document.features.is_empty() && self.document.bodies.is_empty() {
            return self.create_rectangle_extrusion(parameters);
        }
        self.validate_supported_document()?;
        let sketch_id = FeatureId::new(SKETCH_ID);
        let extrude_id = FeatureId::new(EXTRUDE_ID);
        let extrude_node = self.document.features.get(&extrude_id).ok_or("找不到拉伸特征")?;
        let FeatureDefinition::Extrude { profile, symmetric, .. } = &extrude_node.definition else {
            return Err("拉伸特征类型不匹配".into());
        };
        let extrusion = FeatureDefinition::Extrude {
            profile: profile.clone(),
            distance: ParameterValue::Scalar {
                value: parameters.depth,
                unit: ParameterUnit::Millimeter,
            },
            symmetric: *symmetric,
        };
        self.edit_feature_definitions(vec![
            (sketch_id, FeatureDefinition::Sketch {
                sketch: rectangle_sketch(parameters.width, parameters.height),
            }),
            (extrude_id, extrusion),
        ])
    }

    pub fn undo_bodies(&mut self) -> Result<Option<std::collections::BTreeMap<BodyId, Solid>>, String> {
        let previous = self.undo.last().cloned().ok_or("没有可撤销的建模操作")?;
        let mut candidate = Self {
            document: previous,
            active_body_id: self.active_body_id.clone(),
            undo: Vec::new(), redo: Vec::new(),
            output_cache: RefCell::new(super::evaluator::FeatureOutputCache::default()),
        };
        let rebuilt = if candidate.document.features.is_empty() {
            None
        } else {
            Some(candidate.rebuild_current_body_solids()?)
        };
        // Keep the cache produced by the successful rebuild. Discarding this
        // temporary session's cache leaves the live session with stale entries
        // and forces avoidable recomputation after undo.
        let rebuilt_cache = candidate.output_cache.into_inner();
        let current = std::mem::replace(&mut self.document, candidate.document);
        *self.output_cache.borrow_mut() = rebuilt_cache;
        let _ = self.undo.pop();
        self.redo.push(current);
        if self.active_body_id().is_none() {
            self.active_body_id = self.document.bodies.keys().next().cloned();
        }
        Ok(rebuilt)
    }

    pub fn redo_bodies(&mut self) -> Result<Option<std::collections::BTreeMap<BodyId, Solid>>, String> {
        let next = self.redo.last().cloned().ok_or("没有可重做的建模操作")?;
        let mut candidate = Self {
            document: next,
            active_body_id: self.active_body_id.clone(),
            undo: Vec::new(), redo: Vec::new(),
            output_cache: RefCell::new(super::evaluator::FeatureOutputCache::default()),
        };
        let rebuilt = if candidate.document.features.is_empty() {
            None
        } else {
            Some(candidate.rebuild_current_body_solids()?)
        };
        // Redo follows the same cache handoff as undo so only outputs belonging
        // to the restored document remain retained by the live session.
        let rebuilt_cache = candidate.output_cache.into_inner();
        let current = std::mem::replace(&mut self.document, candidate.document);
        *self.output_cache.borrow_mut() = rebuilt_cache;
        let _ = self.redo.pop();
        self.undo.push(current);
        if self.active_body_id().is_none() {
            self.active_body_id = self.document.bodies.keys().next().cloned();
        }
        Ok(rebuilt)
    }

    pub fn undo(&mut self) -> Result<Option<Solid>, String> {
        let previous = self.undo.last().cloned().ok_or("没有可撤销的建模操作")?;
        let mut candidate = Self { document: previous, active_body_id: self.active_body_id.clone(), undo: Vec::new(), redo: Vec::new(), output_cache: RefCell::new(super::evaluator::FeatureOutputCache::default()), };
        let rebuilt = if candidate.document.features.is_empty() { None } else { Some(candidate.rebuild_current_solid()?) };
        let rebuilt_cache = candidate.output_cache.into_inner();
        let current = std::mem::replace(&mut self.document, candidate.document);
        *self.output_cache.borrow_mut() = rebuilt_cache;
        let _ = self.undo.pop();
        self.redo.push(current);
        Ok(rebuilt)
    }

    pub fn redo(&mut self) -> Result<Option<Solid>, String> {
        let next = self.redo.last().cloned().ok_or("没有可重做的建模操作")?;
        let mut candidate = Self { document: next, active_body_id: self.active_body_id.clone(), undo: Vec::new(), redo: Vec::new(), output_cache: RefCell::new(super::evaluator::FeatureOutputCache::default()), };
        let rebuilt = if candidate.document.features.is_empty() { None } else { Some(candidate.rebuild_current_solid()?) };
        let rebuilt_cache = candidate.output_cache.into_inner();
        let current = std::mem::replace(&mut self.document, candidate.document);
        *self.output_cache.borrow_mut() = rebuilt_cache;
        let _ = self.redo.pop();
        self.undo.push(current);
        Ok(rebuilt)
    }

    /// Save a native document without imposing the legacy single-Body UI workflow.
    pub fn save_document(&self, path: &std::path::Path) -> Result<(), String> {
        self.document.validate().map_err(|error| error.to_string())?;
        if self.document.features.is_empty() { return Err("空文档没有可保存的参数化实体".into()); }
        self.current_body_solids()?;
        let json = self.document.to_json().map_err(|error| error.to_string())?;
        std::fs::write(path, json).map_err(|error| format!("保存 .rai 文件失败：{error}"))
    }

    /// Open and recompute all Body outputs. Multi-Body counterpart to the
    /// compatibility open method that returns one legacy solid.
    pub fn open_document(path: &std::path::Path) -> Result<(Self, std::collections::BTreeMap<BodyId, Solid>), String> {
        let json = std::fs::read_to_string(path).map_err(|error| format!("读取 .rai 文件失败：{error}"))?;
        let document = CadDocument::from_json(&json).map_err(|error| error.to_string())?;
        let active_body_id = document.bodies.keys().next().cloned();
        let session = Self {
            document, active_body_id, undo: Vec::new(), redo: Vec::new(),
            output_cache: RefCell::new(super::evaluator::FeatureOutputCache::default()),
        };
        let solids = session.current_body_solids()?;
        Ok((session, solids))
    }

    pub fn save(&self, path: &std::path::Path) -> Result<(), String> {
        self.validate_supported_document()?;
        if self.document.features.is_empty() { return Err("空文档没有可保存的参数化实体".into()); }
        let json = self.document.to_json().map_err(|error| error.to_string())?;
        std::fs::write(path, json).map_err(|error| format!("保存 .rai 文件失败：{error}"))
    }

    pub fn open(path: &std::path::Path) -> Result<(Self, Solid, RectExtrudeParameters), String> {
        let json = std::fs::read_to_string(path).map_err(|error| format!("读取 .rai 文件失败：{error}"))?;
        let document = CadDocument::from_json(&json).map_err(|error| error.to_string())?;
        let session = Self { document: document.clone(), active_body_id: document.bodies.keys().next().cloned(), undo: Vec::new(), redo: Vec::new(), output_cache: RefCell::new(super::evaluator::FeatureOutputCache::default()), };
        session.validate_supported_document()?;
        let parameters = session.current_parameters()?;
        let solid = session.rebuild_current_solid()?;
        Ok((session, solid, parameters))
    }

    pub fn export_step_all_bodies(&self, path: &std::path::Path) -> Result<(), String> {
        self.document.validate().map_err(|error| error.to_string())?;
        if self.document.features.is_empty() { return Err("空文档没有可导出的实体".into()); }
        let solids: Vec<_> = self.rebuild_current_body_solids()?.into_values().collect();
        if solids.is_empty() { return Err("文档没有可导出的 Body 实体".into()); }
        let mut file = std::fs::File::create(path).map_err(|error| format!("创建 STEP 文件失败：{error}"))?;
        Solid::write_step(&solids, &mut file, Default::default())
            .map_err(|error| format!("导出多 Body STEP 失败：{error:?}"))
    }

    pub fn export_step(&self, path: &std::path::Path) -> Result<(), String> {
        self.validate_supported_document()?;
        if self.document.features.is_empty() { return Err("空文档没有可导出的实体".into()); }
        let solid = self.rebuild_current_solid()?;
        let mut file = std::fs::File::create(path).map_err(|error| format!("创建 STEP 文件失败：{error}"))?;
        Solid::write_step(&[solid], &mut file, Default::default())
            .map_err(|error| format!("导出 OCCT STEP 失败：{error:?}"))
    }

    /// Return the number of selectable edges on the currently evaluated native solid.
    ///
    /// The indices are transient UI selection coordinates only. Persisted feature
    /// references must be created with `capture_current_edge_references`.
    pub fn current_edge_count(&self) -> Result<usize, String> {
        self.validate_supported_document()?;
        let solid = self.rebuild_current_solid()?;
        Ok(solid.iter_edge().count())
    }

    /// Convert transient native-solid edge indices into RAi persistent references.
    ///
    /// The current OCCT explorer order is used only at this boundary to identify
    /// what the user selected. The returned references store geometric
    /// fingerprints and can be resolved after shape cloning/recomputation.
    /// Duplicate, missing, or out-of-range selections are rejected atomically.
    pub fn capture_current_edge_references(
        &self,
        edge_indices: &[usize],
    ) -> Result<Vec<TopologyReference>, String> {
        use std::collections::HashSet;

        self.validate_supported_document()?;
        if edge_indices.is_empty() {
            return Err("请至少选择一条原生实体边。".into());
        }
        let mut unique = HashSet::with_capacity(edge_indices.len());
        if edge_indices.iter().any(|index| !unique.insert(*index)) {
            return Err("原生边选择包含重复索引。".into());
        }

        let body = self.document.bodies.get(&BodyId::new(BODY_ID))
            .ok_or("原生文档缺少主体 Body")?;
        let source_feature = body.tip.clone()
            .ok_or("原生主体没有末端实体特征")?;
        let solid = self.rebuild_current_solid()?;
        let mut references = Vec::with_capacity(edge_indices.len());
        let mut found = HashSet::with_capacity(edge_indices.len());
        for (index, edge) in solid.iter_edge().enumerate() {
            if unique.contains(&index) {
                references.push((
                    index,
                    capture_edge_reference(source_feature.clone(), edge)
                        .map_err(|error| error.to_string())?,
                ));
                found.insert(index);
            }
        }
        if found.len() != unique.len() {
            return Err("原生边选择索引已失效，请重新选择实体边。".into());
        }
        let mut persistent_names = HashSet::with_capacity(references.len());
        if references.iter().any(|(_, reference)| {
            !persistent_names.insert(reference.persistent_name.as_str())
        }) {
            return Err("所选边存在几何重合，无法生成唯一持久拓扑引用；请减少选择范围。".into());
        }
        references.sort_by_key(|(index, _)| *index);
        Ok(references.into_iter().map(|(_, reference)| reference).collect())
    }

    /// Return the number of selectable faces on the currently evaluated native solid.
    pub fn current_face_count(&self) -> Result<usize, String> {
        self.validate_supported_document()?;
        let solid = self.rebuild_current_solid()?;
        Ok(solid.iter_face().count())
    }

    /// Convert transient viewport face indices into versioned geometric references.
    /// These references reject ambiguous matches and can be transferred through
    /// direct OCCT builder operations when Solid::iter_history supplies lineage.
    pub fn capture_current_face_references(
        &self,
        face_indices: &[usize],
    ) -> Result<Vec<TopologyReference>, String> {
        use std::collections::HashSet;
        self.validate_supported_document()?;
        if face_indices.is_empty() {
            return Err("请至少选择一个原生实体面。".into());
        }
        let mut unique = HashSet::with_capacity(face_indices.len());
        if face_indices.iter().any(|index| !unique.insert(*index)) {
            return Err("原生面选择包含重复索引。".into());
        }
        let body = self.document.bodies.get(&BodyId::new(BODY_ID))
            .ok_or("原生文档缺少主体 Body")?;
        let source_feature = body.tip.clone()
            .ok_or("原生主体没有末端实体特征")?;
        let solid = self.rebuild_current_solid()?;
        let mut references = Vec::with_capacity(face_indices.len());
        let mut found = HashSet::with_capacity(face_indices.len());
        for (index, face) in solid.iter_face().enumerate() {
            if unique.contains(&index) {
                references.push((
                    index,
                    capture_face_reference(source_feature.clone(), face)
                        .map_err(|error| error.to_string())?,
                ));
                found.insert(index);
            }
        }
        if found.len() != unique.len() {
            return Err("原生面选择索引已失效，请重新选择实体面。".into());
        }
        let mut names = HashSet::with_capacity(references.len());
        if references.iter().any(|(_, reference)| !names.insert(reference.persistent_name.as_str())) {
            return Err("所选面存在几何重合，无法生成唯一引用；请缩小选择范围。".into());
        }
        references.sort_by_key(|(index, _)| *index);
        Ok(references.into_iter().map(|(_, reference)| reference).collect())
    }

    pub fn capture_body_edge_references(
        &self, body_id: &BodyId, edge_indices: &[usize],
    ) -> Result<Vec<TopologyReference>, String> {
        use std::collections::HashSet;
        self.document.validate().map_err(|error| error.to_string())?;
        if edge_indices.is_empty() { return Err("请至少选择一条原生实体边。".into()); }
        let mut unique = HashSet::with_capacity(edge_indices.len());
        if edge_indices.iter().any(|index| !unique.insert(*index)) {
            return Err("原生边选择包含重复索引。".into());
        }
        let source_feature = self.document.bodies.get(body_id)
            .and_then(|body| body.tip.clone())
            .ok_or_else(|| format!("Body '{}' 没有实体 Tip。", body_id.0))?;
        let solid = self.current_body_solid(body_id)?;
        let mut references = Vec::with_capacity(edge_indices.len());
        let mut found = HashSet::with_capacity(edge_indices.len());
        for (index, edge) in solid.iter_edge().enumerate() {
            if unique.contains(&index) {
                references.push((index, capture_edge_reference(source_feature.clone(), edge)
                    .map_err(|error| error.to_string())?));
                found.insert(index);
            }
        }
        if found.len() != unique.len() { return Err("Body 边选择索引已失效，请重新选择。".into()); }
        let mut names = HashSet::with_capacity(references.len());
        if references.iter().any(|(_, reference)| !names.insert(reference.persistent_name.as_str())) {
            return Err("所选边存在几何重合，无法生成唯一持久拓扑引用。".into());
        }
        references.sort_by_key(|(index, _)| *index);
        Ok(references.into_iter().map(|(_, reference)| reference).collect())
    }

    pub fn capture_body_face_references(
        &self, body_id: &BodyId, face_indices: &[usize],
    ) -> Result<Vec<TopologyReference>, String> {
        use std::collections::HashSet;
        self.document.validate().map_err(|error| error.to_string())?;
        if face_indices.is_empty() { return Err("请至少选择一个原生实体面。".into()); }
        let mut unique = HashSet::with_capacity(face_indices.len());
        if face_indices.iter().any(|index| !unique.insert(*index)) {
            return Err("原生面选择包含重复索引。".into());
        }
        let source_feature = self.document.bodies.get(body_id)
            .and_then(|body| body.tip.clone())
            .ok_or_else(|| format!("Body '{}' 没有实体 Tip。", body_id.0))?;
        let solid = self.current_body_solid(body_id)?;
        let mut references = Vec::with_capacity(face_indices.len());
        let mut found = HashSet::with_capacity(face_indices.len());
        for (index, face) in solid.iter_face().enumerate() {
            if unique.contains(&index) {
                references.push((index, capture_face_reference(source_feature.clone(), face)
                    .map_err(|error| error.to_string())?));
                found.insert(index);
            }
        }
        if found.len() != unique.len() { return Err("Body 面选择索引已失效，请重新选择。".into()); }
        let mut names = HashSet::with_capacity(references.len());
        if references.iter().any(|(_, reference)| !names.insert(reference.persistent_name.as_str())) {
            return Err("所选面存在几何重合，无法生成唯一持久拓扑引用。".into());
        }
        references.sort_by_key(|(index, _)| *index);
        Ok(references.into_iter().map(|(_, reference)| reference).collect())
    }

    pub fn current_parameters(&self) -> Result<RectExtrudeParameters, String> {
        self.validate_supported_document()?;
        let sketch_node = self.document.features.get(&FeatureId::new(SKETCH_ID)).ok_or("文档中没有矩形草图")?;
        let FeatureDefinition::Sketch { sketch } = &sketch_node.definition else { return Err("草图特征类型不匹配".into()); };
        let (width, height) = rectangle_dimensions(sketch)?;
        let extrude = self.document.features.get(&FeatureId::new(EXTRUDE_ID)).ok_or("文档中没有拉伸特征")?;
        let FeatureDefinition::Extrude { profile, distance, symmetric } = &extrude.definition else { return Err("拉伸特征类型不匹配".into()); };
        if profile.0 != SKETCH_ID || *symmetric { return Err("当前拉伸必须引用唯一矩形草图，并使用单向拉伸".into()); }
        let depth = match distance {
            ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter } => *value,
            _ => return Err("当前拉伸深度不是毫米数值参数".into()),
        };
        let parameters = RectExtrudeParameters { width, height, depth };
        validate_parameters(parameters)?;
        Ok(parameters)
    }

    pub fn current_profile_points(&self) -> Result<Vec<[f64; 2]>, String> {
        self.validate_supported_document()?;
        let sketch_node = self.document.features.get(&FeatureId::new(SKETCH_ID)).ok_or("文档中没有草图轮廓")?;
        let FeatureDefinition::Sketch { sketch } = &sketch_node.definition else { return Err("草图特征类型不匹配".into()); };
        polygon_points(sketch)
    }

    fn validate_boolean_document(&self) -> Result<(), String> {
        self.document.validate().map_err(|error| error.to_string())?;
        let primary_body = self.document.bodies.get(&BodyId::new(BODY_ID))
            .ok_or("加工历史主 Body 不存在")?;
        let boolean_nodes: Vec<_> = self.document.features.values().filter(|node| {
            matches!(&node.definition, FeatureDefinition::Boolean { .. })
        }).collect();
        if self.document.bodies.len() != boolean_nodes.len() + 1 {
            return Err("每个 Boolean 操作必须对应一个独立工具 Body，且只能有一个主 Body。".into());
        }

        // Every material-changing feature advances one and only one primary
        // Body history. Fillet/Chamfer are first-class OCCT operations here,
        // not detached post-processing applied outside the feature graph.
        let operation_nodes: Vec<_> = self.document.features.values().filter(|node| {
            matches!(&node.definition,
                FeatureDefinition::Boolean { .. }
                | FeatureDefinition::Pocket { .. }
                | FeatureDefinition::Hole { .. }
                | FeatureDefinition::Counterbore { .. }
                | FeatureDefinition::Countersink { .. }
                | FeatureDefinition::Fillet { .. }
                | FeatureDefinition::Chamfer { .. }
                | FeatureDefinition::Shell { .. })
        }).collect();
        let operation_ids: std::collections::HashSet<_> =
            operation_nodes.iter().map(|node| node.id.clone()).collect();
        let source_of = |definition: &FeatureDefinition| -> Option<FeatureId> {
            match definition {
                FeatureDefinition::Boolean { target, .. }
                | FeatureDefinition::Pocket { target, .. }
                | FeatureDefinition::Hole { target, .. }
                | FeatureDefinition::Counterbore { target, .. }
                | FeatureDefinition::Countersink { target, .. } => Some(target.clone()),
                FeatureDefinition::Fillet { source, .. }
                | FeatureDefinition::Chamfer { source, .. }
                | FeatureDefinition::Shell { source, .. } => Some(source.clone()),
                _ => None,
            }
        };
        let mut roots = operation_nodes.iter().filter_map(|node| {
            source_of(&node.definition)
                .filter(|source| !operation_ids.contains(source))
        });
        let mut chain_tip = roots.next().ok_or("加工历史缺少主实体起点。")?;
        if roots.next().is_some() {
            return Err("加工历史存在多个起点，不能形成单一特征链。".into());
        }
        let mut visited = std::collections::HashSet::new();
        let mut used_tools = std::collections::HashSet::new();
        let validate_edges = |edges: &[TopologyReference], source: &FeatureId| -> Result<(), String> {
            if edges.is_empty() {
                return Err("Fillet/Chamfer 至少需要一条边引用。".into());
            }
            let mut unique = std::collections::HashSet::new();
            for edge in edges {
                if edge.kind != TopologyReferenceKind::Edge || &edge.source_feature != source {
                    return Err("Fillet/Chamfer 边引用必须来自其直接上游实体特征。".into());
                }
                if !unique.insert(edge.persistent_name.as_str()) {
                    return Err("Fillet/Chamfer 边引用不能重复。".into());
                }
            }
            Ok(())
        };
        loop {
            let next: Vec<_> = operation_nodes.iter().copied().filter(|node| {
                source_of(&node.definition).as_ref() == Some(&chain_tip)
            }).collect();
            if next.len() > 1 {
                return Err("Pocket/Boolean/Fillet/Chamfer 历史不能分叉，必须按 Body 末端顺序串联。".into());
            }
            let Some(operation) = next.first().copied() else { break; };
            if !visited.insert(operation.id.clone()) {
                return Err("加工历史存在循环依赖。".into());
            }
            if operation.body != primary_body.id || operation.suppressed {
                return Err("加工特征必须属于主 Body 且不能被抑制。".into());
            }
            match &operation.definition {
                FeatureDefinition::Pocket { target, profile, depth, .. } => {
                    let target_node = self.document.features.get(target).ok_or("Pocket 目标不存在")?;
                    let profile_node = self.document.features.get(profile).ok_or("Pocket 草图不存在")?;
                    if target_node.body != primary_body.id || profile_node.body != primary_body.id
                        || !matches!(&profile_node.definition, FeatureDefinition::Sketch { .. })
                        || profile_node.suppressed {
                        return Err("Pocket 必须引用主 Body 中前一步实体和独立草图。".into());
                    }
                    let FeatureDefinition::Sketch { sketch } = &profile_node.definition else { unreachable!() };
                    let resolved_sketch = self.resolve_sketch_plane(sketch)?;
                    evaluate_profile(&resolved_sketch)?;
                    match depth {
                        ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter } if value.is_finite() && *value > 0.0 => {}
                        _ => return Err("Pocket 深度必须是有效的正毫米数值。".into()),
                    }
                }
                FeatureDefinition::Hole { target, plane, center, diameter, depth, .. } => {
                    let target_node = self.document.features.get(target).ok_or("Hole 目标特征不存在")?;
                    if target_node.body != primary_body.id {
                        return Err("Hole 必须引用同一主 Body 的前一步实体。".into());
                    }
                    match plane {
                        SketchPlane::Datum(id) => { self.document.resolved_datum_plane(id)?; }
                        _ => plane.validate()?,
                    }
                    if center.iter().any(|value| !value.is_finite()) {
                        return Err("Hole 中心坐标无效。".into());
                    }
                    let valid_dimension = |value: &ParameterValue| match value {
                        ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter } =>
                            value.is_finite() && *value > 0.0,
                        ParameterValue::Expression(source) => !source.trim().is_empty(),
                        _ => false,
                    };
                    if !valid_dimension(diameter) || !valid_dimension(depth) {
                        return Err("Hole 孔径和深度必须是正毫米数值或有效参数表达式。".into());
                    }
                }
                FeatureDefinition::Counterbore { target, plane, center, diameter, depth } => {
                    let target_node = self.document.features.get(target).ok_or("Counterbore 目标特征不存在")?;
                    if target_node.body != primary_body.id || center.iter().any(|value| !value.is_finite()) {
                        return Err("Counterbore 必须引用同一主 Body 的前一步实体，且中心坐标有效。".into());
                    }
                    match plane {
                        SketchPlane::Datum(id) => { self.document.resolved_datum_plane(id)?; }
                        _ => plane.validate()?,
                    }
                    let valid_dimension = |value: &ParameterValue| match value {
                        ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter } =>
                            value.is_finite() && *value > 0.0,
                        ParameterValue::Expression(source) => !source.trim().is_empty(),
                        _ => false,
                    };
                    if !valid_dimension(diameter) || !valid_dimension(depth) {
                        return Err("Counterbore 直径和深度必须是正毫米数值或有效参数表达式。".into());
                    }
                }
                FeatureDefinition::Countersink {
                    target, plane, center, hole_diameter, hole_depth, outer_diameter, included_angle,
                } => {
                    let target_node = self.document.features.get(target).ok_or("Countersink 目标 Hole 不存在")?;
                    if target_node.body != primary_body.id {
                        return Err("Countersink 必须引用同一主 Body 的前一步 Hole。".into());
                    }
                    let FeatureDefinition::Hole {
                        plane: hole_plane, center: hole_center,
                        diameter: source_diameter, depth: source_depth, ..
                    } = &target_node.definition else {
                        return Err("Countersink 的直接上游必须是原生 Hole 特征。".into());
                    };
                    if plane != hole_plane || center != hole_center
                        || source_diameter != hole_diameter || source_depth != hole_depth {
                        return Err("Countersink 的底孔参数、中心和平面必须与上游 Hole 保持一致；请删除并重新创建失配的沉头特征。".into());
                    }
                    let pilot_diameter = match hole_diameter {
                        ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter }
                            if value.is_finite() && *value > 0.0 => Some(*value),
                        ParameterValue::Expression(source) if !source.trim().is_empty() => None,
                        _ => return Err("Countersink 来源孔径必须是正毫米数值或有效表达式。".into()),
                    };
                    let pilot_depth = match hole_depth {
                        ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter }
                            if value.is_finite() && *value > 0.0 => Some(*value),
                        ParameterValue::Expression(source) if !source.trim().is_empty() => None,
                        _ => return Err("Countersink 来源孔深必须是正毫米数值或有效表达式。".into()),
                    };
                    let pilot = pilot_diameter.zip(pilot_depth);
                    match (outer_diameter, included_angle) {
                        (
                            ParameterValue::Scalar { value: outer, unit: ParameterUnit::Millimeter },
                            ParameterValue::Scalar { value: angle, unit: ParameterUnit::Degree },
                        ) if outer.is_finite() && angle.is_finite() && (60.0..=120.0).contains(angle)
                            && pilot.is_none_or(|(pilot, depth)| *outer > pilot
                                && ((*outer - pilot) * 0.5 / (angle.to_radians() * 0.5).tan()) < depth) => {}
                        (ParameterValue::Scalar { value: outer, unit: ParameterUnit::Millimeter }, ParameterValue::Expression(_))
                            if outer.is_finite() && pilot.is_none_or(|(pilot, _)| *outer > pilot) => {}
                        (ParameterValue::Expression(_), ParameterValue::Scalar { value: angle, unit: ParameterUnit::Degree })
                            if angle.is_finite() && (60.0..=120.0).contains(angle) => {}
                        (ParameterValue::Expression(_), ParameterValue::Expression(_)) => {}
                        _ => return Err("Countersink 大端直径或全角参数无效。".into()),
                    }
                }
                FeatureDefinition::Boolean { target, tool, .. } => {
                    let target_node = self.document.features.get(target).ok_or("Boolean 目标特征不存在")?;
                    let tool_node = self.document.features.get(tool).ok_or("Boolean 工具体征不存在")?;
                    if target_node.body != primary_body.id || tool_node.body == primary_body.id
                        || !used_tools.insert(tool_node.body.clone()) {
                        return Err("Boolean 目标必须属于主 Body；每个工具必须属于独立且唯一的工具 Body。".into());
                    }
                    let tool_body = self.document.bodies.get(&tool_node.body).ok_or("Boolean 工具 Body 不存在")?;
                    if tool_body.tip.is_some() || tool_node.suppressed {
                        return Err("Boolean 工具 Body 必须是未抑制的临时工具 Body。".into());
                    }
                    let FeatureDefinition::Extrude { profile, .. } = &tool_node.definition else {
                        return Err("Boolean 工具体必须由原生 Extrude 特征生成。".into());
                    };
                    let profile_node = self.document.features.get(profile).ok_or("Boolean 工具草图不存在")?;
                    if profile_node.body != tool_body.id || profile_node.suppressed
                        || !matches!(&profile_node.definition, FeatureDefinition::Sketch { .. }) {
                        return Err("Boolean 工具体必须引用同一工具 Body 内未抑制的 Sketch。".into());
                    }
                }
                FeatureDefinition::Fillet { source, radius, edges } => {
                    if self.document.features.get(source).map_or(true, |node| node.body != primary_body.id) {
                        return Err("Fillet 必须引用主 Body 的前一步实体。".into());
                    }
                    validate_edges(edges, source)?;
                    match radius {
                        ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter }
                            if value.is_finite() && *value > 0.0 => {}
                        _ => return Err("Fillet 半径必须是有效的正毫米数值。".into()),
                    }
                }
                FeatureDefinition::Shell { source, thickness, faces } => {
                    if self.document.features.get(source).is_none_or(|node| node.body != primary_body.id) { return Err("Shell 必须引用主 Body 的前一步实体。".into()); }
                    if faces.is_empty() { return Err("Shell 至少需要一个开口面。".into()); }
                    let mut unique = std::collections::HashSet::new();
                    if faces.iter().any(|face| face.kind != TopologyReferenceKind::Face || &face.source_feature != source || !unique.insert(face.persistent_name.as_str())) { return Err("Shell 面引用必须唯一且来自其直接上游实体。".into()); }
                    match thickness { ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter } if value.is_finite() && value.abs() > 1.0e-9 => {}, _ => return Err("Shell 壁厚必须是非零毫米数值。".into()) }
                }
                FeatureDefinition::Chamfer { source, distance, edges } => {
                    if self.document.features.get(source).is_none_or(|node| node.body != primary_body.id) {
                        return Err("Chamfer 必须引用主 Body 的前一步实体。".into());
                    }
                    validate_modifier_references_for_source(edges, source)?;
                    match distance {
                        ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter }
                            if value.is_finite() && *value > 0.0 => {}
                        _ => return Err("Chamfer 距离必须是有效的正毫米数值。".into()),
                    }
                }
                _ => unreachable!(),
            }
            chain_tip = operation.id.clone();
        }
        if visited.len() != operation_nodes.len() {
            return Err("所有 Pocket/Boolean/Fillet/Chamfer 特征必须形成从主实体起点开始的连续单链。".into());
        }
        if primary_body.tip.as_ref() != Some(&chain_tip) {
            return Err("主 Body 的末端必须是最后一个 Pocket/Boolean/Fillet/Chamfer 结果。".into());
        }
        for node in self.document.features.values() {
            if matches!(&node.definition, FeatureDefinition::Sweep { .. } | FeatureDefinition::Loft { .. }) {
                return Err(format!("当前混合加工链尚未注册 '{}' 的求值器。", node.id.0));
            }
        }
        Ok(())
    }

    fn validate_supported_document(&self) -> Result<(), String> {
        self.document.validate().map_err(|error| error.to_string())?;
        if self.document.features.values().any(|node| matches!(
            &node.definition, FeatureDefinition::Sweep { .. }
        )) {
            return self.validate_sweep_document();
        }
        if self.document.features.values().any(|node| matches!(
            &node.definition, FeatureDefinition::Loft { .. }
        )) {
            return self.validate_loft_document();
        }
        let has_boolean = self.document.features.values().any(|node| matches!(
            &node.definition, FeatureDefinition::Boolean { .. }
        ));
        let has_pocket = self.document.features.values().any(|node| matches!(
            &node.definition, FeatureDefinition::Pocket { .. }
        ));
        let has_modifier = self.document.features.values().any(|node| matches!(
            &node.definition, FeatureDefinition::Fillet { .. } | FeatureDefinition::Chamfer { .. } | FeatureDefinition::Shell { .. }
        ));
        let has_hole_features = self.document.features.values().any(|node| matches!(
            &node.definition,
            FeatureDefinition::Hole { .. } | FeatureDefinition::Counterbore { .. } | FeatureDefinition::Countersink { .. }
        ));
        let has_shell = self.document.features.values().any(|node| matches!(&node.definition, FeatureDefinition::Shell { .. }));
        if has_boolean || has_hole_features || (has_pocket && has_modifier) || has_shell {
            return self.validate_boolean_document();
        }
        if self.document.features.is_empty() && self.document.bodies.is_empty() { return Ok(()); }
        if self.document.bodies.len() != 1 { return Err("当前建模闭环仅支持一个原生 Body。".into()); }
        let body = self.document.bodies.get(&BodyId::new(BODY_ID)).ok_or("原生文档缺少主体 Body")?;
        let has_revolve = self.document.features.contains_key(&FeatureId::new(REVOLVE_ID));
        let mut expected_order = if has_revolve {
            vec![FeatureId::new(SKETCH_ID), FeatureId::new(REVOLVE_ID)]
        } else {
            vec![FeatureId::new(SKETCH_ID), FeatureId::new(EXTRUDE_ID)]
        };
        if expected_order.iter().any(|id| self.document.features.get(id).is_some_and(|node| node.suppressed)) {
            return Err("当前版本不允许抑制基础草图、拉伸或旋转特征。".into());
        }
        let mut chain_tip = expected_order.last().cloned().ok_or("基础特征链为空")?;
        let mut visited_pockets = 0usize;
        let mut pocket_profiles = std::collections::HashSet::new();
        loop {
            let next_pockets: Vec<_> = self.document.features.values().filter(|node| {
                matches!(&node.definition, FeatureDefinition::Pocket { target, .. } if target == &chain_tip)
            }).collect();
            if next_pockets.len() > 1 {
                return Err("同一实体特征不能分叉添加多个 Pocket；请按 Body 末端顺序串联。".into());
            }
            let Some(pocket_node) = next_pockets.first().copied() else { break; };
            if has_revolve { return Err("当前版本不支持在 Revolve 后直接添加 Pocket。".into()); }
            if pocket_node.body != body.id || pocket_node.suppressed {
                return Err("Pocket 的 Body 归属无效，且当前不允许抑制 Pocket。".into());
            }
            let FeatureDefinition::Pocket { target, profile, depth, .. } = &pocket_node.definition else { unreachable!() };
            if target != &chain_tip || !pocket_profiles.insert(profile.clone()) {
                return Err("Pocket 必须引用前一个实体特征和独立草图。".into());
            }
            let profile_node = self.document.features.get(profile).ok_or("Pocket 输入草图不存在")?;
            if profile_node.body != body.id { return Err("Pocket 草图的 Body 归属不匹配".into()); }
            let FeatureDefinition::Sketch { sketch } = &profile_node.definition else {
                return Err("Pocket 轮廓特征类型不匹配".into());
            };
            let resolved_sketch = self.resolve_sketch_plane(sketch)?;
            evaluate_profile(&resolved_sketch)?;
            match depth {
                ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter } if value.is_finite() && *value > 0.0 => {}
                _ => return Err("Pocket 深度必须是有效的毫米数值参数".into()),
            }
            expected_order.push(profile.clone());
            expected_order.push(pocket_node.id.clone());
            chain_tip = pocket_node.id.clone();
            visited_pockets += 1;
        }
        let pocket_count = self.document.features.values().filter(|node| matches!(&node.definition, FeatureDefinition::Pocket { .. })).count();
        let pocket_sketch_count = self.document.features.values().filter(|node| {
            pocket_profiles.contains(&node.id) && matches!(&node.definition, FeatureDefinition::Sketch { .. })
        }).count();
        if visited_pockets != pocket_count || pocket_sketch_count != visited_pockets {
            return Err("Pocket 特征必须形成从 Extrude 开始的连续单链，且每个 Pocket 必须拥有独立草图。".into());
        }
        let mut visited_linear_patterns = 0usize;
        let mut visited_circular_patterns = 0usize;
        let mut pattern_profiles = std::collections::HashSet::new();
        let mut suppressed_pattern_terminal: Option<FeatureId> = None;
        loop {
            let next_patterns: Vec<_> = self.document.features.values().filter(|node| {
                match &node.definition {
                    FeatureDefinition::LinearPocketPattern { target, .. }
                    | FeatureDefinition::CircularPocketPattern { target, .. } => target == &chain_tip,
                    _ => false,
                }
            }).collect();
            if next_patterns.len() > 1 {
                return Err("同一实体特征不能分叉添加多个线性/圆周阵列。".into());
            }
            let Some(pattern_node) = next_patterns.first().copied() else { break; };
            if has_revolve || pattern_node.body != body.id {
                return Err("线性/圆周阵列仅支持当前唯一 Body 的 Extrude/Pocket/Pattern 链。".into());
            }
            let (target, profile) = match &pattern_node.definition {
                FeatureDefinition::LinearPocketPattern { target, profile, depth, count, spacing, direction } => {
                    match depth {
                        ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter } if value.is_finite() && *value > 0.0 => {}
                        _ => return Err("线性阵列 Pocket 深度必须是有效毫米数值".into()),
                    }
                    match spacing {
                        ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter } if value.is_finite() && *value > 0.0 => {}
                        _ => return Err("线性阵列间距必须是有效毫米数值".into()),
                    }
                    if !(2..=128).contains(count) || direction.iter().any(|v| !v.is_finite())
                        || (direction[0].hypot(direction[1]) - 1.0).abs() > 1.0e-6 {
                        return Err("线性阵列数量或归一化方向无效".into());
                    }
                    visited_linear_patterns += 1;
                    (target, profile)
                }
                FeatureDefinition::CircularPocketPattern { target, profile, depth, count, center } => {
                    match depth {
                        ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter } if value.is_finite() && *value > 0.0 => {}
                        _ => return Err("圆周阵列 Pocket 深度必须是有效毫米数值".into()),
                    }
                    if !(2..=128).contains(count) || center.iter().any(|value| !value.is_finite()) {
                        return Err("圆周阵列数量或中心坐标无效".into());
                    }
                    visited_circular_patterns += 1;
                    (target, profile)
                }
                _ => unreachable!(),
            };
            if target != &chain_tip || !pattern_profiles.insert(profile.clone()) {
                return Err("阵列必须引用前一实体特征和独立种子草图。".into());
            }
            let profile_node = self.document.features.get(profile).ok_or("阵列种子草图不存在")?;
            if profile_node.body != body.id { return Err("阵列草图的 Body 归属不匹配".into()); }
            let FeatureDefinition::Sketch { sketch } = &profile_node.definition else {
                return Err("阵列轮廓特征类型不匹配".into());
            };
            evaluate_profile(sketch)?;
            expected_order.push(profile.clone());
            if pattern_node.suppressed {
                if suppressed_pattern_terminal.replace(pattern_node.id.clone()).is_some() {
                    return Err("当前版本只允许抑制一个末端 Pocket 阵列。".into());
                }
                // A suppressed pattern remains in history but contributes no
                // solid output. Its seed Sketch is still a real evaluated node.
                break;
            }
            if suppressed_pattern_terminal.is_some() {
                return Err("被抑制的 Pocket 阵列必须位于特征链末端。".into());
            }
            expected_order.push(pattern_node.id.clone());
            chain_tip = pattern_node.id.clone();
        }
        let linear_pattern_count = self.document.features.values().filter(|node| matches!(&node.definition, FeatureDefinition::LinearPocketPattern { .. })).count();
        let circular_pattern_count = self.document.features.values().filter(|node| matches!(&node.definition, FeatureDefinition::CircularPocketPattern { .. })).count();
        if visited_linear_patterns != linear_pattern_count
            || visited_circular_patterns != circular_pattern_count
            || pattern_profiles.len() != visited_linear_patterns + visited_circular_patterns {
            return Err("线性/圆周阵列必须形成连续单链，且每个阵列拥有独立草图。".into());
        }
        if suppressed_pattern_terminal.is_some()
            && self.document.features.values().any(|node| matches!(
                &node.definition, FeatureDefinition::Fillet { .. } | FeatureDefinition::Chamfer { .. }
            ))
        {
            return Err("Pocket 阵列被抑制时，不允许在其输入实体上形成并行修饰分支。".into());
        }
        let base_tip = chain_tip.clone();
        let mut active_tip = base_tip.clone();
        let mut visited_modifiers = 0usize;
        let mut suppressed_terminal: Option<FeatureId> = None;
        loop {
            let next_nodes: Vec<_> = self.document.features.values().filter(|node| {
                match &node.definition {
                    FeatureDefinition::Fillet { source, .. } | FeatureDefinition::Chamfer { source, .. } => source == &chain_tip,
                    _ => false,
                }
            }).collect();
            if next_nodes.len() > 1 { return Err("同一实体特征不能分叉添加多个 Fillet/Chamfer；请按当前 Body 末端顺序串联。".into()); }
            let Some(node) = next_nodes.first().copied() else { break; };
            if node.body != body.id || node.id == chain_tip { return Err("圆角/倒角特征的 Body 或依赖关系无效".into()); }
            chain_tip = node.id.clone();
            visited_modifiers += 1;
            if node.suppressed {
                if suppressed_terminal.replace(node.id.clone()).is_some() {
                    return Err("当前版本只允许抑制一个末端 Fillet/Chamfer。".into());
                }
            } else {
                if suppressed_terminal.is_some() { return Err("被抑制的 Fillet/Chamfer 必须位于修饰链末端。".into()); }
                active_tip = node.id.clone();
                expected_order.push(node.id.clone());
            }
        }
        let modifier_count = self.document.features.values().filter(|node| matches!(
            &node.definition, FeatureDefinition::Fillet { .. } | FeatureDefinition::Chamfer { .. }
        )).count();
        if visited_modifiers != modifier_count {
            return Err("Fillet/Chamfer 必须依次引用前一个实体特征，不能形成断链或分叉。".into());
        }
        if suppressed_pattern_terminal.is_some() && suppressed_terminal.is_some() {
            return Err("当前版本不允许同时抑制 Pocket 阵列和末端 Fillet/Chamfer。".into());
        }
        let suppressed_count = usize::from(suppressed_pattern_terminal.is_some())
            + usize::from(suppressed_terminal.is_some());
        let suppressed_feature = suppressed_terminal.as_ref().or(suppressed_pattern_terminal.as_ref());
        if self.document.features.len() != expected_order.len() + suppressed_count {
            return Err("当前原生文档包含尚未支持的特征类型或特征链结构。".into());
        }
        if body.tip.as_ref() != Some(&active_tip) { return Err("主体 Body 的末端特征与当前有效建模链不匹配".into()); }
        let sketch_node = self.document.features.get(&FeatureId::new(SKETCH_ID)).ok_or("原生文档缺少草图轮廓")?;
        if sketch_node.body != body.id { return Err("草图特征的 Body 归属不匹配".into()); }
        let FeatureDefinition::Sketch { sketch } = &sketch_node.definition else { return Err("草图特征类型不匹配".into()); };
        let resolved_sketch = self.resolve_sketch_plane(sketch)?;
        evaluate_profile(&resolved_sketch)?;
        if has_revolve {
            let revolve_node = self.document.features.get(&FeatureId::new(REVOLVE_ID)).ok_or("原生文档缺少旋转特征")?;
            if revolve_node.body != body.id { return Err("旋转特征的 Body 归属不匹配".into()); }
            let FeatureDefinition::Revolve { profile, axis, angle } = &revolve_node.definition else { return Err("旋转特征定义类型不匹配".into()); };
            if profile.0 != SKETCH_ID { return Err("旋转特征必须引用基础草图".into()); }
            let degrees = match angle {
                ParameterValue::Scalar { value, unit: ParameterUnit::Degree } => *value,
                ParameterValue::Scalar { value, unit: ParameterUnit::Radian } => value.to_degrees(),
                _ => return Err("旋转角度必须是有效的角度数值参数".into()),
            };
            validate_revolve_parameters(&resolved_sketch, axis, degrees)?;
        } else { let _ = self.current_extrusion_depth()?; }
        let plan = self.document.recompute_plan().map_err(|error| error.to_string())?;
        let expected_ids: std::collections::HashSet<_> = expected_order.iter().cloned().collect();
        let recomputed_ids: std::collections::HashSet<_> = plan.ordered_features.iter().cloned().collect();
        if expected_ids.len() != expected_order.len() || expected_ids != recomputed_ids {
            return Err("原生文档有效特征集合与当前建模链不匹配".into());
        }
        if plan.skipped_suppressed.len() != suppressed_count || plan.skipped_suppressed.first() != suppressed_feature {
            return Err("当前建模链包含不受支持的抑制特征".into());
        }
        Ok(())
    }

    /// Rebuild and return the current Body tip solid without mutating document history.
    pub fn current_solid(&self) -> Result<Solid, String> {
        self.validate_supported_document()?;
        self.rebuild_current_solid()
    }

    pub fn current_body_solids(&self) -> Result<std::collections::BTreeMap<BodyId, Solid>, String> {
        self.document.validate().map_err(|error| error.to_string())?;
        super::evaluator::recompute_document_bodies_dirty_with_cache(
            &self.document, &mut self.output_cache.borrow_mut(),
        )
    }

    pub fn current_body_solid(&self, body_id: &BodyId) -> Result<Solid, String> {
        if !self.document.bodies.contains_key(body_id) {
            return Err(format!("Body '{}' 不存在。", body_id.0));
        }
        let mut solids = self.current_body_solids()?;
        solids.remove(body_id).ok_or_else(|| format!("Body '{}' 没有可显示的末端实体。", body_id.0))
    }

    fn rebuild_current_body_solids(&self) -> Result<std::collections::BTreeMap<BodyId, Solid>, String> {
        super::evaluator::recompute_document_bodies_dirty_with_cache(
            &self.document, &mut self.output_cache.borrow_mut(),
        )
    }

    fn rebuild_current_solid(&self) -> Result<Solid, String> {
        super::evaluator::recompute_document_with_cache(
            &self.document,
            &mut self.output_cache.borrow_mut(),
        )
    }

    /// Return the most recent transient evaluator-cache counters.
    pub fn recompute_cache_stats(&self) -> super::evaluator::FeatureOutputCacheStats {
        self.output_cache.borrow().stats()
    }

    /// Drop process-local OCCT outputs without changing the native document.
    pub fn clear_recompute_cache(&self) {
        self.output_cache.borrow_mut().clear();
    }

    pub fn current_extrusion_depth(&self) -> Result<f64, String> {
        let extrude = self.document.features.get(&FeatureId::new(EXTRUDE_ID)).ok_or("文档中没有拉伸特征")?;
        let FeatureDefinition::Extrude { profile, distance, symmetric } = &extrude.definition else { return Err("拉伸特征类型不匹配".into()); };
        if profile.0 != SKETCH_ID || *symmetric { return Err("当前拉伸必须引用唯一草图，并使用单向拉伸".into()); }
        let depth = match distance {
            ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter } => *value,
            _ => return Err("当前拉伸深度不是毫米数值参数".into()),
        };
        if !depth.is_finite() || depth <= 0.0 || depth > 1.0e6 { return Err("拉伸深度必须是有效的正毫米数值".into()); }
        Ok(depth)
    }

    pub fn current_profile_sketch(&self) -> Result<SketchDefinition, String> {
        self.validate_supported_document()?;
        let node = self.document.features.get(&FeatureId::new(SKETCH_ID)).ok_or("文档中没有草图轮廓")?;
        let FeatureDefinition::Sketch { sketch } = &node.definition else { return Err("草图特征类型不匹配".into()); };
        Ok(sketch.clone())
    }

    pub fn current_profile_text(&self) -> Result<String, String> { profile_to_text(&self.current_profile_sketch()?) }

    pub fn current_revolve_parameters(&self) -> Result<(AxisReference, f64), String> {
        self.validate_supported_document()?;
        let node = self.document.features.get(&FeatureId::new(REVOLVE_ID)).ok_or("文档中没有旋转特征")?;
        let FeatureDefinition::Revolve { axis, angle, .. } = &node.definition else { return Err("旋转特征定义类型不匹配".into()); };
        let degrees = match angle {
            ParameterValue::Scalar { value, unit: ParameterUnit::Degree } => *value,
            ParameterValue::Scalar { value, unit: ParameterUnit::Radian } => value.to_degrees(),
            _ => return Err("旋转角度必须是有效的角度数值参数".into()),
        };
        validate_revolve_parameters(&self.current_profile_sketch()?, axis, degrees)?;
        Ok((axis.clone(), degrees))
    }

    pub fn pocket_termination_face(&self, pocket_id: &FeatureId) -> Result<Option<TopologyReference>, String> {
        let node = self.document.features.get(pocket_id).ok_or("找不到指定 Pocket 特征")?;
        let FeatureDefinition::Pocket { termination_face, .. } = &node.definition else {
            return Err("指定特征不是 Pocket".into());
        };
        Ok(termination_face.clone())
    }

    pub fn pocket_extent(&self, pocket_id: &FeatureId) -> Result<PocketExtent, String> {
        let node = self.document.features.get(pocket_id).ok_or("找不到指定 Pocket 特征")?;
        let FeatureDefinition::Pocket { extent, .. } = &node.definition else {
            return Err("指定特征不是 Pocket".into());
        };
        Ok(*extent)
    }

    pub fn pocket_profile_text(&self, pocket_id: &FeatureId) -> Result<String, String> {
        let (sketch, _) = self.pocket_parameters(pocket_id)?;
        profile_to_text(&sketch)
    }

    pub fn current_pocket_profile_text(&self) -> Result<String, String> {
        let (sketch, _) = self.pocket_parameters(&FeatureId::new(POCKET_ID))?;
        profile_to_text(&sketch)
    }

    pub fn current_pocket_depth(&self) -> Result<f64, String> {
        let (_, depth) = self.pocket_parameters(&FeatureId::new(POCKET_ID))?;
        Ok(depth)
    }

    fn build_exact_solid(&self, _parameters: RectExtrudeParameters) -> Result<Solid, String> { self.rebuild_current_solid() }
    fn build_exact_profile_solid(&self, _points: &[[f64; 2]], _depth: f64) -> Result<Solid, String> { self.rebuild_current_solid() }
    fn build_exact_sketch_solid(&self, _sketch: &SketchDefinition, _depth: f64) -> Result<Solid, String> { self.rebuild_current_solid() }
}

fn validate_revolve_parameters(sketch: &SketchDefinition, axis: &AxisReference, angle_degrees: f64) -> Result<(), String> {
    evaluate_profile(sketch)?;
    if axis.origin.iter().chain(axis.direction.iter()).any(|v| !v.is_finite()) {
        return Err("旋转轴原点和方向必须是有限数值".into());
    }
    let (plane_origin, _u_axis, _v_axis, normal) = sketch.plane.frame()
        .map_err(|error| format!("Revolve 草图平面尚未解析：{error}"))?;
    if let Some(local) = &axis.sketch_local {
        local.validate()?;
        if !angle_degrees.is_finite() || angle_degrees <= 0.0 || angle_degrees > 360.0 {
            return Err("旋转角度必须在 (0, 360°] 范围内".into());
        }
        return Ok(());
    }
    let length = axis.direction.iter().map(|v| v * v).sum::<f64>().sqrt();
    if !length.is_finite() || length <= 1.0e-10 {
        return Err("旋转轴方向不能为零向量".into());
    }
    let relative_origin = [
        axis.origin[0] - plane_origin[0],
        axis.origin[1] - plane_origin[1],
        axis.origin[2] - plane_origin[2],
    ];
    let signed_distance = relative_origin[0] * normal[0]
        + relative_origin[1] * normal[1]
        + relative_origin[2] * normal[2];
    let normal_component = axis.direction[0] * normal[0]
        + axis.direction[1] * normal[1]
        + axis.direction[2] * normal[2];
    if signed_distance.abs() > 1.0e-7 || normal_component.abs() > length * 1.0e-7 {
        return Err("旋转轴必须位于草图平面内，并沿该平面方向延伸。".into());
    }
    if !angle_degrees.is_finite() || angle_degrees <= 0.0 || angle_degrees > 360.0 {
        return Err("旋转角度必须在 (0, 360°] 范围内".into());
    }
    Ok(())
}

fn validate_profile_extrusion(points: &[[f64; 2]], depth: f64) -> Result<(), String> {
    validate_depth(depth)?;
    validate_polygon(points)?;
    Ok(())
}

fn validate_depth(depth: f64) -> Result<(), String> {
    if !depth.is_finite() || depth <= 0.0 || depth > 1.0e6 {
        return Err("拉伸深度必须是有效的正毫米数值（0 < depth ≤ 1,000,000）".into());
    }
    Ok(())
}

fn validate_parameters(p: RectExtrudeParameters) -> Result<(), String> {
    for (name, value) in [("宽度", p.width), ("高度", p.height), ("拉伸深度", p.depth)] {
        if !value.is_finite() || value <= 0.0 { return Err(format!("{name}必须是有限的正数（毫米）")); }
        if value > 1.0e6 { return Err(format!("{name}超出当前建模范围")); }
    }
    Ok(())
}

fn rectangle_sketch(width: f64, height: f64) -> SketchDefinition {
    let x = width * 0.5;
    let y = height * 0.5;
    let points = [[-x, -y], [x, -y], [x, y], [-x, y]];
    let entities = (0..4).map(|i| SketchEntity {
        id: format!("edge-{}", i + 1),
        geometry: SketchEntityGeometry::Line { start: points[i], end: points[(i + 1) % 4] },
    }).collect();
    SketchDefinition { plane: SketchPlane::GlobalXy, entities, constraints: Vec::new() }
}

fn rectangle_dimensions(sketch: &SketchDefinition) -> Result<(f64, f64), String> {
    if sketch.plane != SketchPlane::GlobalXy { return Err("当前矩形拉伸只支持全局 XY 草图平面".into()); }
    if sketch.entities.len() != 4 { return Err("当前闭环仅支持四边矩形草图".into()); }
    let mut points = Vec::with_capacity(4);
    let mut lines = Vec::with_capacity(4);
    for entity in &sketch.entities {
        let SketchEntityGeometry::Line { start, end } = &entity.geometry else { return Err("矩形轮廓包含非直线实体".into()); };
        if !start.iter().chain(end.iter()).all(|value| value.is_finite()) { return Err("矩形草图包含无效坐标".into()); }
        lines.push((*start, *end));
        points.push(*start);
    }
    for index in 0..4 {
        let (start, end) = lines[index];
        let (next_start, _) = lines[(index + 1) % 4];
        if end != next_start { return Err("矩形草图边线未按顺序首尾闭合".into()); }
        let dx = end[0] - start[0];
        let dy = end[1] - start[1];
        if (dx.abs() <= f64::EPSILON) == (dy.abs() <= f64::EPSILON) { return Err("矩形草图必须由水平线和垂直线组成".into()); }
    }
    let min_x = points.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min);
    let max_x = points.iter().map(|p| p[0]).fold(f64::NEG_INFINITY, f64::max);
    let min_y = points.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min);
    let max_y = points.iter().map(|p| p[1]).fold(f64::NEG_INFINITY, f64::max);
    let width = max_x - min_x;
    let height = max_y - min_y;
    let expected = [[min_x, min_y], [max_x, min_y], [max_x, max_y], [min_x, max_y]];
    let mut actual = points.clone();
    actual.sort_by(|a,b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    let mut expected_sorted = expected;
    expected_sorted.sort_by(|a,b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    if width <= 0.0 || height <= 0.0 || actual != expected_sorted { return Err("草图不是有效的轴对齐矩形轮廓".into()); }
    Ok((width, height))
}


    #[test]
    fn native_body_lifecycle_is_transactional_and_keeps_feature_ownership_explicit() {
        let mut session = NativeModelingSession::new();
        let first = session.create_body("body-a", "主体").unwrap();
        let second = session.create_body("body-b", "支架").unwrap();
        assert_eq!(session.active_body_id(), Some(&second));
        assert!(session.body_feature_ids(&first).unwrap().is_empty());
        session.activate_body(&first).unwrap();
        assert_eq!(session.active_body_id(), Some(&first));
        session.rename_body(&second, "安装支架").unwrap();
        assert_eq!(session.document.bodies[&second].name, "安装支架");
        assert!(session.delete_empty_body(&first).is_ok());
        assert!(!session.document.bodies.contains_key(&first));
        assert!(session.undo().unwrap().is_none());
        assert!(session.document.bodies.contains_key(&first));
        assert!(session.document.to_json().unwrap().contains("安装支架"));
    }

    #[test]
    fn body_with_feature_history_cannot_be_deleted_as_empty() {
        let mut session = NativeModelingSession::new();
        let body = session.create_body("body-a", "主体").unwrap();
        let sketch = rectangle_sketch(20.0, 20.0);
        let sketch_id = FeatureId::new("body-a-sketch");
        session.document.features.insert(sketch_id.clone(), FeatureNode {
            id: sketch_id.clone(), body: body.clone(), name: "Sketch".into(),
            definition: FeatureDefinition::Sketch { sketch },
            suppressed: false, state: FeatureState::Dirty, last_error: None,
        });
        assert!(session.delete_empty_body(&body).is_err());
    }
#[cfg(test)]
mod tests {
    use super::*;
    use super::super::topology::capture_vertex_reference;
    #[test]
    fn editing_upstream_fillet_rebinds_downstream_fillet_builder_edges_transactionally() {
        let mut session = NativeModelingSession::new();
        let base = session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let body_id = BodyId::new(BODY_ID);
        let base_feature = session.document.bodies[&body_id].tip.clone().unwrap();
        let first_edge = capture_edge_reference(base_feature.clone(), base.iter_edge().next().unwrap()).unwrap();
        let first_result = session.create_fillet_on_body(&body_id, &[first_edge], 1.0).unwrap();
        let first_fillet = session.document.bodies[&body_id].tip.clone().unwrap();

        // Pick an edge that OCCT accepts for a second Fillet; this makes the test
        // independent of a particular edge iteration order in the B-Rep adapter.
        let first_history = first_result.iter_history().collect::<Vec<_>>();
        let mut downstream_session = None;
        for edge in first_result.iter_edge() {
            let ancestors: std::collections::BTreeSet<_> = first_history.iter()
                .filter_map(|[post, source]| (*post == edge.id()).then_some(*source)).collect();
            if ancestors.len() != 1 { continue; }
            let Ok(reference) = capture_edge_reference(first_fillet.clone(), &edge) else { continue; };
            let mut candidate = session.clone();
            if candidate.create_fillet_on_body(&body_id, &[reference], 0.5).is_ok() {
                downstream_session = Some(candidate);
                break;
            }
        }
        let mut session = downstream_session.expect("at least one remaining edge should accept a second Fillet");
        let second_fillet = session.document.bodies[&body_id].tip.clone().unwrap();
        let before_ref = match &session.document.features[&second_fillet].definition {
            FeatureDefinition::Fillet { edges, .. } => edges[0].clone(),
            _ => panic!("expected downstream Fillet"),
        };
        assert_eq!(before_ref.source_feature, first_fillet);

        // Expression-driven modifier edits use the same OCCT history transaction;
        // a later named-parameter update may not bypass that history boundary.
        let mut named = session.clone();
        named.set_parameter_expression("fillet_radius", "1 mm").unwrap();
        named.set_feature_parameter_expression_and_recompute(&first_fillet, "radius", "fillet_radius").unwrap();
        let named_document_before = named.document.clone();
        assert!(named.set_parameter_expression("fillet_radius", "1.5 mm").is_err());
        assert_eq!(named.document, named_document_before);

        // A stale downstream token must reject the edit and restore document/cache exactly.
        let mut broken = session.clone();
        if let FeatureDefinition::Fillet { edges, .. } = &mut broken.document.features.get_mut(&second_fillet).unwrap().definition {
            edges[0].persistent_name = "invalid-vertex-or-edge-token".into();
        }
        let broken_document_before = broken.document.clone();
        let broken_cache_before = broken.output_cache.borrow().stats();
        assert!(broken.edit_modifier_parameter_all_bodies(&first_fillet, 1.25).is_err());
        assert_eq!(broken.document, broken_document_before);
        assert_eq!(broken.output_cache.borrow().stats(), broken_cache_before);

        session.edit_modifier_parameter_all_bodies(&first_fillet, 1.25).unwrap();

        let FeatureDefinition::Fillet { source, edges, .. } = &session.document.features[&second_fillet].definition else {
            panic!("downstream Fillet node must be preserved");
        };
        assert_eq!(source, &first_fillet);
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].source_feature, first_fillet);
        assert!(session.validate_topology_reference_binding(&second_fillet, &edges[0]).is_ok(),
            "downstream builder selection must resolve against the edited upstream OCCT output");
        assert_eq!(session.document.features[&second_fillet].state, FeatureState::UpToDate);
    }

    #[test]
    fn suppressing_and_restoring_upstream_fillet_rebinds_downstream_edges_transactionally() {
        let mut session = NativeModelingSession::new();
        let base = session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let body_id = BodyId::new(BODY_ID);
        let base_feature = session.document.bodies[&body_id].tip.clone().unwrap();
        let first_edge = capture_edge_reference(base_feature.clone(), base.iter_edge().next().unwrap()).unwrap();
        let first_result = session.create_fillet_on_body(&body_id, &[first_edge], 1.0).unwrap();
        let first_fillet = session.document.bodies[&body_id].tip.clone().unwrap();

        let first_history = first_result.iter_history().collect::<Vec<_>>();
        let mut downstream_session = None;
        for edge in first_result.iter_edge() {
            let ancestors: std::collections::BTreeSet<_> = first_history.iter()
                .filter_map(|[post, source]| (*post == edge.id()).then_some(*source)).collect();
            if ancestors.len() != 1 { continue; }
            let predecessor_edge_id = *ancestors.iter().next().unwrap();
            if !base.iter_edge().any(|candidate| candidate.id() == predecessor_edge_id) { continue; }
            let Ok(reference) = capture_edge_reference(first_fillet.clone(), edge) else { continue; };
            let mut candidate = session.clone();
            if candidate.create_fillet_on_body(&body_id, &[reference], 0.5).is_ok() {
                downstream_session = Some(candidate);
                break;
            }
        }
        let mut session = downstream_session.expect("a remaining edge should accept a downstream Fillet");
        let second_fillet = session.document.bodies[&body_id].tip.clone().unwrap();

        let mut broken = session.clone();
        if let FeatureDefinition::Fillet { edges, .. } = &mut broken.document.features.get_mut(&second_fillet).unwrap().definition {
            edges[0].persistent_name = "stale-suppression-selection".into();
        }
        let broken_document_before = broken.document.clone();
        let broken_cache_before = broken.output_cache.borrow().stats();
        let broken_history_before = broken.cached_feature_solid(&first_fillet).unwrap().iter_history().collect::<Vec<_>>();
        assert!(broken.set_feature_suppressed(&first_fillet, true).is_err());
        assert_eq!(broken.document, broken_document_before);
        assert_eq!(broken.output_cache.borrow().stats(), broken_cache_before);
        assert_eq!(broken.cached_feature_solid(&first_fillet).unwrap().iter_history().collect::<Vec<_>>(), broken_history_before,
            "failed topology migration must restore the exact cached OCCT history");

        session.set_feature_suppressed(&first_fillet, true).expect("downstream edge should migrate to predecessor while suppressing");
        let FeatureDefinition::Fillet { edges, .. } = &session.document.features[&second_fillet].definition else {
            panic!("downstream Fillet must remain in the Feature Tree");
        };
        assert_eq!(edges[0].source_feature, first_fillet);
        assert!(session.validate_topology_reference_binding(&second_fillet, &edges[0]).is_ok(),
            "suppressed feature output should pass through the exact predecessor edge");

        session.undo().unwrap();
        assert!(!session.document.features[&first_fillet].suppressed);
        let FeatureDefinition::Fillet { edges, .. } = &session.document.features[&second_fillet].definition else {
            panic!("undo must restore the active downstream Fillet");
        };
        assert!(session.validate_topology_reference_binding(&second_fillet, &edges[0]).is_ok(),
            "undo should restore the original builder-history binding");

        session.redo().unwrap();
        assert!(session.document.features[&first_fillet].suppressed);
        let FeatureDefinition::Fillet { edges, .. } = &session.document.features[&second_fillet].definition else {
            panic!("redo must restore the suppressed downstream Fillet");
        };
        assert!(session.validate_topology_reference_binding(&second_fillet, &edges[0]).is_ok(),
            "redo should restore the predecessor binding");

        session.set_feature_suppressed(&first_fillet, false).expect("downstream edge should migrate back through restored builder history");
        let FeatureDefinition::Fillet { edges, .. } = &session.document.features[&second_fillet].definition else {
            panic!("downstream Fillet must remain in the Feature Tree after restore");
        };
        assert_eq!(edges[0].source_feature, first_fillet);
        assert!(session.validate_topology_reference_binding(&second_fillet, &edges[0]).is_ok(),
            "restored feature output should resolve the migrated downstream edge");
        assert_eq!(session.document.features[&second_fillet].state, FeatureState::UpToDate);
    }

    #[test]
    fn history_transfer_does_not_try_to_migrate_the_result_features_builder_edges() {
        let mut session = NativeModelingSession::new();
        let source_solid = session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let body_id = BodyId::new(BODY_ID);
        let source_feature = session.document.bodies[&body_id].tip.clone().unwrap();
        let selected_edge = capture_edge_reference(
            source_feature.clone(), source_solid.iter_edge().next().unwrap(),
        ).unwrap();
        let result_solid = session.create_fillet_on_body(&body_id, &[selected_edge], 1.0).unwrap();
        let result_feature = session.document.bodies[&body_id].tip.clone().unwrap();

        // The selected edge belongs to the Fillet builder itself. It may be
        // consumed by OCCT and must not be demanded as a descendant reference.
        let rebuilt = session.remap_topology_references_through_history(
            &source_feature, &result_feature, &source_solid, &result_solid,
        ).unwrap();
        assert!(rebuilt.contains_key(&body_id));
        let FeatureDefinition::Fillet { source, edges, .. } =
            &session.document.features[&result_feature].definition else { panic!("expected Fillet result node"); };
        assert_eq!(source, &source_feature);
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].source_feature, source_feature);
    }

    #[test]
    fn topology_impact_report_classifies_valid_stale_missing_and_unsupported_bindings() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let body_id = BodyId::new(BODY_ID);
        let source = session.document.bodies[&body_id].tip.clone().unwrap();
        let solid = session.cached_feature_solid(&source).unwrap();
        let face = capture_face_reference(source.clone(), solid.iter_face().next().unwrap()).unwrap();
        let edge = capture_edge_reference(source.clone(), solid.iter_edge().next().unwrap()).unwrap();
        let mut stale_edge = edge.clone();
        stale_edge.persistent_name = "edge-index:999999".into();
        let vertex = capture_vertex_reference(source.clone(), solid.iter_vertex().next().unwrap()).unwrap();

        let hole_id = FeatureId::new("impact-hole");
        session.document.features.insert(hole_id.clone(), FeatureNode {
            id: hole_id, body: body_id.clone(), name: "Valid face binding".into(),
            definition: FeatureDefinition::Hole {
                target: source.clone(), plane: SketchPlane::GlobalXy, center: [0.0, 0.0],
                diameter: ParameterValue::Scalar { value: 4.0, unit: ParameterUnit::Millimeter },
                depth: ParameterValue::Scalar { value: 8.0, unit: ParameterUnit::Millimeter },
                extent: PocketExtent::Blind, termination_face: Some(face),
            },
            suppressed: false, state: FeatureState::UpToDate, last_error: None,
        });
        let fillet_id = FeatureId::new("impact-fillet");
        session.document.features.insert(fillet_id.clone(), FeatureNode {
            id: fillet_id, body: body_id.clone(), name: "Stale edge binding".into(),
            definition: FeatureDefinition::Fillet {
                source: source.clone(), radius: ParameterValue::Scalar { value: 1.0, unit: ParameterUnit::Millimeter },
                edges: vec![stale_edge],
            },
            suppressed: false, state: FeatureState::UpToDate, last_error: None,
        });
        let chamfer_id = FeatureId::new("impact-chamfer");
        session.document.features.insert(chamfer_id.clone(), FeatureNode {
            id: chamfer_id, body: body_id.clone(), name: "Missing-cache edge binding".into(),
            definition: FeatureDefinition::Chamfer {
                source: source.clone(), distance: ParameterValue::Scalar { value: 1.0, unit: ParameterUnit::Millimeter },
                edges: vec![edge],
            },
            suppressed: false, state: FeatureState::UpToDate, last_error: None,
        });
        let shell_id = FeatureId::new("impact-shell");
        session.document.features.insert(shell_id.clone(), FeatureNode {
            id: shell_id, body: body_id, name: "Unsupported vertex binding".into(),
            definition: FeatureDefinition::Shell {
                source: source.clone(), thickness: ParameterValue::Scalar { value: 1.0, unit: ParameterUnit::Millimeter },
                faces: vec![vertex],
            },
            suppressed: false, state: FeatureState::UpToDate, last_error: None,
        });

        let report = session.topology_reference_impact_for_source(&source);
        assert_eq!(report.len(), 4);
        assert_eq!(report.iter().filter(|entry| entry.health == TopologyReferenceHealth::Valid).count(), 2);
        assert_eq!(report.iter().filter(|entry| entry.health == TopologyReferenceHealth::StaleOrAmbiguous).count(), 1);
        assert_eq!(report.iter().filter(|entry| entry.health == TopologyReferenceHealth::MissingSourceOutput).count(), 1);

        session.output_cache.borrow_mut().clear();
        let without_cache = session.topology_reference_impact_for_source(&source);
        assert_eq!(without_cache.iter().filter(|entry| entry.health == TopologyReferenceHealth::MissingSourceOutput).count(), 4);
    }

    #[test]
    fn parameter_invalidation_preserves_suppression_and_clears_stale_active_errors() {
        let mut before = CadDocument::new("doc", "part", CadLengthUnit::Millimeter);
        before.parameters.insert("pilot_diameter".into(), "4 mm".into());
        let mut document = before.clone();
        document.parameters.insert("pilot_diameter".into(), "5 mm".into());

        for (id, suppressed) in [("hole-active", false), ("hole-suppressed", true)] {
            let feature_id = FeatureId::new(id);
            document.features.insert(feature_id.clone(), FeatureNode {
                id: feature_id,
                body: BodyId::new("body-main"),
                name: id.into(),
                definition: FeatureDefinition::Hole {
                    target: FeatureId::new("base-solid"),
                    plane: SketchPlane::GlobalXy,
                    center: [0.0, 0.0],
                    diameter: ParameterValue::Expression("pilot_diameter".into()),
                    depth: ParameterValue::Scalar { value: 8.0, unit: ParameterUnit::Millimeter },
                    extent: PocketExtent::Blind,
                    termination_face: None,
                },
                suppressed,
                state: if suppressed { FeatureState::Suppressed } else { FeatureState::Failed },
                last_error: Some("stale evaluation error".into()),
            });
        }

        mark_parameter_affected_features(&mut document, &before).unwrap();

        let active = &document.features[&FeatureId::new("hole-active")];
        assert_eq!(active.state, FeatureState::Dirty);
        assert!(active.last_error.is_none());
        let suppressed = &document.features[&FeatureId::new("hole-suppressed")];
        assert!(suppressed.suppressed);
        assert_eq!(suppressed.state, FeatureState::Suppressed);
    }

    #[test]
    fn chained_parameter_expression_changes_invalidate_native_feature_consumers() {
        let mut before = CadDocument::new("doc", "part", CadLengthUnit::Millimeter);
        before.parameters.insert("base_depth".into(), "10 mm".into());
        before.parameters.insert("derived_depth".into(), "base_depth * 2".into());
        let mut document = before.clone();
        document.parameters.insert("base_depth".into(), "12 mm".into());

        let sketch_id = FeatureId::new("profile");
        let extrude_id = FeatureId::new("extrude");
        let body_id = BodyId::new("body");
        document.features.insert(sketch_id.clone(), FeatureNode {
            id: sketch_id.clone(), body: body_id.clone(), name: "Profile".into(),
            definition: FeatureDefinition::Sketch { sketch: SketchDefinition {
                plane: SketchPlane::GlobalXy, entities: Vec::new(), constraints: Vec::new(),
            }},
            suppressed: false, state: FeatureState::UpToDate, last_error: None,
        });
        document.features.insert(extrude_id.clone(), FeatureNode {
            id: extrude_id.clone(), body: body_id, name: "Extrude".into(),
            definition: FeatureDefinition::Extrude {
                profile: sketch_id,
                distance: ParameterValue::Expression("derived_depth".into()),
                symmetric: false,
            },
            suppressed: false, state: FeatureState::UpToDate, last_error: None,
        });

        mark_parameter_affected_features(&mut document, &before).unwrap();
        let extrude = &document.features[&extrude_id];
        assert_eq!(extrude.state, FeatureState::Dirty);
        assert!(extrude.last_error.is_none());
    }

    #[test]
    fn unchanged_resolved_parameter_value_does_not_dirty_feature_consumers() {
        let mut before = CadDocument::new("doc", "part", CadLengthUnit::Millimeter);
        before.parameters.insert("depth".into(), "10 mm".into());
        let mut document = before.clone();
        document.parameters.insert("depth".into(), "10.0 mm".into());

        let feature_id = FeatureId::new("extrude");
        document.features.insert(feature_id.clone(), FeatureNode {
            id: feature_id.clone(), body: BodyId::new("body"), name: "Extrude".into(),
            definition: FeatureDefinition::Extrude {
                profile: FeatureId::new("profile"),
                distance: ParameterValue::Expression("depth".into()),
                symmetric: false,
            },
            suppressed: false, state: FeatureState::UpToDate, last_error: None,
        });

        mark_parameter_affected_features(&mut document, &before).unwrap();
        assert_eq!(document.features[&feature_id].state, FeatureState::UpToDate);
    }

    #[test]
    fn hole_and_countersink_expressions_participate_in_parameter_invalidation() {
        let hole = FeatureDefinition::Hole {
            target: FeatureId::new("base-solid"),
            plane: SketchPlane::GlobalXy,
            center: [0.0, 0.0],
            diameter: ParameterValue::Expression("pilot_diameter".into()),
            depth: ParameterValue::Expression("pilot_depth".into()),
            extent: PocketExtent::Blind,
            termination_face: None,
        };
        assert_eq!(
            feature_parameter_expressions(&hole),
            vec!["pilot_diameter", "pilot_depth"]
        );
        let countersink = FeatureDefinition::Countersink {
            target: FeatureId::new("pilot-hole"),
            plane: SketchPlane::GlobalXy,
            center: [0.0, 0.0],
            hole_diameter: ParameterValue::Scalar { value: 4.0, unit: ParameterUnit::Millimeter },
            hole_depth: ParameterValue::Scalar { value: 8.0, unit: ParameterUnit::Millimeter },
            outer_diameter: ParameterValue::Expression("head_diameter".into()),
            included_angle: ParameterValue::Expression("head_angle".into()),
        };
        assert_eq!(
            feature_parameter_expressions(&countersink),
            vec!["head_diameter", "head_angle"]
        );
    }

    #[test]
    fn pocket_extent_can_switch_between_blind_and_through_all_transactionally() {
        let mut session = NativeModelingSession::new();
        let base = session.create_rectangle_extrusion(RectExtrudeParameters { width: 80.0, height: 50.0, depth: 30.0 }).unwrap();
        let sketch = SketchDefinition { plane: SketchPlane::GlobalXy, entities: vec![
            SketchEntity { id: "cut".into(), geometry: SketchEntityGeometry::Circle { center: [0.0, 0.0], radius: ParameterValue::Scalar { value: 4.0, unit: ParameterUnit::Millimeter } } }
        ], constraints: Vec::new() };
        let blind = session.create_pocket(sketch.clone(), 10.0).unwrap();
        let pocket_id = session.document.bodies[&BodyId::new(BODY_ID)].tip.clone().unwrap();
        assert_eq!(session.pocket_extent(&pocket_id).unwrap(), PocketExtent::Blind);
        let through = session.edit_pocket_feature_with_extent(&pocket_id, sketch.clone(), 10.0, PocketExtent::ThroughAll).unwrap();
        assert!(through.is_valid());
        assert!(through.volume() < blind.volume());
        assert_eq!(session.pocket_extent(&pocket_id).unwrap(), PocketExtent::ThroughAll);
        let back_to_blind = session.edit_pocket_feature_with_extent(&pocket_id, sketch, 10.0, PocketExtent::Blind).unwrap();
        assert!((back_to_blind.volume() - blind.volume()).abs() < 1.0e-6);
        assert_eq!(session.pocket_extent(&pocket_id).unwrap(), PocketExtent::Blind);
        let undone = session.undo().unwrap().unwrap();
        assert!((undone.volume() - through.volume()).abs() < 1.0e-6);
        assert!(base.volume() > blind.volume());
    }

    #[test]
    fn up_to_face_pocket_terminates_at_selected_planar_occt_face_and_roundtrips() {
        let mut session = NativeModelingSession::new();
        let base = session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 80.0, height: 50.0, depth: 30.0,
        }).unwrap();
        let solid = session.rebuild_current_solid().unwrap();
        let [minimum, _maximum] = solid.bounding_box();
        let bottom_face_index = solid.iter_face().enumerate().find_map(|(index, face)| {
            let surface = face.surface()?;
            (surface.kind == cadrum::SurfaceKind::Plane
                && (surface.origin.z - minimum.z).abs() < 1.0e-6
                && surface.axis_z.z.abs() > 0.999_999)
                .then_some(index)
        }).expect("box bottom planar face");
        let sketch = SketchDefinition {
            plane: SketchPlane::GlobalXy,
            entities: vec![SketchEntity {
                id: "cut".into(),
                geometry: SketchEntityGeometry::Circle {
                    center: [0.0, 0.0],
                    radius: ParameterValue::Scalar { value: 4.0, unit: ParameterUnit::Millimeter },
                },
            }],
            constraints: Vec::new(),
        };
        let cut = session.create_pocket_up_to_face(sketch, bottom_face_index).unwrap();
        assert!(cut.is_valid());
        assert!(cut.volume() < base.volume());
        let pocket_id = session.document.bodies[&BodyId::new(BODY_ID)].tip.clone().unwrap();
        assert_eq!(session.pocket_extent(&pocket_id).unwrap(), PocketExtent::UpToFace);
        assert!(session.pocket_termination_face(&pocket_id).unwrap().is_some());

        let json = session.document.to_json().unwrap();
        let restored = NativeModelingSession {
            document: CadDocument::from_json(&json).unwrap(),
            undo: Vec::new(),
            redo: Vec::new(),
            output_cache: RefCell::new(super::super::evaluator::FeatureOutputCache::default()),
        };
        let rebuilt = restored.rebuild_current_solid().unwrap();
        assert!((rebuilt.volume() - cut.volume()).abs() < 1.0e-5);
        let undone = session.undo().unwrap().unwrap();
        assert!((undone.volume() - base.volume()).abs() < 1.0e-5);
    }

    #[test]
    fn shell_is_a_native_occt_feature_with_persistent_opening_face_and_history() {
        let mut session = NativeModelingSession::new();
        let base = session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 80.0, height: 50.0, depth: 30.0,
        }).unwrap();
        let opened = session.create_shell(&[0], 2.0).unwrap();
        assert!(opened.is_valid());
        assert!(opened.volume() > 0.0);
        let shell_id = session.document.bodies[&BodyId::new(BODY_ID)].tip.clone().unwrap();
        assert!(matches!(&session.document.features[&shell_id].definition, FeatureDefinition::Shell { faces, .. } if faces.len() == 1 && faces[0].kind == TopologyReferenceKind::Face));
        let json = session.document.to_json().unwrap();
        let restored_document = CadDocument::from_json(&json).unwrap();
        let mut restored = NativeModelingSession {
            document: restored_document, undo: Vec::new(), redo: Vec::new(),
            output_cache: RefCell::new(super::super::evaluator::FeatureOutputCache::default()),
        };
        let rebuilt = restored.rebuild_current_solid().unwrap();
        assert!((rebuilt.volume() - opened.volume()).abs() < 1.0e-6);
        let undone = session.undo().unwrap().unwrap();
        assert!((undone.volume() - base.volume()).abs() < 1.0e-6);
        assert!(!session.document.features.values().any(|node| matches!(&node.definition, FeatureDefinition::Shell { .. })));
    }

    #[test]
    fn shell_wall_thickness_can_be_edited_transactionally_and_undone() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters { width: 80.0, height: 50.0, depth: 30.0 }).unwrap();
        let initial = session.create_shell(&[0], 2.0).unwrap();
        let shell_id = session.document.bodies[&BodyId::new(BODY_ID)].tip.clone().unwrap();
        let (stored, faces) = session.shell_parameters(&shell_id).unwrap();
        assert_eq!(stored, 2.0);
        assert_eq!(faces.len(), 1);
        let edited = session.edit_shell_thickness(&shell_id, 3.0).unwrap();
        assert!(edited.is_valid());
        assert!((edited.volume() - initial.volume()).abs() > 1.0e-6);
        assert_eq!(session.shell_parameters(&shell_id).unwrap().0, 3.0);
        let revision = session.document.revision;
        assert!(session.edit_shell_thickness(&shell_id, 0.0).is_err());
        assert_eq!(session.document.revision, revision);
        let undone = session.undo().unwrap().unwrap();
        assert!((undone.volume() - initial.volume()).abs() < 1.0e-6);
        assert_eq!(session.shell_parameters(&shell_id).unwrap().0, 2.0);
    }

    #[test]
    fn shell_supports_inward_wall_and_rejects_zero_thickness_transactionally() {
        let mut session = NativeModelingSession::new();
        let base = session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 80.0, height: 50.0, depth: 30.0,
        }).unwrap();
        let revision = session.document.revision;
        assert!(session.create_shell(&[0], 0.0).is_err());
        assert_eq!(session.document.revision, revision);
        assert!(!session.document.features.values().any(|node| matches!(&node.definition, FeatureDefinition::Shell { .. })));
        let inward = session.create_shell(&[0], -2.0).unwrap();
        assert!(inward.is_valid());
        assert!(inward.volume() > 0.0);
        assert!(inward.volume() < base.volume(), "inward shell must reduce the original solid volume");
    }

    #[test]
    fn linear_pocket_pattern_is_one_native_feature_and_roundtrips() {
        let mut session = NativeModelingSession::new();
        let base = session.create_rectangle_extrusion(RectExtrudeParameters { width: 100.0, height: 40.0, depth: 20.0 }).unwrap();
        let sketch = SketchDefinition { plane: SketchPlane::GlobalXy, entities: vec![SketchEntity {
            id: "seed-hole".into(),
            geometry: SketchEntityGeometry::Circle { center: [-20.0, 0.0], radius: ParameterValue::Scalar { value: 3.0, unit: ParameterUnit::Millimeter } },
        }], constraints: Vec::new() };
        let patterned = session.create_linear_pocket_pattern(sketch, 10.0, 3, 20.0, [1.0, 0.0]).unwrap();
        assert!(patterned.is_valid());
        let expected_removed = 3.0 * std::f64::consts::PI * 9.0 * 10.0;
        assert!((patterned.volume() - (base.volume() - expected_removed)).abs() < 1.0e-5);
        let patterns: Vec<_> = session.document.features.values().filter(|node| matches!(&node.definition, FeatureDefinition::LinearPocketPattern { .. })).collect();
        assert_eq!(patterns.len(), 1);
        assert_eq!(session.document.features.values().filter(|node| matches!(&node.definition, FeatureDefinition::Pocket { .. })).count(), 0);
        let graph = session.feature_dependency_graph().unwrap();
        assert!(graph.iter().any(|entry| entry.kind == "Linear Pattern" && entry.is_body_tip));
        let json = session.document.to_json().unwrap();
        let persisted = CadDocument::from_json(&json).unwrap();
        let restored = NativeModelingSession { document: persisted, undo: Vec::new(), redo: Vec::new(), output_cache: std::cell::RefCell::new(super::super::evaluator::FeatureOutputCache::default()), }.rebuild_current_solid().unwrap();
        assert!((restored.volume() - patterned.volume()).abs() < 1.0e-6);
        let deleted = session.delete_terminal_feature().unwrap();
        assert!((deleted.volume() - base.volume()).abs() < 1.0e-6);
        assert!(!session.document.features.values().any(|node| matches!(&node.definition, FeatureDefinition::LinearPocketPattern { .. })));
        assert!(session.undo().unwrap().unwrap().is_valid());
        assert!(session.document.features.values().any(|node| matches!(&node.definition, FeatureDefinition::LinearPocketPattern { .. })));
    }

    #[test]
    fn terminal_pattern_suppression_preserves_history_and_supports_undo_redo() {
        let mut session = NativeModelingSession::new();
        let base = session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 100.0, height: 40.0, depth: 20.0,
        }).unwrap();
        let seed = SketchDefinition { plane: SketchPlane::GlobalXy, entities: vec![SketchEntity {
            id: "seed-hole".into(),
            geometry: SketchEntityGeometry::Circle {
                center: [-20.0, 0.0],
                radius: ParameterValue::Scalar { value: 3.0, unit: ParameterUnit::Millimeter },
            },
        }], constraints: Vec::new() };
        let patterned = session.create_linear_pocket_pattern(seed, 10.0, 3, 20.0, [1.0, 0.0]).unwrap();
        let pattern_id = FeatureId::new("linear-pocket-pattern");
        let suppressed = session.set_terminal_feature_suppressed(true).unwrap();
        assert!(suppressed.is_valid());
        assert!((suppressed.volume() - base.volume()).abs() < 1.0e-6);
        assert!(session.document.features[&pattern_id].suppressed);
        assert_eq!(session.document.features[&pattern_id].state, FeatureState::Suppressed);
        let tree = session.feature_tree_snapshot().unwrap();
        assert!(tree.entries.iter().any(|entry| entry.id == pattern_id && entry.is_suppressed));
        assert!(tree.construction_planes.is_empty());
        assert_eq!(session.document.bodies[&BodyId::new(BODY_ID)].tip.as_ref(), Some(&FeatureId::new(EXTRUDE_ID)));
        let restored = session.set_terminal_feature_suppressed(false).unwrap();
        assert!(restored.is_valid());
        assert!((restored.volume() - patterned.volume()).abs() < 1.0e-6);
        assert!(!session.document.features[&pattern_id].suppressed);
        assert_eq!(session.document.bodies[&BodyId::new(BODY_ID)].tip.as_ref(), Some(&pattern_id));
        assert!(session.undo().unwrap().unwrap().is_valid());
        assert!(session.document.features[&pattern_id].suppressed);
        assert!(session.redo().unwrap().unwrap().is_valid());
        assert!(!session.document.features[&pattern_id].suppressed);

        session.set_terminal_feature_suppressed(true).unwrap();
        let deletion = session.plan_feature_cascade_delete(&pattern_id).unwrap();
        assert!(deletion.removal_order.contains(&pattern_id));
        assert!(deletion.removal_order.contains(&FeatureId::new("linear-pattern-sketch")));
        let remaining = session.delete_feature_cascade(&pattern_id).unwrap().unwrap();
        assert!(remaining.is_valid());
        assert!(!session.document.features.contains_key(&pattern_id));
    }

    #[test]
    fn failed_terminal_restore_preserves_suppressed_document_and_occt_cache() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 100.0, height: 40.0, depth: 20.0,
        }).unwrap();
        let seed = SketchDefinition { plane: SketchPlane::GlobalXy, entities: vec![SketchEntity {
            id: "seed-hole".into(),
            geometry: SketchEntityGeometry::Circle {
                center: [-20.0, 0.0],
                radius: ParameterValue::Scalar { value: 3.0, unit: ParameterUnit::Millimeter },
            },
        }], constraints: Vec::new() };
        session.create_linear_pocket_pattern(seed, 10.0, 3, 20.0, [1.0, 0.0]).unwrap();
        let pattern_id = FeatureId::new("linear-pocket-pattern");
        session.set_terminal_feature_suppressed(true).unwrap();
        let cached = session.recompute_cache_stats();
        assert!(cached.retained_outputs > 0);

        if let FeatureDefinition::LinearPocketPattern { count, .. } =
            &mut session.document.features.get_mut(&pattern_id).unwrap().definition {
            *count = 1; // Invalid pattern; restore must fail before geometry is changed.
        } else {
            panic!("expected linear pattern feature");
        }
        let revision = session.document.revision;
        assert!(session.set_terminal_feature_suppressed(false).is_err());
        assert_eq!(session.document.revision, revision);
        assert!(session.document.features[&pattern_id].suppressed);
        assert_eq!(session.recompute_cache_stats(), cached);
    }

    #[test]
    fn linear_pattern_parameters_edit_recompute_and_undo_redo() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters { width: 100.0, height: 40.0, depth: 20.0 }).unwrap();
        let seed = SketchDefinition { plane: SketchPlane::GlobalXy, entities: vec![SketchEntity {
            id: "seed".into(), geometry: SketchEntityGeometry::Circle {
                center: [-30.0, 0.0], radius: ParameterValue::Scalar { value: 2.0, unit: ParameterUnit::Millimeter },
            },
        }], constraints: Vec::new() };
        let first = session.create_linear_pocket_pattern(seed.clone(), 8.0, 3, 20.0, [1.0, 0.0]).unwrap();
        let pattern_id = FeatureId::new("linear-pocket-pattern");
        let (stored, depth, count, spacing, direction) = session.linear_pocket_pattern_parameters(&pattern_id).unwrap();
        assert_eq!(stored, seed); assert_eq!((depth, count, spacing, direction), (8.0, 3, 20.0, [1.0, 0.0]));
        let edited_seed = SketchDefinition { plane: SketchPlane::GlobalXy, entities: vec![SketchEntity {
            id: "seed-edited".into(), geometry: SketchEntityGeometry::Circle {
                center: [0.0, -15.0], radius: ParameterValue::Scalar { value: 2.0, unit: ParameterUnit::Millimeter },
            },
        }], constraints: Vec::new() };
        let edited = session.edit_linear_pocket_pattern(&pattern_id, edited_seed, 12.0, 4, 10.0, [0.0, 1.0]).unwrap();
        assert!(edited.is_valid());
        assert_ne!(edited.volume(), first.volume());
        assert_eq!(session.linear_pocket_pattern_parameters(&pattern_id).unwrap().1, 12.0);
        let undone = session.undo().unwrap().unwrap();
        assert!((undone.volume() - first.volume()).abs() < 1.0e-6);
        let redone = session.redo().unwrap().unwrap();
        assert!((redone.volume() - edited.volume()).abs() < 1.0e-6);
    }

    #[test]
    fn circular_pocket_pattern_is_one_native_feature_and_roundtrips() {
        let mut session = NativeModelingSession::new();
        let base = session.create_rectangle_extrusion(RectExtrudeParameters { width: 120.0, height: 120.0, depth: 25.0 }).unwrap();
        let seed = SketchDefinition { plane: SketchPlane::GlobalXy, entities: vec![SketchEntity {
            id: "seed-circle".into(), geometry: SketchEntityGeometry::Circle {
                center: [35.0 * 30.0_f64.to_radians().cos(), 17.5],
                radius: ParameterValue::Scalar { value: 4.0, unit: ParameterUnit::Millimeter },
            },
        }], constraints: Vec::new() };
        let patterned = session.create_circular_pocket_pattern(seed.clone(), 10.0, 6, [0.0, 0.0]).unwrap();
        assert!(patterned.is_valid());
        let expected_removed = 6.0 * std::f64::consts::PI * 16.0 * 10.0;
        assert!((patterned.volume() - (base.volume() - expected_removed)).abs() < 1.0e-5);
        let pattern_id = FeatureId::new("circular-pocket-pattern");
        let (stored, depth, count, center) = session.circular_pocket_pattern_parameters(&pattern_id).unwrap();
        assert_eq!(stored, seed);
        assert_eq!((depth, count, center), (10.0, 6, [0.0, 0.0]));
        assert!(session.feature_dependency_graph().unwrap().iter().any(|entry| entry.kind == "Circular Pattern" && entry.is_body_tip));
        let json = session.document.to_json().unwrap();
        let persisted = CadDocument::from_json(&json).unwrap();
        let restored = NativeModelingSession { document: persisted, undo: Vec::new(), redo: Vec::new(), output_cache: std::cell::RefCell::new(super::super::evaluator::FeatureOutputCache::default()), }.rebuild_current_solid().unwrap();
        assert!((restored.volume() - patterned.volume()).abs() < 1.0e-6);
        let deleted = session.delete_terminal_feature().unwrap();
        assert!((deleted.volume() - base.volume()).abs() < 1.0e-6);
    }

    #[test]
    fn mixed_linear_and_circular_patterns_can_be_chained_in_either_order() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters { width: 120.0, height: 120.0, depth: 20.0 }).unwrap();
        let circular_seed = SketchDefinition { plane: SketchPlane::GlobalXy, entities: vec![SketchEntity {
            id: "circular-seed".into(), geometry: SketchEntityGeometry::Circle {
                center: [30.0, 0.0], radius: ParameterValue::Scalar { value: 2.0, unit: ParameterUnit::Millimeter },
            },
        }], constraints: Vec::new() };
        session.create_circular_pocket_pattern(circular_seed.clone(), 5.0, 4, [0.0, 0.0]).unwrap();
        let linear_seed = SketchDefinition { plane: SketchPlane::GlobalXy, entities: vec![SketchEntity {
            id: "linear-seed".into(), geometry: SketchEntityGeometry::Circle {
                center: [-40.0, 40.0], radius: ParameterValue::Scalar { value: 2.0, unit: ParameterUnit::Millimeter },
            },
        }], constraints: Vec::new() };
        let solid = session.create_linear_pocket_pattern(linear_seed.clone(), 5.0, 3, 15.0, [1.0, 0.0]).unwrap();
        assert!(solid.is_valid());
        let graph = session.feature_dependency_graph().unwrap();
        assert!(graph.iter().any(|entry| entry.kind == "Circular Pattern"));
        assert!(graph.iter().any(|entry| entry.kind == "Linear Pattern" && entry.is_body_tip));

        let mut reverse = NativeModelingSession::new();
        reverse.create_rectangle_extrusion(RectExtrudeParameters { width: 120.0, height: 120.0, depth: 20.0 }).unwrap();
        reverse.create_linear_pocket_pattern(linear_seed, 5.0, 3, 15.0, [1.0, 0.0]).unwrap();
        let reverse_solid = reverse.create_circular_pocket_pattern(circular_seed, 5.0, 4, [0.0, 0.0]).unwrap();
        assert!(reverse_solid.is_valid());
        let reverse_graph = reverse.feature_dependency_graph().unwrap();
        assert!(reverse_graph.iter().any(|entry| entry.kind == "Circular Pattern" && entry.is_body_tip));
    }

    #[test]
    fn circular_pattern_edit_recomputes_and_undoes_transactionally() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters { width: 120.0, height: 120.0, depth: 25.0 }).unwrap();
        let seed = SketchDefinition { plane: SketchPlane::GlobalXy, entities: vec![SketchEntity {
            id: "seed".into(), geometry: SketchEntityGeometry::Circle {
                center: [30.0, 0.0], radius: ParameterValue::Scalar { value: 2.0, unit: ParameterUnit::Millimeter },
            },
        }], constraints: Vec::new() };
        let first = session.create_circular_pocket_pattern(seed, 8.0, 6, [0.0, 0.0]).unwrap();
        let pattern_id = FeatureId::new("circular-pocket-pattern");
        let edited_seed = SketchDefinition { plane: SketchPlane::GlobalXy, entities: vec![SketchEntity {
            id: "seed-edited".into(), geometry: SketchEntityGeometry::Circle {
                center: [0.0, -25.0], radius: ParameterValue::Scalar { value: 2.0, unit: ParameterUnit::Millimeter },
            },
        }], constraints: Vec::new() };
        let edited = session.edit_circular_pocket_pattern(&pattern_id, edited_seed, 12.0, 4, [0.0, 0.0]).unwrap();
        assert!(edited.is_valid());
        assert_ne!(edited.volume(), first.volume());
        assert_eq!(session.circular_pocket_pattern_parameters(&pattern_id).unwrap().1, 12.0);
        assert!((session.undo().unwrap().unwrap().volume() - first.volume()).abs() < 1.0e-6);
        assert!((session.redo().unwrap().unwrap().volume() - edited.volume()).abs() < 1.0e-6);
    }

    #[test]
    fn linear_pocket_pattern_rejects_invalid_parameters_without_mutation() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let sketch = SketchDefinition { plane: SketchPlane::GlobalXy, entities: vec![SketchEntity {
            id: "seed-hole".into(),
            geometry: SketchEntityGeometry::Circle { center: [0.0, 0.0], radius: ParameterValue::Scalar { value: 2.0, unit: ParameterUnit::Millimeter } },
        }], constraints: Vec::new() };
        let before = session.document.clone();
        assert!(session.create_linear_pocket_pattern(sketch.clone(), 5.0, 1, 10.0, [1.0, 0.0]).is_err());
        assert!(session.create_linear_pocket_pattern(sketch.clone(), 5.0, 3, 0.0, [1.0, 0.0]).is_err());
        assert!(session.create_linear_pocket_pattern(sketch, 5.0, 3, 10.0, [0.0, 0.0]).is_err());
        assert_eq!(session.document, before);
    }


    #[test]
    fn revolve_creates_persistent_native_body_and_roundtrips_history() {
        let mut session = NativeModelingSession::new();
        let sketch = crate::cad::parse_profile_text(
            "L,10,0,30,0\nL,30,0,30,20\nL,30,20,10,20\nL,10,20,10,0"
        ).unwrap();
        let axis = AxisReference { origin: [0.0, 0.0, 0.0], direction: [0.0, 1.0, 0.0], sketch_local: None };
        let solid = session.create_revolve(sketch, axis.clone(), 360.0).unwrap();
        assert!(solid.is_valid());
        let expected = std::f64::consts::PI * (30.0_f64.powi(2) - 10.0_f64.powi(2)) * 20.0;
        assert!((solid.volume() - expected).abs() < expected * 1.0e-6);
        assert_eq!(session.document.features.len(), 2);
        assert_eq!(session.document.bodies[&BodyId::new(BODY_ID)].tip.as_ref().unwrap().0, REVOLVE_ID);
        assert_eq!(session.current_revolve_parameters().unwrap(), (axis, 360.0));
        let json = session.document.to_json().unwrap();
        let restored = NativeModelingSession {
            document: CadDocument::from_json(&json).unwrap(),
            undo: Vec::new(),
            redo: Vec::new(), output_cache: std::cell::RefCell::new(super::super::evaluator::FeatureOutputCache::default()),
        };
        let rebuilt = restored.rebuild_current_solid().unwrap();
        assert!((rebuilt.volume() - solid.volume()).abs() < 1.0e-5);
        let path = std::env::temp_dir().join(format!("rai-revolve-{}.rai", std::process::id()));
        session.save(&path).unwrap();
        let (opened, opened_solid) = NativeModelingSession::open_profile_document(&path).unwrap();
        assert!((opened_solid.volume() - solid.volume()).abs() < 1.0e-5);
        assert_eq!(opened.current_revolve_parameters().unwrap(), (axis.clone(), 360.0));
        std::fs::remove_file(path).unwrap();
        assert!(session.undo().unwrap().is_none());
        assert!(session.document.features.is_empty());
        let redone = session.redo().unwrap().unwrap();
        assert!((redone.volume() - solid.volume()).abs() < 1.0e-5);
    }

    #[test]
    fn revolve_supports_translated_oblique_placed_sketch_plane() {
        let mut session = NativeModelingSession::new();
        let mut sketch = crate::cad::parse_profile_text(
            "L,10,0,30,0\nL,30,0,30,20\nL,30,20,10,20\nL,10,20,10,0"
        ).unwrap();
        sketch.plane = SketchPlane::Placed {
            origin: [5.0, 0.0, 7.0],
            u_axis: [1.0, 0.0, 0.0],
            v_axis: [0.0, 0.0, 1.0],
        };
        let axis = AxisReference {
            origin: [5.0, 0.0, 7.0],
            direction: [0.0, 0.0, 1.0], sketch_local: None };
        let solid = session.create_revolve(sketch, axis, 360.0).unwrap();
        assert!(solid.is_valid());
        let expected = std::f64::consts::PI * (30.0_f64.powi(2) - 10.0_f64.powi(2)) * 20.0;
        assert!((solid.volume() - expected).abs() < expected * 1.0e-6);
        let json = session.document.to_json().unwrap();
        let restored = NativeModelingSession {
            document: CadDocument::from_json(&json).unwrap(),
            undo: Vec::new(),
            redo: Vec::new(),
            output_cache: std::cell::RefCell::new(super::super::evaluator::FeatureOutputCache::default()),
        };
        let rebuilt = restored.rebuild_current_solid().unwrap();
        assert!((rebuilt.volume() - solid.volume()).abs() < 1.0e-5);
    }

    #[test]
    fn revolve_accepts_document_datum_plane_sketch_reference() {
        let mut session = NativeModelingSession::new();
        session.create_datum_plane(DatumPlane {
            id: "revolve-datum".into(),
            name: "旋转基准面".into(),
            origin: [5.0, 0.0, 7.0],
            u_axis: [1.0, 0.0, 0.0],
            v_axis: [0.0, 0.0, 1.0],
        }).unwrap();
        let mut sketch = crate::cad::parse_profile_text(
            "L,10,0,30,0\nL,30,0,30,20\nL,30,20,10,20\nL,10,20,10,0"
        ).unwrap();
        sketch.plane = SketchPlane::Datum("revolve-datum".into());
        let axis = AxisReference {
            origin: [5.0, 0.0, 7.0],
            direction: [0.0, 0.0, 1.0], sketch_local: None };
        let solid = session.create_revolve(sketch.clone(), axis.clone(), 360.0).unwrap();
        assert!(solid.is_valid());
        let expected = std::f64::consts::PI * (30.0_f64.powi(2) - 10.0_f64.powi(2)) * 20.0;
        assert!((solid.volume() - expected).abs() < expected * 1.0e-6);
        let stored = &session.document.features[&FeatureId::new(SKETCH_ID)].definition;
        assert!(matches!(stored, FeatureDefinition::Sketch { sketch } if matches!(&sketch.plane, SketchPlane::Datum(id) if id == "revolve-datum")));
        let json = session.document.to_json().unwrap();
        let restored = NativeModelingSession {
            document: CadDocument::from_json(&json).unwrap(),
            undo: Vec::new(),
            redo: Vec::new(),
            output_cache: std::cell::RefCell::new(super::super::evaluator::FeatureOutputCache::default()),
        };
        let rebuilt = restored.rebuild_current_solid().unwrap();
        assert!((rebuilt.volume() - solid.volume()).abs() < 1.0e-5);
        let edited = session.edit_revolve(sketch, axis.clone(), 180.0).unwrap();
        assert!(edited.is_valid());
        assert!(edited.volume() < solid.volume());
        let invalid_axis = AxisReference { origin: [5.0, 0.0, 8.0], direction: [0.0, 0.0, 1.0], sketch_local: None };
        let before_failed_edit = session.document.clone();
        assert!(session.edit_revolve(
            crate::cad::parse_profile_text(
                "L,10,0,30,0\nL,30,0,30,20\nL,30,20,10,20\nL,10,20,10,0"
            ).map(|mut sketch| { sketch.plane = SketchPlane::Datum("revolve-datum".into()); sketch }).unwrap(),
            invalid_axis, 180.0,
        ).is_err());
        assert_eq!(session.document, before_failed_edit);
    }

    #[test]
    fn revolve_edit_is_transactional_and_undo_redo_rebuilds_geometry() {
        let mut session = NativeModelingSession::new();
        let profile = |outer: f64| crate::cad::parse_profile_text(&format!(
            "L,10,0,{outer},0\nL,{outer},0,{outer},20\nL,{outer},20,10,20\nL,10,20,10,0"
        )).unwrap();
        let axis = AxisReference { origin: [0.0; 3], direction: [0.0, 1.0, 0.0], sketch_local: None };
        let first = session.create_revolve(profile(30.0), axis.clone(), 360.0).unwrap();
        let second = session.edit_revolve(profile(40.0), axis.clone(), 180.0).unwrap();
        assert!(second.volume() < first.volume());
        assert_eq!(session.current_revolve_parameters().unwrap(), (axis.clone(), 180.0));
        let before_failed_edit = session.document.clone();
        let invalid_axis = AxisReference { origin: [0.0; 3], direction: [0.0; 3], sketch_local: None };
        assert!(session.edit_revolve(profile(45.0), invalid_axis, 180.0).is_err());
        assert_eq!(session.document, before_failed_edit);
        let undone = session.undo().unwrap().unwrap();
        assert!((undone.volume() - first.volume()).abs() < 1.0e-5);
        let redone = session.redo().unwrap().unwrap();
        assert!((redone.volume() - second.volume()).abs() < 1.0e-5);
    }

    #[test]
    fn invalid_revolve_axis_or_angle_is_rejected_without_mutation() {
        let mut session = NativeModelingSession::new();
        let sketch = crate::cad::parse_profile_text(
            "L,10,0,30,0\nL,30,0,30,20\nL,30,20,10,20\nL,10,20,10,0"
        ).unwrap();
        let before = session.document.clone();
        let invalid_axis = AxisReference { origin: [0.0; 3], direction: [0.0; 3], sketch_local: None };
        assert!(session.create_revolve(sketch.clone(), invalid_axis, 360.0).is_err());
        let axis = AxisReference { origin: [0.0; 3], direction: [0.0, 1.0, 0.0], sketch_local: None };
        assert!(session.create_revolve(sketch.clone(), axis, 361.0).is_err());
        let off_plane_axis = AxisReference { origin: [0.0; 3], direction: [0.0, 0.0, 1.0], sketch_local: None };
        assert!(session.create_revolve(sketch, off_plane_axis, 180.0).is_err());
        assert_eq!(session.document, before);
        assert!(!session.can_undo());
    }


    #[test]
    fn through_all_pocket_cuts_full_body_thickness_and_roundtrips() {
        let mut session = NativeModelingSession::new();
        let base = session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 80.0, height: 55.0, depth: 35.0,
        }).unwrap();
        let sketch = crate::cad::parse_profile_text(
            "L,10,10,30,10\nL,30,10,30,30\nL,30,30,10,30\nL,10,30,10,10"
        ).unwrap();
        let cut = session.create_through_all_pocket(sketch).unwrap();
        assert!(cut.is_valid());
        assert!((cut.volume() - (base.volume() - 20.0 * 20.0 * 35.0)).abs() < 1.0e-5);
        let pocket = session.document.features.values().find(|node| {
            matches!(&node.definition, FeatureDefinition::Pocket { extent: PocketExtent::ThroughAll, .. })
        }).expect("through-all extent must be persisted");
        let json = session.document.to_json().unwrap();
        let restored = CadDocument::from_json(&json).unwrap();
        assert!(matches!(
            &restored.features[&pocket.id].definition,
            FeatureDefinition::Pocket { extent: PocketExtent::ThroughAll, .. }
        ));
        let undone = session.undo().unwrap().unwrap();
        assert!((undone.volume() - base.volume()).abs() < 1.0e-5);
        let redone = session.redo().unwrap().unwrap();
        assert!((redone.volume() - cut.volume()).abs() < 1.0e-5);
    }

    #[test]
    fn pocket_removes_material_from_top_face_and_survives_history_and_json() {
        let mut session = NativeModelingSession::new();
        let base = session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 80.0, height: 55.0, depth: 35.0,
        }).unwrap();
        let pocket_sketch = crate::cad::parse_profile_text(
            "L,10,10,30,10\nL,30,10,30,30\nL,30,30,10,30\nL,10,30,10,10"
        ).unwrap();
        let cut = session.create_pocket(pocket_sketch, 10.0).unwrap();
        assert!(cut.is_valid());
        assert!((base.volume() - cut.volume() - 4_000.0).abs() < 1.0e-5);
        assert_eq!(session.document.features.len(), 4);
        assert_eq!(
            session.document.recompute_plan().unwrap().ordered_features
                .iter().map(|id| id.0.as_str()).collect::<Vec<_>>(),
            vec![SKETCH_ID, EXTRUDE_ID, POCKET_SKETCH_ID, POCKET_ID]
        );
        assert_eq!(session.document.bodies[&BodyId::new(BODY_ID)].tip.as_ref().unwrap().0, POCKET_ID);
        assert!(session.current_pocket_profile_text().unwrap().contains("L,10"));
        assert!((session.current_pocket_depth().unwrap() - 10.0).abs() < 1.0e-9);
        let json = session.document.to_json().unwrap();
        let restored_document = CadDocument::from_json(&json).unwrap();
        let restored = NativeModelingSession {
            document: restored_document, undo: Vec::new(), redo: Vec::new(), output_cache: std::cell::RefCell::new(super::super::evaluator::FeatureOutputCache::default()),
        };
        let rebuilt = restored.rebuild_current_solid().unwrap();
        assert!((rebuilt.volume() - cut.volume()).abs() < 1.0e-5);
        assert!((restored.current_pocket_depth().unwrap() - 10.0).abs() < 1.0e-9);
        let path = std::env::temp_dir().join(format!("rai-pocket-{}.rai", std::process::id()));
        session.save(&path).unwrap();
        let (opened, opened_solid) = NativeModelingSession::open_profile_document(&path).unwrap();
        assert!((opened_solid.volume() - cut.volume()).abs() < 1.0e-5);
        assert!((opened.current_pocket_depth().unwrap() - 10.0).abs() < 1.0e-9);
        std::fs::remove_file(path).unwrap();
        let undone = session.undo().unwrap().unwrap();
        assert!((undone.volume() - base.volume()).abs() < 1.0e-5);
        let redone = session.redo().unwrap().unwrap();
        assert!((redone.volume() - cut.volume()).abs() < 1.0e-5);
    }

    #[test]
    fn pocket_edit_is_transactional_and_undo_redo_restores_parameters() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 80.0, height: 55.0, depth: 35.0,
        }).unwrap();
        let profile = |offset: f64| crate::cad::parse_profile_text(&format!(
            "L,{offset},10,{next},10\nL,{next},10,{next},30\nL,{next},30,{offset},30\nL,{offset},30,{offset},10",
            next = offset + 20.0
        )).unwrap();
        let first = session.create_pocket(profile(5.0), 5.0).unwrap();
        let second = session.edit_pocket(profile(15.0), 8.0).unwrap();
        assert!(second.is_valid());
        assert!(second.volume() < first.volume());
        assert!((session.current_pocket_depth().unwrap() - 8.0).abs() < 1.0e-9);
        let accepted = session.document.clone();
        assert!(session.edit_pocket(profile(15.0), f64::NAN).is_err());
        assert_eq!(session.document, accepted);
        let undone = session.undo().unwrap().unwrap();
        assert!((undone.volume() - first.volume()).abs() < 1.0e-5);
        assert!((session.current_pocket_depth().unwrap() - 5.0).abs() < 1.0e-9);
        let redone = session.redo().unwrap().unwrap();
        assert!((redone.volume() - second.volume()).abs() < 1.0e-5);
        assert!((session.current_pocket_depth().unwrap() - 8.0).abs() < 1.0e-9);
    }

    #[test]
    fn multiple_pockets_form_serial_feature_chain_and_roundtrip() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 100.0, height: 80.0, depth: 30.0,
        }).unwrap();
        let profile = |cx: f64| SketchDefinition {
            plane: SketchPlane::GlobalXy,
            entities: vec![SketchEntity {
                id: format!("hole-{cx}"),
                geometry: SketchEntityGeometry::Circle {
                    center: [cx, 0.0],
                    radius: ParameterValue::Scalar { value: 5.0, unit: ParameterUnit::Millimeter },
                },
            }],
            constraints: Vec::new(),
        };
        let first = session.create_pocket(profile(-20.0), 10.0).unwrap();
        let second = session.create_pocket(profile(20.0), 15.0).unwrap();
        assert!(second.is_valid());
        assert!(second.volume() < first.volume());
        assert_eq!(session.document.bodies[&BodyId::new(BODY_ID)].tip.as_ref().unwrap().0, "pocket-main-02");
        assert_eq!(session.document.features[&FeatureId::new("pocket-main-02")].definition.dependencies(),
            vec![FeatureId::new("pocket-main"), FeatureId::new("z-pocket-sketch-02")]);
        let json = session.document.to_json().unwrap();
        let restored = NativeModelingSession {
            document: CadDocument::from_json(&json).unwrap(),
            undo: Vec::new(), redo: Vec::new(), output_cache: std::cell::RefCell::new(super::super::evaluator::FeatureOutputCache::default()),
        };
        let rebuilt = restored.rebuild_current_solid().unwrap();
        assert!((rebuilt.volume() - second.volume()).abs() < 1.0e-5);
        let undone = session.undo().unwrap().unwrap();
        assert!((undone.volume() - first.volume()).abs() < 1.0e-5);
        let redone = session.redo().unwrap().unwrap();
        assert!((redone.volume() - second.volume()).abs() < 1.0e-5);
    }

    #[test]
    fn selected_downstream_pocket_can_be_edited_and_recomputed() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 100.0, height: 80.0, depth: 30.0,
        }).unwrap();
        let profile = |x: f64, radius: f64| SketchDefinition {
            plane: SketchPlane::GlobalXy,
            entities: vec![SketchEntity {
                id: format!("hole-{x}-{radius}"),
                geometry: SketchEntityGeometry::Circle {
                    center: [x, 0.0],
                    radius: ParameterValue::Scalar { value: radius, unit: ParameterUnit::Millimeter },
                },
            }],
            constraints: Vec::new(),
        };
        session.create_pocket(profile(-20.0, 5.0), 10.0).unwrap();
        let second = session.create_pocket(profile(20.0, 5.0), 15.0).unwrap();
        let pocket_id = FeatureId::new("pocket-main-02");
        let sketch_id = FeatureId::new("z-pocket-sketch-02");
        assert_eq!(session.pocket_feature_for_editor(&sketch_id).unwrap(), Some(pocket_id.clone()));
        let (loaded_sketch, loaded_depth) = session.pocket_parameters(&pocket_id).unwrap();
        assert_eq!(loaded_depth, 15.0);
        assert!(matches!(&loaded_sketch.entities[0].geometry,
            SketchEntityGeometry::Circle { center, .. } if *center == [20.0, 0.0]));
        let edited = session.edit_pocket_feature(&pocket_id, profile(25.0, 6.0), 15.0).unwrap();
        assert!(edited.is_valid());
        assert!(edited.volume() < second.volume());
        assert!(matches!(&session.pocket_parameters(&pocket_id).unwrap().0.entities[0].geometry,
            SketchEntityGeometry::Circle { center, .. } if *center == [25.0, 0.0]));
        let undone = session.undo().unwrap().unwrap();
        assert!((undone.volume() - second.volume()).abs() < 1.0e-5);
        let redone = session.redo().unwrap().unwrap();
        assert!((redone.volume() - edited.volume()).abs() < 1.0e-5);
    }

    #[test]
    fn pocket_batch_is_failure_atomic() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let profile = |x: f64| SketchDefinition {
            plane: SketchPlane::GlobalXy,
            entities: vec![SketchEntity {
                id: format!("hole-{x}"),
                geometry: SketchEntityGeometry::Circle {
                    center: [x, 0.0],
                    radius: ParameterValue::Scalar { value: 4.0, unit: ParameterUnit::Millimeter },
                },
            }],
            constraints: Vec::new(),
        };
        let before = session.document.clone();
        let result = session.create_pockets(vec![(profile(-15.0), 8.0), (profile(15.0), f64::NAN)]);
        assert!(result.is_err());
        assert_eq!(session.document, before);
        let solid = session.create_pockets(vec![(profile(-15.0), 8.0), (profile(15.0), 8.0)]).unwrap();
        assert!(solid.is_valid());
        assert_eq!(session.document.bodies[&BodyId::new(BODY_ID)].tip.as_ref().unwrap().0, "pocket-main-02");
    }

    #[test]
    fn pocket_chain_rejects_branching() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let profile = |x: f64| SketchDefinition {
            plane: SketchPlane::GlobalXy,
            entities: vec![SketchEntity {
                id: format!("hole-{x}"),
                geometry: SketchEntityGeometry::Circle {
                    center: [x, 0.0],
                    radius: ParameterValue::Scalar { value: 4.0, unit: ParameterUnit::Millimeter },
                },
            }],
            constraints: Vec::new(),
        };
        session.create_pocket(profile(-15.0), 8.0).unwrap();
        let mut branched = session.document.clone();
        let branch_profile = FeatureId::new("branch-sketch");
        branched.features.insert(branch_profile.clone(), FeatureNode {
            id: branch_profile.clone(), body: BodyId::new(BODY_ID), name: "分叉草图".into(),
            definition: FeatureDefinition::Sketch { sketch: profile(10.0) },
            suppressed: false, state: FeatureState::UpToDate, last_error: None,
        });
        branched.features.insert(FeatureId::new("pocket-branch"), FeatureNode {
            id: FeatureId::new("pocket-branch"), body: BodyId::new(BODY_ID), name: "分叉 Pocket".into(),
            definition: FeatureDefinition::Pocket {
                target: FeatureId::new(EXTRUDE_ID), profile: branch_profile,
                depth: ParameterValue::Scalar { value: 5.0, unit: ParameterUnit::Millimeter },
                extent: super::feature::PocketExtent::Blind,
                termination_face: None,
            },
            suppressed: false, state: FeatureState::UpToDate, last_error: None,
        });
        let invalid = NativeModelingSession { document: branched, undo: Vec::new(), redo: Vec::new(), output_cache: std::cell::RefCell::new(super::super::evaluator::FeatureOutputCache::default()), };
        assert!(invalid.validate_supported_document().is_err());
    }

    #[test]
    fn base_sketch_edit_recomputes_pocket_and_modifier_chain() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let pocket_profile = crate::cad::parse_profile_text(
            "L,10,10,30,10\nL,30,10,30,30\nL,30,30,10,30\nL,10,30,10,10"
        ).unwrap();
        session.create_pocket(pocket_profile, 8.0).unwrap();
        let selected = session.capture_current_edge_references(&[0]).unwrap();
        let original = session.create_chamfer_from_references(&selected, 0.5).unwrap();
        let tip = session.document.bodies[&BodyId::new(BODY_ID)].tip.clone();
        let feature_count = session.document.features.len();

        let base_sketch = session.current_profile_sketch().unwrap();
        let base_depth = session.current_extrusion_depth().unwrap();
        let rebuilt = session.edit_sketch_extrusion(base_sketch, base_depth).unwrap();
        assert!(rebuilt.is_valid());
        assert!((rebuilt.volume() - original.volume()).abs() < 1.0e-5);
        assert_eq!(session.document.bodies[&BodyId::new(BODY_ID)].tip, tip);
        assert_eq!(session.document.features.len(), feature_count);
        session.validate_supported_document().unwrap();
    }

    #[test]
    fn generic_feature_definition_edit_recomputes_dependents_transactionally() {
        let mut session = NativeModelingSession::new();
        let initial = session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 20.0, height: 15.0, depth: 10.0,
        }).unwrap();
        let extrude_id = FeatureId::new(EXTRUDE_ID);
        let mut definition = session.document.features[&extrude_id].definition.clone();
        let FeatureDefinition::Extrude { distance, .. } = &mut definition else {
            panic!("base feature must be an extrusion");
        };
        *distance = ParameterValue::Scalar {
            value: 25.0, unit: ParameterUnit::Millimeter,
        };

        let edited = session.edit_feature_definition(&extrude_id, definition).unwrap();
        assert!(edited.is_valid());
        assert!((edited.volume() - initial.volume() * 2.5).abs() < 1.0e-6);
        assert_eq!(session.document.features[&extrude_id].state, FeatureState::UpToDate);
        assert!(session.can_undo());
        let undone = session.undo().unwrap().unwrap();
        assert!((undone.volume() - initial.volume()).abs() < 1.0e-6);
        let redone = session.redo().unwrap().unwrap();
        assert!((redone.volume() - edited.volume()).abs() < 1.0e-6);
    }

    #[test]
    fn multi_feature_edit_is_one_atomic_recompute_and_one_undo_step() {
        let mut session = NativeModelingSession::new();
        let initial = session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 20.0, height: 15.0, depth: 10.0,
        }).unwrap();
        let mut extrusion = session.document.features[&FeatureId::new(EXTRUDE_ID)]
            .definition.clone();
        let FeatureDefinition::Extrude { distance, .. } = &mut extrusion else {
            panic!("base feature must be an extrusion");
        };
        *distance = ParameterValue::Scalar {
            value: 25.0, unit: ParameterUnit::Millimeter,
        };
        let revision = session.document.revision;

        let edited = session.edit_feature_definitions(vec![
            (
                FeatureId::new(SKETCH_ID),
                FeatureDefinition::Sketch { sketch: rectangle_sketch(30.0, 15.0) },
            ),
            (FeatureId::new(EXTRUDE_ID), extrusion),
        ]).unwrap();

        assert!(edited.is_valid());
        assert!((edited.volume() - 30.0 * 15.0 * 25.0).abs() < 1.0e-6);
        assert_eq!(session.document.revision, revision + 1);
        assert_eq!(session.undo.len(), 1);
        let undone = session.undo().unwrap().unwrap();
        assert!((undone.volume() - initial.volume()).abs() < 1.0e-6);
    }

    #[test]
    fn generic_feature_edit_revision_overflow_rolls_back_document_and_cache() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 20.0, height: 15.0, depth: 10.0,
        }).unwrap();
        session.document.revision = u64::MAX;
        let before = session.document.clone();
        let cache_before = session.recompute_cache_stats();
        let feature_id = FeatureId::new(EXTRUDE_ID);
        let mut definition = session.document.features[&feature_id].definition.clone();
        let FeatureDefinition::Extrude { distance, .. } = &mut definition else {
            panic!("base feature must be an extrusion");
        };
        *distance = ParameterValue::Scalar {
            value: 25.0, unit: ParameterUnit::Millimeter,
        };
        let result = session.edit_feature_definition(&feature_id, definition);
        assert!(result.unwrap_err().contains("revision 溢出"));
        assert_eq!(session.document, before);
        assert_eq!(session.recompute_cache_stats(), cache_before);
        assert!(!session.can_undo());
    }

    #[test]
    fn generic_feature_definition_edit_rejects_kind_changes_without_mutation() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let before = session.document.clone();
        let result = session.edit_feature_definition(
            &FeatureId::new(EXTRUDE_ID),
            FeatureDefinition::Sketch { sketch: rectangle_sketch(10.0, 10.0) },
        );
        assert!(result.is_err());
        assert_eq!(session.document, before);
        assert!(!session.can_undo());
    }

    #[test]
    fn feature_rename_is_persisted_revisioned_and_undoable() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 20.0, height: 15.0, depth: 10.0,
        }).unwrap();
        let id = FeatureId::new(SKETCH_ID);
        let revision = session.document.revision;
        session.rename_feature(&id, "主轮廓草图").unwrap();
        assert_eq!(session.document.features[&id].name, "主轮廓草图");
        assert_eq!(session.document.revision, revision + 1);
        assert_eq!(session.feature_tree_snapshot().unwrap().entries[0].name, "主轮廓草图");
        assert!(session.rename_feature(&id, "  ").is_err());
        assert_eq!(session.document.features[&id].name, "主轮廓草图");
        session.edit_dimensions(RectExtrudeParameters {
            width: 25.0, height: 18.0, depth: 12.0,
        }).unwrap();
        assert_eq!(session.document.features[&id].name, "主轮廓草图");
        session.undo().unwrap();
        assert_eq!(session.document.features[&id].name, "主轮廓草图");
        session.undo().unwrap();
        assert_ne!(session.document.features[&id].name, "主轮廓草图");
        session.redo().unwrap();
        session.redo().unwrap();
        assert_eq!(session.document.features[&id].name, "主轮廓草图");
    }

    #[test]
    fn feature_tree_snapshot_is_revision_stamped_and_dependency_ordered() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let snapshot = session.feature_tree_snapshot().unwrap();
        assert_eq!(snapshot.recompute_cache.hits, 0);
        assert_eq!(snapshot.recompute_cache.misses, 2);
        assert_eq!(snapshot.recompute_cache.retained_outputs, 2);
        assert_eq!(snapshot.document_revision, session.document.revision);

        // A second evaluation reuses both the profile and the OCCT solid.
        session.current_solid().unwrap();
        let reused = session.feature_tree_snapshot().unwrap();
        assert_eq!(reused.recompute_cache.hits, 2);
        assert_eq!(reused.recompute_cache.misses, 0);
        assert_eq!(snapshot.body_tip, Some(FeatureId::new(EXTRUDE_ID)));
        assert_eq!(snapshot.entries.len(), 2);
        assert_eq!(snapshot.entries[0].kind, "Sketch");
        assert_eq!(snapshot.entries[0].depth, 0);
        assert_eq!(snapshot.entries[1].kind, "Extrude");
        assert_eq!(snapshot.entries[1].depth, 1);
        assert_eq!(snapshot.entries[1].dependencies, vec![FeatureId::new(SKETCH_ID)]);
        assert!(snapshot.entries[1].is_body_tip);
    }

    #[test]
    fn dependency_graph_and_cascade_preview_are_non_mutating_and_ordered() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let pocket = crate::cad::parse_profile_text(
            "L,10,10,30,10\nL,30,10,30,30\nL,30,30,10,30\nL,10,30,10,10"
        ).unwrap();
        session.create_pocket(pocket, 8.0).unwrap();
        let selected = session.capture_current_edge_references(&[0]).unwrap();
        session.create_chamfer_from_references(&selected, 0.5).unwrap();
        let original = session.document.clone();
        let graph = session.feature_dependency_graph().unwrap();
        assert_eq!(graph.first().unwrap().kind, "Sketch");
        assert!(graph.iter().any(|entry| entry.kind == "Chamfer" && entry.is_body_tip));
        let preview = session.plan_feature_cascade_delete(&FeatureId::new(EXTRUDE_ID)).unwrap();
        assert!(preview.removal_order.iter().any(|id| id == &FeatureId::new(POCKET_ID)));
        assert!(preview.removal_order.iter().any(|id| id == &FeatureId::new(CHAMFER_ID)));
        assert!(preview.removes_entire_body);
        assert_eq!(session.document, original);
    }

    #[test]
    fn cascade_delete_pocket_keeps_base_body_and_supports_undo_redo() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let pocket = crate::cad::parse_profile_text(
            "L,10,10,30,10\nL,30,10,30,30\nL,30,30,10,30\nL,10,30,10,10"
        ).unwrap();
        session.create_pocket(pocket, 8.0).unwrap();
        let selected = session.capture_current_edge_references(&[0]).unwrap();
        session.create_chamfer_from_references(&selected, 0.5).unwrap();
        let remaining = session.delete_feature_cascade(&FeatureId::new(POCKET_ID)).unwrap().unwrap();
        assert!(remaining.is_valid());
        assert!(session.document.features.contains_key(&FeatureId::new(EXTRUDE_ID)));
        assert!(!session.document.features.contains_key(&FeatureId::new(POCKET_ID)));
        assert!(!session.document.features.contains_key(&FeatureId::new(POCKET_SKETCH_ID)));
        assert!(!session.document.features.contains_key(&FeatureId::new(CHAMFER_ID)));
        assert_eq!(session.document.bodies[&BodyId::new(BODY_ID)].tip, Some(FeatureId::new(EXTRUDE_ID)));
        assert!(session.undo().unwrap().is_some());
        assert!(session.document.features.contains_key(&FeatureId::new(CHAMFER_ID)));
        assert!(session.redo().unwrap().is_some());
        assert!(!session.document.features.contains_key(&FeatureId::new(POCKET_ID)));
    }

    #[test]
    fn cascade_delete_base_feature_can_clear_document_transactionally() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let preview = session.plan_feature_cascade_delete(&FeatureId::new(SKETCH_ID)).unwrap();
        assert!(preview.removes_entire_body);
        assert!(session.delete_feature_cascade(&FeatureId::new(SKETCH_ID)).unwrap().is_none());
        assert!(session.document.features.is_empty());
        assert!(session.document.bodies.is_empty());
        assert!(session.undo().unwrap().is_some());
        assert!(session.document.features.contains_key(&FeatureId::new(EXTRUDE_ID)));
    }

    #[test]
    fn pocket_parameter_edit_recomputes_multi_level_modifier_history_transactionally() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let profile = crate::cad::parse_profile_text(
            "L,10,10,30,10\nL,30,10,30,30\nL,30,30,10,30\nL,10,30,10,10"
        ).unwrap();
        session.create_pocket(profile.clone(), 8.0).unwrap();
        let chamfer_edges = session.capture_current_edge_references(&[0]).unwrap();
        session.create_chamfer_from_references(&chamfer_edges, 0.5).unwrap();
        let fillet_edges = session.capture_current_edge_references(&[0]).unwrap();
        let modified = session.create_fillet_from_references(&fillet_edges, 0.25).unwrap();
        let tip_before = session.document.bodies[&BodyId::new(BODY_ID)].tip.clone();
        let feature_count = session.document.features.len();

        // The edit must migrate Pocket -> Chamfer -> Fillet using each exact OCCT history.
        let rebuilt = session.edit_pocket(profile.clone(), 8.0).unwrap();
        assert!(rebuilt.is_valid());
        assert!((rebuilt.volume() - modified.volume()).abs() < 1.0e-5);
        assert_eq!(session.document.bodies[&BodyId::new(BODY_ID)].tip, tip_before);
        assert_eq!(session.document.features.len(), feature_count);
        assert!(session.document.features.contains_key(&FeatureId::new(CHAMFER_ID)));
        assert!(session.document.features.contains_key(&FeatureId::new(FILLET_ID)));

        // The base Extrude has no direct topology selections. Its changed output
        // must still cascade through the downstream Pocket -> Chamfer -> Fillet chain.
        let base_rebuilt = session.set_feature_parameter_expression_and_recompute(
            &FeatureId::new(EXTRUDE_ID), "distance", "35mm",
        ).unwrap();
        let base_solid = base_rebuilt.get(&BodyId::new(BODY_ID)).unwrap();
        assert!(base_solid.is_valid());
        assert!((base_solid.volume() - modified.volume()).abs() < 1.0e-5);

        // Invalid upstream edits must not disturb the accepted downstream chain/history.
        let accepted = session.document.clone();
        let undo_len = session.undo.len();
        assert!(session.edit_pocket(profile, f64::NAN).is_err());
        assert_eq!(session.document, accepted);
        assert_eq!(session.undo.len(), undo_len);
    }

    #[test]
    fn batch_parameter_edit_cascades_one_connected_multi_modifier_history_chain() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let profile = crate::cad::parse_profile_text(
            "L,10,10,30,10\nL,30,10,30,30\nL,30,30,10,30\nL,10,30,10,10"
        ).unwrap();
        session.create_pocket(profile, 8.0).unwrap();
        let chamfer_edges = session.capture_current_edge_references(&[0]).unwrap();
        session.create_chamfer_from_references(&chamfer_edges, 0.5).unwrap();
        let fillet_edges = session.capture_current_edge_references(&[0]).unwrap();
        let original = session.create_fillet_from_references(&fillet_edges, 0.25).unwrap();
        let undo_before = session.undo.len();

        // Pocket and Chamfer both own downstream topology references, but belong
        // to one connected chain. The Pocket root migrates the chain in one undo step.
        let rebuilt = session.set_feature_parameter_expressions_batch_and_recompute(vec![
            (FeatureId::new(POCKET_ID), "depth".into(), "8mm".into()),
            (FeatureId::new(CHAMFER_ID), "distance".into(), "0.5mm".into()),
        ]).unwrap();
        let solid = rebuilt.get(&BodyId::new(BODY_ID)).unwrap();
        assert!(solid.is_valid());
        assert!((solid.volume() - original.volume()).abs() < 1.0e-5);
        assert_eq!(session.undo.len(), undo_before + 1);

        let undone = session.undo().unwrap().unwrap();
        assert!((undone.volume() - original.volume()).abs() < 1.0e-5);
        let redone = session.redo().unwrap().unwrap();
        assert!((redone.volume() - original.volume()).abs() < 1.0e-5);

        // The full-definition batch uses the same connected-chain migration path.
        let mut pocket_definition = session.document.features[&FeatureId::new(POCKET_ID)].definition.clone();
        if let FeatureDefinition::Pocket { depth, .. } = &mut pocket_definition {
            *depth = ParameterValue::Expression("8mm".into());
        } else {
            panic!("expected Pocket definition");
        }
        let mut chamfer_definition = session.document.features[&FeatureId::new(CHAMFER_ID)].definition.clone();
        if let FeatureDefinition::Chamfer { distance, .. } = &mut chamfer_definition {
            *distance = ParameterValue::Expression("0.5mm".into());
        } else {
            panic!("expected Chamfer definition");
        }
        let definition_batch = session.edit_feature_definitions_all_bodies(vec![
            (FeatureId::new(POCKET_ID), pocket_definition),
            (FeatureId::new(CHAMFER_ID), chamfer_definition),
        ]).unwrap();
        let definition_solid = definition_batch.get(&BodyId::new(BODY_ID)).unwrap();
        assert!(definition_solid.is_valid());
        assert!((definition_solid.volume() - original.volume()).abs() < 1.0e-5);

        // Changing the Pocket's upstream Extrude input in the same transaction
        // would invalidate the common Builder input lineage and must be rejected.
        let accepted = session.document.clone();
        let undo_len = session.undo.len();
        let rejected = session.set_feature_parameter_expressions_batch_and_recompute(vec![
            (FeatureId::new(EXTRUDE_ID), "distance".into(), "35mm".into()),
            (FeatureId::new(POCKET_ID), "depth".into(), "8mm".into()),
        ]);
        assert!(rejected.is_err());
        assert_eq!(session.document, accepted);
        assert_eq!(session.undo.len(), undo_len);
    }

    #[test]
    fn failed_pocket_does_not_change_document_or_history() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let before = session.document.clone();
        let cache_before = session.recompute_cache_stats();
        let undo_len = session.undo.len();
        let outside = crate::cad::parse_profile_text(
            "L,100,100,120,100\nL,120,100,120,120\nL,120,120,100,120\nL,100,120,100,100"
        ).unwrap();
        assert!(session.create_pocket(outside, 5.0).is_err());
        assert_eq!(session.document, before);
        assert_eq!(session.recompute_cache_stats(), cache_before);
        assert_eq!(session.undo.len(), undo_len);
        assert!(!session.can_redo());
    }

    #[test]
    fn rectangle_extrusion_builds_exact_solid_with_expected_volume() {
        let mut session = NativeModelingSession::new();
        let parameters = RectExtrudeParameters { width: 80.0, height: 55.0, depth: 35.0 };
        let solid = session.create_rectangle_extrusion(parameters).unwrap();
        assert!(solid.is_valid());
        assert_eq!(solid.iter_face().count(), 6);
        assert_eq!(solid.iter_edge().count(), 12);
        assert!((solid.volume() - 154_000.0).abs() < 1.0e-6);
        assert_eq!(session.document.features.len(), 2);
        assert_eq!(session.document.revision, 1);
    }

    #[test]
    fn concave_profile_extrudes_to_valid_exact_occt_solid() {
        let mut session = NativeModelingSession::new();
        let points = vec![
            [0.0, 0.0], [40.0, 0.0], [40.0, 15.0],
            [15.0, 15.0], [15.0, 35.0], [0.0, 35.0],
        ];
        let solid = session.create_profile_extrusion(points, 12.0).unwrap();
        assert!(solid.is_valid());
        assert!((solid.volume() - 10_800.0).abs() < 1.0e-6);
        assert_eq!(session.document.features.len(), 2);
        let rebuilt = session.rebuild_current_solid().unwrap();
        assert!((rebuilt.volume() - solid.volume()).abs() < 1.0e-6);
    }

    #[test]
    fn datum_plane_tree_rows_expose_stable_construction_references() {
        let mut session = NativeModelingSession::new();
        session.create_datum_plane(DatumPlane {
            id: "datum-a".into(), name: "基准面 A".into(),
            origin: [0.0, 0.0, 0.0], u_axis: [1.0, 0.0, 0.0], v_axis: [0.0, 1.0, 0.0],
        }).unwrap();
        let rows = session.datum_plane_tree_entries();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "datum-a");
        assert_eq!(rows[0].name, "基准面 A");
        assert!(rows[0].referenced_sketches.is_empty());
    }

    #[test]
    fn offset_datum_planes_follow_parent_updates_and_roundtrip() {
        let mut session = NativeModelingSession::new();
        session.create_datum_plane(DatumPlane {
            id: "datum-base".into(), name: "基准面".into(),
            origin: [1.0, 2.0, 3.0], u_axis: [1.0, 0.0, 0.0], v_axis: [0.0, 1.0, 0.0],
        }).unwrap();
        session.create_offset_datum_plane("datum-offset", "偏移基准面", "datum-base", 25.0).unwrap();
        let initial = session.document.resolved_datum_plane("datum-offset").unwrap();
        assert_eq!(initial.origin, [1.0, 2.0, 28.0]);
        assert_eq!(session.datum_plane_tree_entries().len(), 2);
        assert!(session.delete_datum_plane("datum-base").is_err());

        session.update_datum_plane(DatumPlane {
            id: "datum-base".into(), name: "基准面".into(),
            origin: [10.0, 20.0, 30.0], u_axis: [1.0, 0.0, 0.0], v_axis: [0.0, 1.0, 0.0],
        }).unwrap();
        let moved = session.document.resolved_datum_plane("datum-offset").unwrap();
        assert_eq!(moved.origin, [10.0, 20.0, 55.0]);

        session.update_offset_datum_plane("datum-offset", 5.0).unwrap();
        let adjusted = session.document.resolved_datum_plane("datum-offset").unwrap();
        assert_eq!(adjusted.origin, [10.0, 20.0, 35.0]);

        let json = session.document.to_json().unwrap();
        let restored = CadDocument::from_json(&json).unwrap();
        assert_eq!(restored.resolved_datum_plane("datum-offset").unwrap().origin, adjusted.origin);
        assert!(session.undo().unwrap().is_none());
        assert_eq!(session.document.resolved_datum_plane("datum-offset").unwrap().origin, moved.origin);
        assert!(session.redo().unwrap().is_none());
        assert_eq!(session.document.resolved_datum_plane("datum-offset").unwrap().origin, adjusted.origin);
        session.delete_datum_plane("datum-offset").unwrap();
        assert!(!session.document.datum_planes.contains_key("datum-offset"));
        assert!(!session.document.datum_plane_attachments.contains_key("datum-offset"));
        assert!(session.undo().unwrap().is_none());
        assert!(session.document.datum_plane_attachments.contains_key("datum-offset"));
    }

    #[test]
    fn angular_datum_attachments_compose_and_roundtrip_with_history() {
        let mut session = NativeModelingSession::new();
        session.create_datum_plane(DatumPlane {
            id: "angle-base".into(), name: "基准面".into(),
            origin: [1.0, 2.0, 3.0], u_axis: [1.0, 0.0, 0.0], v_axis: [0.0, 1.0, 0.0],
        }).unwrap();
        session.create_angled_offset_datum_plane(
            "angle-child", "旋转基准面", "angle-base", 5.0, 90.0,
        ).unwrap();
        let child = session.document.resolved_datum_plane("angle-child").unwrap();
        assert!((child.u_axis[0]).abs() < 1.0e-10);
        assert!((child.u_axis[1] - 1.0).abs() < 1.0e-10);
        assert!((child.v_axis[0] + 1.0).abs() < 1.0e-10);
        assert!((child.v_axis[1]).abs() < 1.0e-10);
        assert_eq!(child.origin, [1.0, 2.0, 8.0]);

        session.create_angled_offset_datum_plane(
            "angle-grandchild", "二级基准面", "angle-child", 7.0, -90.0,
        ).unwrap();
        let grandchild = session.document.resolved_datum_plane("angle-grandchild").unwrap();
        assert!((grandchild.u_axis[0] - 1.0).abs() < 1.0e-10);
        assert!((grandchild.u_axis[1]).abs() < 1.0e-10);
        assert_eq!(grandchild.origin, [1.0, 2.0, 15.0]);

        session.update_datum_plane(DatumPlane {
            id: "angle-base".into(), name: "基准面".into(),
            origin: [2.0, 3.0, 4.0], u_axis: [0.0, 1.0, 0.0], v_axis: [-1.0, 0.0, 0.0],
        }).unwrap();
        let inherited = session.document.resolved_datum_plane("angle-child").unwrap();
        assert_eq!(inherited.origin, [2.0, 3.0, 9.0]);
        assert!((inherited.u_axis[0] + 1.0).abs() < 1.0e-10);
        assert!((inherited.v_axis[1] + 1.0).abs() < 1.0e-10);
        assert!(session.update_datum_plane_attachment("angle-child", 10.0, f64::NAN).is_err());

        session.update_datum_plane_attachment("angle-child", 10.0, 45.0).unwrap();
        let updated = session.document.resolved_datum_plane("angle-child").unwrap();
        assert!((updated.origin[2] - 14.0).abs() < 1.0e-10);
        assert!((updated.u_axis[0] + std::f64::consts::FRAC_1_SQRT_2).abs() < 1.0e-10);
        assert!((updated.u_axis[1] - std::f64::consts::FRAC_1_SQRT_2).abs() < 1.0e-10);

        let json = session.document.to_json().unwrap();
        let restored = CadDocument::from_json(&json).unwrap();
        assert_eq!(
            restored.datum_plane_attachments["angle-child"].rotation_degrees,
            45.0
        );
        assert!(session.undo().unwrap().is_none());
        assert_eq!(
            session.document.datum_plane_attachments["angle-child"].rotation_degrees,
            90.0
        );
        assert!(session.redo().unwrap().is_none());
        assert_eq!(
            session.document.datum_plane_attachments["angle-child"].rotation_degrees,
            45.0
        );
    }

    #[test]
    fn legacy_datum_attachment_without_angle_defaults_to_zero() {
        let attachment: DatumPlaneAttachment = serde_json::from_str(
            r#"{"parent_id":"base","offset_mm":12.5}"#
        ).unwrap();
        assert_eq!(attachment.rotation_degrees, 0.0);
    }

    #[test]
    fn datum_plane_attachment_cycles_are_rejected() {
        let mut session = NativeModelingSession::new();
        session.create_datum_plane(DatumPlane {
            id: "datum-a".into(), name: "A".into(),
            origin: [0.0, 0.0, 0.0], u_axis: [1.0, 0.0, 0.0], v_axis: [0.0, 1.0, 0.0],
        }).unwrap();
        session.create_offset_datum_plane("datum-b", "B", "datum-a", 10.0).unwrap();
        session.document.datum_plane_attachments.insert("datum-a".into(),
            DatumPlaneAttachment { parent_id: "datum-b".into(), offset_mm: 10.0, rotation_degrees: 0.0 });
        assert!(session.document.validate().is_err());
        assert!(session.document.resolved_datum_plane("datum-a").is_err());
    }

    #[test]
    fn attached_datum_plane_drives_occt_sketch_extrusion_and_parent_recompute() {
        let mut session = NativeModelingSession::new();
        session.create_datum_plane(DatumPlane {
            id: "datum-parent".into(), name: "父基准面".into(),
            origin: [0.0, 0.0, 0.0], u_axis: [1.0, 0.0, 0.0], v_axis: [0.0, 1.0, 0.0],
        }).unwrap();
        session.create_offset_datum_plane("datum-child", "子基准面", "datum-parent", 20.0).unwrap();
        let sketch = SketchDefinition {
            plane: SketchPlane::Datum("datum-child".into()),
            entities: vec![
                SketchEntity { id: "a".into(), geometry: SketchEntityGeometry::Line { start: [0.0, 0.0], end: [10.0, 0.0] } },
                SketchEntity { id: "b".into(), geometry: SketchEntityGeometry::Line { start: [10.0, 0.0], end: [10.0, 8.0] } },
                SketchEntity { id: "c".into(), geometry: SketchEntityGeometry::Line { start: [10.0, 8.0], end: [0.0, 8.0] } },
                SketchEntity { id: "d".into(), geometry: SketchEntityGeometry::Line { start: [0.0, 8.0], end: [0.0, 0.0] } },
            ],
            constraints: Vec::new(),
        };
        let first = session.create_sketch_extrusion(sketch, 12.0).unwrap();
        assert!((first.volume() - 960.0).abs() < 1.0e-6);
        assert!((first.bounding_box()[0].z - 20.0).abs() < 1.0e-6);

        session.update_datum_plane(DatumPlane {
            id: "datum-parent".into(), name: "父基准面".into(),
            origin: [0.0, 0.0, 10.0], u_axis: [1.0, 0.0, 0.0], v_axis: [0.0, 1.0, 0.0],
        }).unwrap();
        let moved = session.rebuild_current_solid().unwrap();
        assert!((moved.volume() - first.volume()).abs() < 1.0e-6);
        assert!((moved.bounding_box()[0].z - 30.0).abs() < 1.0e-6);
        assert!(session.undo().unwrap().unwrap().is_valid());
        assert!((session.rebuild_current_solid().unwrap().bounding_box()[0].z - 20.0).abs() < 1.0e-6);
        assert!(session.redo().unwrap().unwrap().is_valid());
        assert!((session.rebuild_current_solid().unwrap().bounding_box()[0].z - 30.0).abs() < 1.0e-6);
    }

    #[test]
    fn pocket_on_canonical_yz_plane_cuts_along_positive_normal() {
        let mut session = NativeModelingSession::new();
        let base = session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 80.0, height: 55.0, depth: 35.0,
        }).unwrap();
        let sketch = SketchDefinition {
            plane: SketchPlane::GlobalYz,
            entities: vec![
                SketchEntity { id: "a".into(), geometry: SketchEntityGeometry::Line { start: [10.0, 10.0], end: [30.0, 10.0] } },
                SketchEntity { id: "b".into(), geometry: SketchEntityGeometry::Line { start: [30.0, 10.0], end: [30.0, 25.0] } },
                SketchEntity { id: "c".into(), geometry: SketchEntityGeometry::Line { start: [30.0, 25.0], end: [10.0, 25.0] } },
                SketchEntity { id: "d".into(), geometry: SketchEntityGeometry::Line { start: [10.0, 25.0], end: [10.0, 10.0] } },
            ],
            constraints: Vec::new(),
        };
        let cut = session.create_pocket(sketch, 20.0).unwrap();
        assert!(cut.is_valid());
        assert!((cut.volume() - (base.volume() - 6_000.0)).abs() < 1.0e-5);
    }

    #[test]
    fn pocket_uses_placed_sketch_plane_and_occt_cut_direction() {
        let mut session = NativeModelingSession::new();
        let base = session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 80.0, height: 55.0, depth: 35.0,
        }).unwrap();
        let sketch = SketchDefinition {
            plane: SketchPlane::Placed {
                origin: [20.0, 15.0, 35.0],
                u_axis: [1.0, 0.0, 0.0],
                v_axis: [0.0, 1.0, 0.0],
            },
            entities: vec![
                SketchEntity { id: "a".into(), geometry: SketchEntityGeometry::Line { start: [0.0, 0.0], end: [20.0, 0.0] } },
                SketchEntity { id: "b".into(), geometry: SketchEntityGeometry::Line { start: [20.0, 0.0], end: [20.0, 20.0] } },
                SketchEntity { id: "c".into(), geometry: SketchEntityGeometry::Line { start: [20.0, 20.0], end: [0.0, 20.0] } },
                SketchEntity { id: "d".into(), geometry: SketchEntityGeometry::Line { start: [0.0, 20.0], end: [0.0, 0.0] } },
            ],
            constraints: Vec::new(),
        };
        let cut = session.create_pocket(sketch, 10.0).unwrap();
        assert!(cut.is_valid());
        assert!((cut.volume() - (base.volume() - 4_000.0)).abs() < 1.0e-5);
        assert!(cut.volume() < base.volume());
    }

    #[test]
    fn document_datum_plane_drives_sketch_extrusion_and_edit_history() {
        let mut session = NativeModelingSession::new();
        session.create_datum_plane(DatumPlane {
            id: "datum-oblique".into(),
            name: "斜基准面".into(),
            origin: [10.0, 20.0, 30.0],
            u_axis: [std::f64::consts::FRAC_1_SQRT_2, std::f64::consts::FRAC_1_SQRT_2, 0.0],
            v_axis: [0.0, 0.0, 1.0],
        }).unwrap();
        let sketch = SketchDefinition {
            plane: SketchPlane::Datum("datum-oblique".into()),
            entities: vec![
                SketchEntity { id: "a".into(), geometry: SketchEntityGeometry::Line { start: [0.0, 0.0], end: [10.0, 0.0] } },
                SketchEntity { id: "b".into(), geometry: SketchEntityGeometry::Line { start: [10.0, 0.0], end: [10.0, 8.0] } },
                SketchEntity { id: "c".into(), geometry: SketchEntityGeometry::Line { start: [10.0, 8.0], end: [0.0, 8.0] } },
                SketchEntity { id: "d".into(), geometry: SketchEntityGeometry::Line { start: [0.0, 8.0], end: [0.0, 0.0] } },
            ],
            constraints: Vec::new(),
        };
        let initial = session.create_sketch_extrusion(sketch, 12.0).unwrap();
        assert!((initial.volume() - 960.0).abs() < 1.0e-6);
        let tree_planes = session.datum_plane_tree_entries();
        assert_eq!(tree_planes.len(), 1);
        assert_eq!(tree_planes[0].referenced_sketches, vec![FeatureId::new(SKETCH_ID)]);
        assert!(session.delete_datum_plane("datum-oblique").is_err());
        let original_bounds = initial.bounding_box();

        session.update_datum_plane(DatumPlane {
            id: "datum-oblique".into(),
            name: "斜基准面".into(),
            origin: [100.0, 200.0, 300.0],
            u_axis: [std::f64::consts::FRAC_1_SQRT_2, std::f64::consts::FRAC_1_SQRT_2, 0.0],
            v_axis: [0.0, 0.0, 1.0],
        }).unwrap();
        let moved = session.rebuild_current_solid().unwrap();
        assert!((moved.volume() - initial.volume()).abs() < 1.0e-6);
        let moved_bounds = moved.bounding_box();
        assert!(moved_bounds[0].x > original_bounds[0].x + 50.0);
        assert!(moved_bounds[0].y > original_bounds[0].y + 100.0);
        assert!(session.document.features.values().any(|node| node.state == FeatureState::UpToDate));

        let undone = session.undo().unwrap().unwrap();
        assert!((undone.volume() - initial.volume()).abs() < 1.0e-6);
        let redone = session.redo().unwrap().unwrap();
        assert!((redone.volume() - moved.volume()).abs() < 1.0e-6);
        let json = session.document.to_json().unwrap();
        assert!(json.contains("datum-oblique"));
        let restored = CadDocument::from_json(&json).unwrap();
        assert!(restored.datum_planes.contains_key("datum-oblique"));
    }

    #[test]
    fn placed_sketch_extrusion_commits_to_feature_tree_and_roundtrips() {
        let inv_sqrt2 = std::f64::consts::FRAC_1_SQRT_2;
        let sketch = SketchDefinition {
            plane: super::super::sketch::SketchPlane::Placed {
                origin: [10.0, 20.0, 30.0],
                u_axis: [inv_sqrt2, inv_sqrt2, 0.0],
                v_axis: [0.0, 0.0, 1.0],
            },
            entities: vec![
                SketchEntity { id: "a".into(), geometry: SketchEntityGeometry::Line { start: [0.0, 0.0], end: [10.0, 0.0] } },
                SketchEntity { id: "b".into(), geometry: SketchEntityGeometry::Line { start: [10.0, 0.0], end: [10.0, 8.0] } },
                SketchEntity { id: "c".into(), geometry: SketchEntityGeometry::Line { start: [10.0, 8.0], end: [0.0, 8.0] } },
                SketchEntity { id: "d".into(), geometry: SketchEntityGeometry::Line { start: [0.0, 8.0], end: [0.0, 0.0] } },
            ],
            constraints: Vec::new(),
        };
        let mut session = NativeModelingSession::new();
        let solid = session.create_sketch_extrusion(sketch, 12.0).unwrap();
        assert!(solid.is_valid());
        assert!((solid.volume() - 960.0).abs() < 1.0e-6);
        assert_eq!(session.document.features.len(), 2);
        assert!(session.document.to_json().unwrap().contains("\"placed\""));

        let undone = session.undo().unwrap();
        assert!(undone.is_none());
        assert!(session.document.features.is_empty());
        let redone = session.redo().unwrap().unwrap();
        assert!((redone.volume() - 960.0).abs() < 1.0e-6);
        let json = session.document.to_json().unwrap();
        let restored_document = CadDocument::from_json(&json).unwrap();
        let restored = NativeModelingSession {
            document: restored_document,
            undo: Vec::new(),
            redo: Vec::new(),
            output_cache: std::cell::RefCell::new(super::super::evaluator::FeatureOutputCache::default()),
        };
        assert!((restored.rebuild_current_solid().unwrap().volume() - 960.0).abs() < 1.0e-6);
    }

    #[test]
    fn mixed_curve_profile_with_circular_hole_builds_exact_occt_solid() {
        let sketch = crate::cad::parse_profile_text(
            "L,0,0,100,0\nL,100,0,100,100\nL,100,100,0,100\nL,0,100,0,0\nC,50,50,10"
        ).unwrap();
        let mut session = NativeModelingSession::new();
        let solid = session.create_sketch_extrusion(sketch, 2.0).unwrap();
        let expected = (10_000.0 - std::f64::consts::PI * 100.0) * 2.0;
        assert!(solid.is_valid());
        assert!((solid.volume() - expected).abs() < 1.0e-5);
        let rebuilt = session.rebuild_current_solid().unwrap();
        assert!((rebuilt.volume() - expected).abs() < 1.0e-5);
    }

    #[test]
    fn arc_and_lines_build_exact_curved_profile() {
        let sketch = crate::cad::parse_profile_text(
            "L,0,0,40,0\nL,40,0,40,20\nA,20,20,20,0,180\nL,0,20,0,0"
        ).unwrap();
        let mut session = NativeModelingSession::new();
        let solid = session.create_sketch_extrusion(sketch, 1.0).unwrap();
        let expected_area = 800.0 + std::f64::consts::PI * 200.0;
        assert!(solid.is_valid());
        assert!((solid.volume() - expected_area).abs() < 1.0e-5);
    }

    #[test]
    fn multiple_holes_are_recognized_and_subtracted() {
        let sketch = crate::cad::parse_profile_text(
            "L,0,0,100,0\nL,100,0,100,100\nL,100,100,0,100\nL,0,100,0,0\nC,25,50,5\nC,75,50,10"
        ).unwrap();
        let mut session = NativeModelingSession::new();
        let solid = session.create_sketch_extrusion(sketch, 3.0).unwrap();
        let expected = (10_000.0 - std::f64::consts::PI * 25.0 - std::f64::consts::PI * 100.0) * 3.0;
        assert!(solid.is_valid());
        assert!((solid.volume() - expected).abs() < 1.0e-5);
    }

    #[test]
    fn multi_loop_profile_edit_undo_redo_and_json_rebuild_are_stable() {
        let first_sketch = crate::cad::parse_profile_text(
            "L,0,0,100,0\nL,100,0,100,100\nL,100,100,0,100\nL,0,100,0,0\nC,50,50,10"
        ).unwrap();
        let second_sketch = crate::cad::parse_profile_text(
            "L,0,0,100,0\nL,100,0,100,100\nL,100,100,0,100\nL,0,100,0,0\nC,25,50,5\nC,75,50,10"
        ).unwrap();
        let mut session = NativeModelingSession::new();
        let first = session.create_sketch_extrusion(first_sketch, 4.0).unwrap();
        let second = session.edit_sketch_extrusion(second_sketch, 4.0).unwrap();
        assert!(second.volume() < first.volume());
        let undone = session.undo().unwrap().unwrap();
        assert!((undone.volume() - first.volume()).abs() < 1.0e-5);
        let redone = session.redo().unwrap().unwrap();
        assert!((redone.volume() - second.volume()).abs() < 1.0e-5);
        let json = session.document.to_json().unwrap();
        let document = CadDocument::from_json(&json).unwrap();
        let restored = NativeModelingSession { document, undo: Vec::new(), redo: Vec::new(), output_cache: std::cell::RefCell::new(super::super::evaluator::FeatureOutputCache::default()), };
        let rebuilt = restored.rebuild_current_solid().unwrap();
        assert!((rebuilt.volume() - second.volume()).abs() < 1.0e-5);
        assert!(restored.current_profile_text().unwrap().contains("C,"));
    }

    #[test]
    fn profile_edit_recompute_undo_redo_is_transactional() {
        let mut session = NativeModelingSession::new();
        let first = vec![[0.0, 0.0], [30.0, 0.0], [30.0, 20.0], [0.0, 20.0]];
        let second = vec![[0.0, 0.0], [40.0, 0.0], [40.0, 10.0], [15.0, 10.0], [15.0, 30.0], [0.0, 30.0]];
        let original = session.create_profile_extrusion(first, 10.0).unwrap();
        let edited = session.edit_profile_extrusion(second, 5.0).unwrap();
        assert!((original.volume() - 6_000.0).abs() < 1.0e-6);
        assert!((edited.volume() - 3_500.0).abs() < 1.0e-6);
        let undone = session.undo().unwrap().unwrap();
        assert!((undone.volume() - original.volume()).abs() < 1.0e-6);
        let redone = session.redo().unwrap().unwrap();
        assert!((redone.volume() - edited.volume()).abs() < 1.0e-6);
    }

    #[test]
    fn failed_profile_edit_keeps_accepted_document_and_history() {
        let mut session = NativeModelingSession::new();
        session.create_profile_extrusion(
            vec![[0.0, 0.0], [20.0, 0.0], [20.0, 20.0], [0.0, 20.0]], 10.0
        ).unwrap();
        let before = session.document.clone();
        let bad = vec![[0.0, 0.0], [20.0, 20.0], [0.0, 20.0], [20.0, 0.0]];
        assert!(session.edit_profile_extrusion(bad, 10.0).is_err());
        assert_eq!(session.document, before);
        assert!(session.can_undo());
        assert!(!session.can_redo());
    }

    #[test]
    fn profile_extrusion_rejects_self_intersection_without_mutation() {
        let mut session = NativeModelingSession::new();
        let before = session.document.clone();
        let bow_tie = vec![[0.0, 0.0], [20.0, 20.0], [0.0, 20.0], [20.0, 0.0]];
        assert!(session.create_profile_extrusion(bow_tie, 10.0).is_err());
        assert_eq!(session.document, before);
        assert!(!session.can_undo());
    }

    #[test]
    fn profile_document_roundtrip_and_step_export_use_general_loop() {
        let mut session = NativeModelingSession::new();
        let points = vec![[0.0, 0.0], [30.0, 0.0], [30.0, 10.0], [10.0, 10.0], [10.0, 25.0], [0.0, 25.0]];
        let solid = session.create_profile_extrusion(points, 8.0).unwrap();
        let json = session.document.to_json().unwrap();
        let document = CadDocument::from_json(&json).unwrap();
        let restored = NativeModelingSession { document, undo: Vec::new(), redo: Vec::new(), output_cache: std::cell::RefCell::new(super::super::evaluator::FeatureOutputCache::default()), };
        let rebuilt = restored.rebuild_current_solid().unwrap();
        assert!((rebuilt.volume() - solid.volume()).abs() < 1.0e-6);
        let path = std::env::temp_dir().join(format!("rai-profile-{}.step", std::process::id()));
        restored.export_step(&path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.starts_with(b"ISO-10303-21"));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn dimension_edit_recompute_undo_and_redo_restore_exact_geometry() {
        let mut session = NativeModelingSession::new();
        let first = RectExtrudeParameters { width: 80.0, height: 55.0, depth: 35.0 };
        let second = RectExtrudeParameters { width: 100.0, height: 60.0, depth: 20.0 };
        let original = session.create_rectangle_extrusion(first).unwrap();
        let edited = session.edit_dimensions(second).unwrap();
        assert!((edited.volume() - 120_000.0).abs() < 1.0e-6);
        let undone = session.undo().unwrap().unwrap();
        assert!((undone.volume() - original.volume()).abs() < 1.0e-6);
        let redone = session.redo().unwrap().unwrap();
        assert!((redone.volume() - edited.volume()).abs() < 1.0e-6);
    }

    #[test]
    fn failed_parameter_edit_does_not_mutate_document_or_history() {
        let mut session = NativeModelingSession::new();
        let initial = RectExtrudeParameters::default();
        session.create_rectangle_extrusion(initial).unwrap();
        let before = session.document.clone();
        let invalid = RectExtrudeParameters { width: f64::NAN, ..initial };
        assert!(session.edit_dimensions(invalid).is_err());
        assert_eq!(session.document, before);
        assert!(session.can_undo());
        assert!(!session.can_redo());
    }

    #[test]
    fn native_document_json_roundtrip_rebuilds_the_same_parameters() {
        let mut session = NativeModelingSession::new();
        let parameters = RectExtrudeParameters { width: 123.0, height: 45.0, depth: 67.0 };
        session.create_rectangle_extrusion(parameters).unwrap();
        let json = session.document.to_json().unwrap();
        let document = CadDocument::from_json(&json).unwrap();
        let restored = NativeModelingSession { document, undo: Vec::new(), redo: Vec::new(), output_cache: std::cell::RefCell::new(super::super::evaluator::FeatureOutputCache::default()), };
        assert_eq!(restored.current_parameters().unwrap(), parameters);
        assert!((restored.rebuild_current_solid().unwrap().volume() - 370_845.0).abs() < 1.0e-6);
    }

    #[test]
    fn native_step_export_writes_a_real_step_exchange_file() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let path = std::env::temp_dir().join(format!("rai-native-{}.step", std::process::id()));
        session.export_step(&path).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.starts_with(b"ISO-10303-21"));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn undoing_first_feature_returns_empty_document_and_redo_restores_it() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        assert!(session.undo().unwrap().is_none());
        assert!(session.document.features.is_empty());
        assert!(session.redo().unwrap().is_some());
    }

    #[test]
    fn failed_undo_rebuild_preserves_document_and_history() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let current = session.document.clone();
        let mut invalid_snapshot = CadDocument::new("broken", "broken", CadLengthUnit::Millimeter);
        invalid_snapshot.schema_version = u32::MAX;
        session.undo.push(invalid_snapshot);
        let history_len = session.undo.len();
        assert!(session.undo().is_err());
        assert_eq!(session.document, current);
        assert_eq!(session.undo.len(), history_len);
        assert!(session.can_undo());
    }

    #[test]
    fn failed_redo_rebuild_preserves_document_and_history() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let current = session.document.clone();
        let mut invalid_snapshot = CadDocument::new("broken", "broken", CadLengthUnit::Millimeter);
        invalid_snapshot.schema_version = u32::MAX;
        session.redo.push(invalid_snapshot);
        let history_len = session.redo.len();
        assert!(session.redo().is_err());
        assert_eq!(session.document, current);
        assert_eq!(session.redo.len(), history_len);
        assert!(session.can_redo());
    }

    #[test]
    fn native_face_selection_captures_references_and_rejects_stale_indices() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        assert_eq!(session.current_face_count().unwrap(), 6);
        let references = session.capture_current_face_references(&[0, 2]).unwrap();
        assert_eq!(references.len(), 2);
        assert!(references.iter().all(|reference| {
            reference.source_feature == FeatureId::new(EXTRUDE_ID)
                && reference.kind == TopologyReferenceKind::Face
                && reference.persistent_name.starts_with("rai-face-v1:")
        }));
        assert_ne!(references[0].persistent_name, references[1].persistent_name);
        assert!(session.capture_current_face_references(&[1, 1]).is_err());
        assert!(session.capture_current_face_references(&[6]).is_err());
        assert!(session.capture_current_face_references(&[]).is_err());
        assert_eq!(session.document.features.len(), 2);
    }

    #[test]
    fn native_edge_selection_captures_persistent_references_and_rejects_stale_indices() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();

        assert_eq!(session.current_edge_count().unwrap(), 12);
        let references = session.capture_current_edge_references(&[0, 3]).unwrap();
        assert_eq!(references.len(), 2);
        assert!(references.iter().all(|reference| {
            reference.source_feature == FeatureId::new(EXTRUDE_ID)
                && reference.kind == TopologyReferenceKind::Edge
                && reference.persistent_name.starts_with("rai-edge-v1:")
        }));
        assert_ne!(references[0].persistent_name, references[1].persistent_name);

        assert!(session.capture_current_edge_references(&[1, 1]).is_err());
        assert!(session.capture_current_edge_references(&[12]).is_err());
        assert!(session.capture_current_edge_references(&[]).is_err());
        assert_eq!(session.document.features.len(), 2);
    }

    #[test]
    fn native_fillet_and_chamfer_append_transactionally_and_rebuild_history() {
        let mut session = NativeModelingSession::new();
        let base = session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let rounded = session.create_fillet(&[0], 2.0).unwrap();
        assert!(rounded.is_valid());
        assert_eq!(session.document.bodies[&BodyId::new(BODY_ID)].tip.as_ref().unwrap().0, FILLET_ID);
        assert!(rounded.volume() < base.volume());
        let chamfered = session.create_chamfer(&[0], 1.0).unwrap();
        assert!(chamfered.is_valid());
        assert_eq!(session.document.bodies[&BodyId::new(BODY_ID)].tip.as_ref().unwrap().0, CHAMFER_ID);
        assert!(chamfered.volume() < rounded.volume());

        let json = session.document.to_json().unwrap();
        let restored = NativeModelingSession {
            document: CadDocument::from_json(&json).unwrap(),
            undo: Vec::new(),
            redo: Vec::new(), output_cache: std::cell::RefCell::new(super::super::evaluator::FeatureOutputCache::default()),
        };
        let rebuilt = restored.rebuild_current_solid().unwrap();
        assert!((rebuilt.volume() - chamfered.volume()).abs() < 1.0e-5);

        let undone = session.undo().unwrap().unwrap();
        assert!((undone.volume() - rounded.volume()).abs() < 1.0e-5);
        let redone = session.redo().unwrap().unwrap();
        assert!((redone.volume() - chamfered.volume()).abs() < 1.0e-5);
    }

    #[test]
    fn native_fillet_chamfer_chain_roundtrips_rai_and_exports_step() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        session.create_fillet(&[0], 2.0).unwrap();
        let final_solid = session.create_chamfer(&[0], 1.0).unwrap();

        let rai_path = std::env::temp_dir().join(format!("rai-modifiers-{}.rai", std::process::id()));
        let step_path = std::env::temp_dir().join(format!("rai-modifiers-{}.step", std::process::id()));
        session.save(&rai_path).unwrap();

        let (opened, opened_solid, parameters) = NativeModelingSession::open(&rai_path).unwrap();
        assert_eq!(parameters, RectExtrudeParameters::default());
        assert!(opened.document.features.contains_key(&FeatureId::new(FILLET_ID)));
        assert!(opened.document.features.contains_key(&FeatureId::new(CHAMFER_ID)));
        assert!((opened_solid.volume() - final_solid.volume()).abs() < 1.0e-5);

        opened.export_step(&step_path).unwrap();
        let step_bytes = std::fs::read(&step_path).unwrap();
        assert!(step_bytes.starts_with(b"ISO-10303-21"));

        std::fs::remove_file(rai_path).unwrap();
        std::fs::remove_file(step_path).unwrap();
    }

    #[test]
    fn native_modifier_feature_ids_allow_repeated_fillet_and_chamfer() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        session.create_fillet(&[0], 2.0).unwrap();
        assert_eq!(session.next_modifier_feature_id(FILLET_ID).0, "fillet-main-2");
        session.create_chamfer(&[0], 1.0).unwrap();
        assert_eq!(session.next_modifier_feature_id(CHAMFER_ID).0, "chamfer-main-2");
        assert_eq!(session.document.bodies[&BodyId::new(BODY_ID)].tip.as_ref().unwrap().0, CHAMFER_ID);
        assert_eq!(session.document.features.len(), 4);
        session.validate_supported_document().unwrap();
    }

    #[test]
    fn validator_accepts_serial_same_kind_modifiers_and_rejects_branches() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        session.create_fillet(&[0], 2.0).unwrap();

        let first = session.document.features[&FeatureId::new(FILLET_ID)].clone();
        let FeatureDefinition::Fillet { radius, mut edges, .. } = first.definition else {
            panic!("expected first Fillet feature");
        };
        for reference in &mut edges {
            reference.source_feature = first.id.clone();
        }
        let second_id = FeatureId::new("fillet-main-2");
        session.document.features.insert(second_id.clone(), FeatureNode {
            id: second_id.clone(),
            body: first.body.clone(),
            name: "第二个圆角".into(),
            definition: FeatureDefinition::Fillet {
                source: first.id.clone(),
                radius: radius.clone(),
                edges: edges.clone(),
            },
            suppressed: false,
            state: FeatureState::UpToDate,
            last_error: None,
        });
        session.document.bodies.get_mut(&BodyId::new(BODY_ID)).unwrap().tip = Some(second_id);
        session.validate_supported_document().unwrap();

        let branch_id = FeatureId::new("fillet-branch");
        session.document.features.insert(branch_id.clone(), FeatureNode {
            id: branch_id.clone(),
            body: first.body,
            name: "非法分支圆角".into(),
            definition: FeatureDefinition::Fillet {
                source: first.id,
                radius,
                edges,
            },
            suppressed: false,
            state: FeatureState::UpToDate,
            last_error: None,
        });
        assert!(session.validate_supported_document().is_err());
    }

    #[test]
    fn modifier_commands_validate_captured_reference_source_and_duplicates() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let references = session.capture_current_edge_references(&[0, 1]).unwrap();
        let rounded = session.create_fillet_from_references(&references, 1.5).unwrap();
        assert!(rounded.is_valid());

        let chamfer_references = session.capture_current_edge_references(&[0]).unwrap();
        let chamfered = session.create_chamfer_from_references(&chamfer_references, 0.75).unwrap();
        assert!(chamfered.is_valid());

        let before = session.document.clone();
        let mut wrong_source = session.capture_current_edge_references(&[0]).unwrap();
        wrong_source[0].source_feature = FeatureId::new("not-the-current-tip");
        assert!(session.create_fillet_from_references(&wrong_source, 1.0).is_err());
        assert_eq!(session.document, before);

        let mut duplicate = session.capture_current_edge_references(&[0]).unwrap();
        duplicate.push(duplicate[0].clone());
        assert!(session.create_fillet_from_references(&duplicate, 1.0).is_err());
        assert_eq!(session.document, before);
    }

    #[test]
    fn native_fillet_rejects_invalid_selection_and_rolls_back() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let before = session.document.clone();
        assert!(session.create_fillet(&[999], 2.0).is_err());
        assert!(session.create_fillet(&[0], f64::NAN).is_err());
        assert_eq!(session.document, before);
        assert!(!session.can_undo() || session.undo.len() == 1);
    }

    #[test]
    fn terminal_modifier_suppression_and_restore_are_transactional_and_keep_history() {
        let mut session = NativeModelingSession::new();
        let base = session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let edges = session.capture_current_edge_references(&[0]).unwrap();
        let rounded = session.create_fillet_from_references(&edges, 1.0).unwrap();
        let feature_id = FeatureId::new(FILLET_ID);
        let suppressed_solid = session.set_terminal_feature_suppressed(true).unwrap();
        assert!(suppressed_solid.is_valid());
        assert!((suppressed_solid.volume() - base.volume()).abs() < 1.0e-6);
        assert!(session.document.features.contains_key(&feature_id));
        assert!(session.document.features[&feature_id].suppressed);
        assert_eq!(session.document.bodies[&BodyId::new(BODY_ID)].tip.as_ref(), Some(&FeatureId::new(EXTRUDE_ID)));
        let graph = session.feature_dependency_graph().unwrap();
        assert!(graph.iter().any(|entry| entry.id == feature_id && entry.is_suppressed));
        let json = session.document.to_json().unwrap();
        let persisted = NativeModelingSession {
            document: CadDocument::from_json(&json).unwrap(),
            undo: Vec::new(),
            redo: Vec::new(), output_cache: std::cell::RefCell::new(super::super::evaluator::FeatureOutputCache::default()),
        };
        let persisted_solid = persisted.rebuild_current_solid().unwrap();
        assert!((persisted_solid.volume() - base.volume()).abs() < 1.0e-6);
        let restored = session.set_terminal_feature_suppressed(false).unwrap();
        assert!(restored.is_valid());
        assert!((restored.volume() - rounded.volume()).abs() < 1.0e-6);
        assert!(!session.document.features[&feature_id].suppressed);
        assert_eq!(session.document.bodies[&BodyId::new(BODY_ID)].tip.as_ref(), Some(&feature_id));
        assert!(session.undo().unwrap().unwrap().is_valid());
        assert!(session.document.features[&feature_id].suppressed);
        assert!(session.redo().unwrap().unwrap().is_valid());
        assert!(!session.document.features[&feature_id].suppressed);
    }

    #[test]
    fn intermediate_feature_suppression_keeps_downstream_hole_and_body_tip() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        session.create_fillet(&[0], 1.0).unwrap();
        let fillet_id = FeatureId::new(FILLET_ID);
        let hole = session.create_hole_on_body(
            &BodyId::new(BODY_ID), [0.0, 0.0], 4.0, 5.0, PocketExtent::Blind,
        ).unwrap();
        let hole_id = session.document.bodies[&BodyId::new(BODY_ID)].tip.clone().unwrap();
        let filleted_hole_volume = hole.volume();

        let suppressed = session.set_feature_suppressed(&fillet_id, true).unwrap();
        let suppressed_hole = &suppressed[&BodyId::new(BODY_ID)];
        assert!(suppressed_hole.is_valid());
        assert!(suppressed_hole.volume() > 0.0);
        assert!(suppressed_hole.volume() > filleted_hole_volume);
        assert_eq!(session.document.bodies[&BodyId::new(BODY_ID)].tip.as_ref(), Some(&hole_id));
        assert!(session.document.features[&fillet_id].suppressed);
        assert!(!session.document.features[&hole_id].suppressed);
        // The suppression bit participates in dependency fingerprints: the
        // downstream Hole must not reuse its pre-suppression OCCT output.
        assert!(session.recompute_cache_stats().misses >= 1);

        let restored = session.set_feature_suppressed(&fillet_id, false).unwrap();
        assert!(restored[&BodyId::new(BODY_ID)].is_valid());
        assert!(restored[&BodyId::new(BODY_ID)].volume() < suppressed_hole.volume());
        assert!(session.recompute_cache_stats().misses >= 2);
        assert_eq!(session.document.bodies[&BodyId::new(BODY_ID)].tip.as_ref(), Some(&hole_id));
        assert!(!session.document.features[&fillet_id].suppressed);
    }

    #[test]
    fn intermediate_modifier_edit_recomputes_downstream_chain_transactionally() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        session.create_fillet(&[0], 2.0).unwrap();
        let final_solid = session.create_chamfer(&[0], 1.0).unwrap();
        let edited = session.edit_modifier_parameter(&FeatureId::new(FILLET_ID), 2.0).unwrap();
        assert!(edited.is_valid());
        assert!((edited.volume() - final_solid.volume()).abs() < 1.0e-5);
        assert_eq!(session.document.bodies[&BodyId::new(BODY_ID)].tip.as_ref().unwrap().0, CHAMFER_ID);
        assert_eq!(session.document.features[&FeatureId::new(FILLET_ID)].state, FeatureState::UpToDate);
        assert_eq!(session.document.features[&FeatureId::new(CHAMFER_ID)].state, FeatureState::UpToDate);
        assert!(session.can_undo());
        let undone = session.undo().unwrap().unwrap();
        assert!((undone.volume() - final_solid.volume()).abs() < 1.0e-5);
        let redone = session.redo().unwrap().unwrap();
        assert!((redone.volume() - edited.volume()).abs() < 1.0e-5);
    }

    #[test]
    fn intermediate_modifier_edit_rolls_back_when_downstream_reference_is_stale() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        session.create_fillet(&[0], 2.0).unwrap();
        session.create_chamfer(&[0], 1.0).unwrap();
        let chamfer_id = FeatureId::new(CHAMFER_ID);
        let FeatureDefinition::Chamfer { edges, .. } = &mut session.document.features.get_mut(&chamfer_id).unwrap().definition else {
            panic!("expected Chamfer");
        };
        edges[0].persistent_name = "rai-edge-v1:not-valid-json".into();
        let before = session.document.to_json().unwrap();
        let result = session.edit_modifier_parameter(&FeatureId::new(FILLET_ID), 2.5);
        assert!(result.is_err());
        assert_eq!(session.document.to_json().unwrap(), before);
    }

    #[test]
    fn terminal_modifier_parameter_edit_and_delete_are_transactional() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let edges = session.capture_current_edge_references(&[0]).unwrap();
        session.create_fillet_from_references(&edges, 1.0).unwrap();

        let (feature_id, is_fillet, value) = session.current_terminal_modifier().unwrap().unwrap();
        assert!(is_fillet);
        assert_eq!(value, 1.0);
        let updated = session.edit_terminal_modifier_parameter(1.5).unwrap();
        assert!(updated.is_valid());
        let (updated_id, updated_is_fillet, updated_value) =
            session.current_terminal_modifier().unwrap().unwrap();
        assert_eq!(updated_id, feature_id);
        assert!(updated_is_fillet);
        assert_eq!(updated_value, 1.5);
        assert_eq!(session.document.features[&feature_id].state, FeatureState::UpToDate);
        assert_eq!(session.document.features[&feature_id].last_error, None);

        let before_invalid_edit = session.document.clone();
        assert!(session.edit_terminal_modifier_parameter(f64::NAN).is_err());
        assert_eq!(session.document, before_invalid_edit);

        let base_tip = FeatureId::new(EXTRUDE_ID);
        let restored = session.delete_terminal_modifier().unwrap();
        assert!(restored.is_valid());
        assert_eq!(session.document.bodies[&BodyId::new(BODY_ID)].tip.as_ref(), Some(&base_tip));
        assert!(!session.document.features.contains_key(&feature_id));
        assert!(session.undo().unwrap().unwrap().is_valid());
        assert!(session.document.features.contains_key(&feature_id));
        assert!(session.redo().unwrap().unwrap().is_valid());
        assert!(!session.document.features.contains_key(&feature_id));
    }


    #[test]
    fn sketch_boolean_feature_is_transactional_and_undoable_for_all_operations() {
        use super::super::feature::BooleanOperation;

        for (operation, expected_volume) in [
            (BooleanOperation::Union, 156_000.0),
            (BooleanOperation::Cut, 152_000.0),
            (BooleanOperation::Common, 2_000.0),
        ] {
            let mut session = NativeModelingSession::new();
            session.create_rectangle_extrusion(RectExtrudeParameters {
                width: 80.0, height: 55.0, depth: 35.0,
            }).unwrap();
            let tool = polygon_sketch(&vec![
                [70.0, 10.0], [90.0, 10.0], [90.0, 20.0], [70.0, 20.0],
            ]).unwrap();
            let result = session.create_boolean_from_sketch(tool, 20.0, operation).unwrap();
            assert!(result.is_valid());
            assert!((result.volume() - expected_volume).abs() < 1.0e-5,
                "{operation:?} volume mismatch: {}", result.volume());
            assert_eq!(session.document.bodies.len(), 2);
            assert_eq!(session.document.features[&FeatureId::new("boolean-main")].state, FeatureState::UpToDate);
            assert!(session.can_undo());

            let undone = session.undo().unwrap().unwrap();
            assert!((undone.volume() - 154_000.0).abs() < 1.0e-5);
            assert_eq!(session.document.bodies.len(), 1);
            let redone = session.redo().unwrap().unwrap();
            assert!((redone.volume() - expected_volume).abs() < 1.0e-5);
        }
    }

    #[test]
    fn deleting_terminal_pocket_removes_owned_sketch_and_restores_extrude_transactionally() {
        let mut session = NativeModelingSession::new();
        let base = session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 80.0, height: 55.0, depth: 35.0,
        }).unwrap();
        let pocket_sketch = polygon_sketch(&vec![
            [20.0, 15.0], [40.0, 15.0], [40.0, 35.0], [20.0, 35.0],
        ]).unwrap();
        let cut = session.create_pocket(pocket_sketch, 10.0).unwrap();
        assert!(cut.is_valid());
        assert!(cut.volume() < base.volume());
        assert_eq!(session.document.features.len(), 4);

        let restored = session.delete_terminal_feature().unwrap();
        assert!((restored.volume() - base.volume()).abs() < 1.0e-6);
        assert_eq!(session.document.features.len(), 2);
        assert!(session.document.features.contains_key(&FeatureId::new(EXTRUDE_ID)));
        assert!(!session.document.features.contains_key(&FeatureId::new(POCKET_ID)));
        assert!(!session.document.features.contains_key(&FeatureId::new(POCKET_SKETCH_ID)));
        assert_eq!(
            session.document.bodies[&BodyId::new(BODY_ID)].tip.as_ref(),
            Some(&FeatureId::new(EXTRUDE_ID))
        );

        let undo_solid = session.undo().unwrap().unwrap();
        assert!((undo_solid.volume() - cut.volume()).abs() < 1.0e-6);
        assert!(session.document.features.contains_key(&FeatureId::new(POCKET_ID)));
        let redo_solid = session.redo().unwrap().unwrap();
        assert!((redo_solid.volume() - base.volume()).abs() < 1.0e-6);
        assert!(!session.document.features.contains_key(&FeatureId::new(POCKET_SKETCH_ID)));
    }

    #[test]
    fn terminal_feature_delete_refuses_base_features_and_rolls_back() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let before = session.document.clone();
        assert!(session.delete_terminal_feature().is_err());
        assert_eq!(session.document, before);
    }

    #[test]
    fn terminal_chamfer_parameter_can_be_edited_without_recapturing_edges() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let edges = session.capture_current_edge_references(&[0]).unwrap();
        session.create_chamfer_from_references(&edges, 0.75).unwrap();
        let (feature_id, is_fillet, value) = session.current_terminal_modifier().unwrap().unwrap();
        assert!(!is_fillet);
        assert_eq!(value, 0.75);
        let solid = session.edit_terminal_modifier_parameter(1.25).unwrap();
        assert!(solid.is_valid());
        let (updated_id, updated_is_fillet, updated_value) =
            session.current_terminal_modifier().unwrap().unwrap();
        assert_eq!(updated_id, feature_id);
        assert!(!updated_is_fillet);
        assert_eq!(updated_value, 1.25);
    }

    #[test]
    fn datum_plane_revolve_axis_is_persisted_in_sketch_local_coordinates() {
        let mut session = NativeModelingSession::new();
        session.create_datum_plane(DatumPlane {
            id: "revolve-parent".into(), name: "Revolve Parent".into(),
            origin: [0.0; 3], u_axis: [1.0, 0.0, 0.0], v_axis: [0.0, 1.0, 0.0],
        }).unwrap();
        session.create_offset_datum_plane("revolve-child", "Revolve Child", "revolve-parent", 0.0).unwrap();
        let mut sketch = crate::cad::parse_profile_text(
            "L,10,0,30,0\nL,30,0,30,20\nL,30,20,10,20\nL,10,20,10,0"
        ).unwrap();
        sketch.plane = SketchPlane::Datum("revolve-child".into());
        let first = session.create_revolve_on_sketch_axis(sketch, [0.0, 0.0], [0.0, 1.0], 360.0).unwrap();
        let first_bounds = first.bounding_box();
        assert!(matches!(
            &session.document.features[&FeatureId::new(REVOLVE_ID)].definition,
            FeatureDefinition::Revolve { axis: AxisReference { sketch_local: Some(_), .. }, .. }
        ));
        session.update_offset_datum_plane("revolve-child", 25.0).unwrap();
        let moved = session.current_solid().unwrap();
        let moved_bounds = moved.bounding_box();
        assert!((moved.volume() - first.volume()).abs() < 1.0e-6);
        assert!((moved_bounds[0].z - first_bounds[0].z - 25.0).abs() < 1.0e-6);
        session.undo().unwrap();
        let restored = session.current_solid().unwrap();
        assert!((restored.bounding_box()[0].z - first_bounds[0].z).abs() < 1.0e-6);
    }

    #[test]
    fn datum_plane_rename_is_transactional_and_preserves_frame() {
        let mut session = NativeModelingSession::new();
        session.create_datum_plane(DatumPlane {
            id: "rename-plane".into(), name: "Before".into(),
            origin: [1.0, 2.0, 3.0], u_axis: [1.0, 0.0, 0.0], v_axis: [0.0, 1.0, 0.0],
        }).unwrap();
        session.rename_datum_plane("rename-plane", "After").unwrap();
        let renamed = session.document.datum_planes.get("rename-plane").unwrap();
        assert_eq!(renamed.name, "After");
        assert_eq!(renamed.origin, [1.0, 2.0, 3.0]);
        assert!(session.rename_datum_plane("rename-plane", "  ").is_err());
        session.undo().unwrap();
        assert_eq!(session.document.datum_planes["rename-plane"].name, "Before");
    }


    #[test]
    fn independent_bodies_recompute_as_separate_occt_solids_and_roundtrip() {
        let mut session = NativeModelingSession::new();
        let first = session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 20.0, height: 10.0, depth: 5.0,
        }).unwrap();
        let first_id = BodyId::new(BODY_ID);
        let second = session.create_body_rectangle_extrusion(
            "body-bracket", "支架",
            RectExtrudeParameters { width: 8.0, height: 6.0, depth: 12.0 },
        ).unwrap();
        assert!(first.is_valid() && second.is_valid());
        assert!((first.volume() - 1_000.0).abs() < 1.0e-6);
        assert!((second.volume() - 576.0).abs() < 1.0e-6);
        let bodies = session.current_body_solids().unwrap();
        assert_eq!(bodies.len(), 2);
        assert!(bodies[&first_id].is_valid());
        assert!(bodies[&BodyId::new("body-bracket")].is_valid());
        assert_eq!(session.body_tree_entries().len(), 2);
        assert_eq!(session.feature_tree_snapshot_for_body(&BodyId::new("body-bracket")).unwrap().entries.len(), 2);
        assert!(session.current_solid().is_err(), "legacy single-solid API must not silently fuse Bodies");
        let json = session.document.to_json().unwrap();
        let reopened = CadDocument::from_json(&json).unwrap();
        let mut cache = super::super::evaluator::FeatureOutputCache::default();
        let rebuilt = super::super::evaluator::recompute_document_bodies_with_cache(&reopened, &mut cache).unwrap();
        assert_eq!(rebuilt.len(), 2);
        assert!((rebuilt[&first_id].volume() - 1_000.0).abs() < 1.0e-6);
        assert!((rebuilt[&BodyId::new("body-bracket")].volume() - 576.0).abs() < 1.0e-6);
    }

    #[test]
    fn native_hole_feature_updates_body_tip_and_undo_restores_solid() {
        let mut session = NativeModelingSession::new();
        let original = session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 20.0, height: 20.0, depth: 10.0,
        }).unwrap();
        let original_volume = original.volume();
        let body = BodyId::new(BODY_ID);
        let drilled = session.create_hole_on_body(
            &body, [10.0, 10.0], 6.0, 4.0, PocketExtent::Blind,
        ).unwrap();
        assert!(drilled.is_valid());
        assert!(drilled.volume() < original_volume);
        let tip = session.document.bodies[&body].tip.clone().unwrap();
        assert!(matches!(
            session.document.features[&tip].definition,
            FeatureDefinition::Hole { .. }
        ));
        assert!(session.undo_bodies().unwrap().is_some());
        let restored = session.current_body_solid(&body).unwrap();
        assert!((restored.volume() - original_volume).abs() < 1.0e-6);
    }

    #[test]
    fn placed_plane_hole_api_creates_native_side_bore_and_undoes() {
        let mut session = NativeModelingSession::new();
        let original = session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 20.0, height: 20.0, depth: 20.0,
        }).unwrap();
        let original_volume = original.volume();
        let body = BodyId::new(BODY_ID);
        let result = session.create_hole_on_body_on_plane(
            &body,
            SketchPlane::Placed {
                origin: [20.0, 0.0, 0.0],
                u_axis: [0.0, 1.0, 0.0],
                v_axis: [0.0, 0.0, 1.0],
            },
            [10.0, 10.0],
            6.0,
            5.0,
            PocketExtent::Blind,
        ).unwrap();
        assert!(result.is_valid());
        let expected_removed = std::f64::consts::PI * 3.0_f64.powi(2) * 5.0;
        assert!((original_volume - result.volume() - expected_removed).abs() < 1.0e-3);
        let tip = session.document.bodies[&body].tip.clone().unwrap();
        assert!(matches!(
            &session.document.features[&tip].definition,
            FeatureDefinition::Hole { plane: SketchPlane::Placed { .. }, .. }
        ));
        assert!(session.undo_bodies().unwrap().is_some());
        assert!((session.current_body_solid(&body).unwrap().volume() - original_volume).abs() < 1.0e-6);
    }

    #[test]
    fn body_scoped_modifier_keeps_other_body_geometry_and_history_independent() {
        let mut session = NativeModelingSession::new();
        let first = session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 20.0, height: 10.0, depth: 5.0,
        }).unwrap();
        let first_id = BodyId::new(BODY_ID);
        let second_id = BodyId::new("body-scoped-modifier");
        let second = session.create_body_rectangle_extrusion(
            second_id.0.clone(), "第二零件",
            RectExtrudeParameters { width: 12.0, height: 8.0, depth: 6.0 },
        ).unwrap();
        let first_volume = first.volume();
        let second_volume = second.volume();
        let edges = session.capture_body_edge_references(&second_id, &[0]).unwrap();
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].source_feature, session.document.bodies[&second_id].tip.clone().unwrap());
        let modified = session.create_fillet_on_body(&second_id, &edges, 1.0).unwrap();
        assert!(modified.is_valid());
        assert!(modified.volume() < second_volume);
        let solids = session.current_body_solids().unwrap();
        assert_eq!(solids.len(), 2);
        assert!((solids[&first_id].volume() - first_volume).abs() < 1.0e-6);
        assert!((solids[&second_id].volume() - modified.volume()).abs() < 1.0e-6);
        assert_eq!(session.document.features[&session.document.bodies[&first_id].tip.clone().unwrap()].body, first_id);
        assert_eq!(session.document.features[&session.document.bodies[&second_id].tip.clone().unwrap()].body, second_id);
        assert!(session.undo_bodies().unwrap().is_some());
        let undone = session.current_body_solids().unwrap();
        assert!((undone[&second_id].volume() - second_volume).abs() < 1.0e-6);
        assert!((undone[&first_id].volume() - first_volume).abs() < 1.0e-6);
    }

    #[test]
    fn body_profile_extrusion_and_boolean_between_bodies_use_independent_occt_outputs() {
        let mut session = NativeModelingSession::new();
        let base = session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 20.0, height: 10.0, depth: 5.0,
        }).unwrap();
        let target_id = BodyId::new(BODY_ID);
        let tool_id = BodyId::new("polygon-tool-body");
        let tool = session.create_body_profile_extrusion(
            tool_id.0.clone(), "多边形工具",
            vec![[0.0, 0.0], [8.0, 0.0], [6.0, 6.0], [0.0, 6.0]], 4.0,
        ).unwrap();
        assert!(tool.is_valid());
        assert!(tool.volume() > 0.0);
        assert_eq!(session.body_tree_entries().len(), 2);
        let tool_tip = session.document.bodies[&tool_id].tip.clone();
        let result = session.boolean_bodies(
            &target_id, &tool_id, super::super::feature::BooleanOperation::Cut,
        ).unwrap();
        assert!(result.is_valid());
        assert!(result.volume() < base.volume());
        assert_eq!(session.document.bodies[&tool_id].tip, tool_tip);
        let bodies = session.current_body_solids().unwrap();
        assert_eq!(bodies.len(), 2);
        assert!((bodies[&target_id].volume() - result.volume()).abs() < 1.0e-6);
        assert!((bodies[&tool_id].volume() - tool.volume()).abs() < 1.0e-6);
    }

    #[test]
    fn cascade_delete_removes_only_target_body_and_preserves_other_body_solids() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 20.0, height: 10.0, depth: 5.0,
        }).unwrap();
        let first_id = BodyId::new(BODY_ID);
        let second_id = BodyId::new("body-cascade-delete");
        session.create_body_rectangle_extrusion(
            second_id.0.clone(), "待删除零件",
            RectExtrudeParameters { width: 8.0, height: 6.0, depth: 12.0 },
        ).unwrap();
        let second_extrude = FeatureId::new("body-cascade-delete-extrude");
        let remaining = session.delete_feature_cascade_all_bodies(&second_extrude).unwrap();
        assert_eq!(remaining.len(), 1);
        assert!(session.document.bodies.contains_key(&first_id));
        assert!(!session.document.bodies.contains_key(&second_id));
        assert!((remaining[&first_id].volume() - 1_000.0).abs() < 1.0e-6);
        assert!(session.undo_bodies().unwrap().is_some());
        assert!(session.document.bodies.contains_key(&second_id));
        assert_eq!(session.current_body_solids().unwrap().len(), 2);
    }


    #[test]
    fn revolve_can_be_created_as_an_independent_body_feature_history() {
        let mut session = NativeModelingSession::new();
        let body_id = session.create_body("body-turned", "车削件").unwrap();
        let sketch = crate::cad::parse_profile_text(
            "L,10,0,30,0\nL,30,0,30,20\nL,30,20,10,20\nL,10,20,10,0"
        ).unwrap();
        let solid = session.create_revolve_on_body_sketch_axis(
            &body_id, sketch, [0.0, 0.0], [0.0, 1.0], 360.0,
        ).unwrap();
        assert!(solid.is_valid());
        assert!(solid.volume() > 0.0);
        let tip = session.document.bodies[&body_id].tip.clone().unwrap();
        assert_eq!(session.document.features.len(), 2);
        assert_eq!(session.document.features.values()
            .filter(|node| node.body == body_id && node.state == FeatureState::UpToDate).count(), 2);
        assert!(session.undo_bodies().unwrap().is_some());
        assert!(session.document.bodies[&body_id].tip.is_none());
        assert!(session.document.features.is_empty());
        assert!(!tip.0.is_empty());
    }


    #[test]
    fn feature_dimension_expression_recomputes_occt_and_rejects_wrong_units_atomically() {
        let mut session = NativeModelingSession::new();
        let initial = session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 20.0, height: 10.0, depth: 5.0,
        }).unwrap();
        assert!((initial.volume() - 1_000.0).abs() < 1.0e-6);
        session.set_parameter_expression("wall", "8 mm").unwrap();
        let body_id = BodyId::new(BODY_ID);
        let solids = session.set_feature_parameter_expression_and_recompute(
            &FeatureId::new(EXTRUDE_ID), "distance", "wall",
        ).unwrap();
        assert!((solids[&body_id].volume() - 1_600.0).abs() < 1.0e-6);
        // Only the edited Extrude should be re-evaluated; its unchanged
        // Sketch input must be supplied from the OCCT feature-output cache.
        assert_eq!(session.recompute_cache_stats(), super::super::evaluator::FeatureOutputCacheStats {
            hits: 1, misses: 1, retained_outputs: 2,
        });

        let revision = session.document.revision;
        let error = session.set_feature_parameter_expression_and_recompute(
            &FeatureId::new(EXTRUDE_ID), "distance", "90 deg",
        ).unwrap_err();
        assert!(error.contains("长度量纲"));
        assert_eq!(session.document.revision, revision);
        let unchanged = session.current_body_solid(&body_id).unwrap();
        assert!((unchanged.volume() - 1_600.0).abs() < 1.0e-6);
    }

    #[test]
    fn parameter_update_and_recompute_commits_one_undoable_transaction() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 10.0, height: 10.0, depth: 5.0,
        }).unwrap();
        let body_id = BodyId::new(BODY_ID);
        let solids = session.set_parameter_expression_and_recompute("unused", "3 mm").unwrap();
        assert!((solids[&body_id].volume() - 500.0).abs() < 1.0e-6);
        session.undo_bodies().unwrap();
        assert!(!session.document.parameters.contains_key("unused"));
    }

    #[test]
    fn parameter_edits_undo_and_redo_as_document_transactions() {
        let mut session = NativeModelingSession::new();
        session.set_parameter_expression("wall", "20 mm").unwrap();
        assert_eq!(session.document.resolved_parameter_quantities().unwrap()["wall"].value, 20.0);
        assert!(session.undo_bodies().unwrap().is_none());
        assert!(!session.document.parameters.contains_key("wall"));
        assert!(session.redo_bodies().unwrap().is_none());
        assert_eq!(session.document.parameters["wall"], "20 mm");
    }

    #[test]
    fn parameter_changes_dirty_only_dependent_features_and_downstream_nodes() {
        let mut before = CadDocument::new("doc", "part", CadLengthUnit::Millimeter);
        before.parameters.insert("wall".into(), "10 mm".into());
        let body_id = BodyId::new("body-a");
        let sketch_id = FeatureId::new("sketch-a");
        let extrude_id = FeatureId::new("extrude-a");
        let pocket_id = FeatureId::new("pocket-a");
        before.bodies.insert(body_id.clone(), Body {
            id: body_id.clone(), name: "Body".into(), tip: Some(pocket_id.clone()),
        });
        before.features.insert(sketch_id.clone(), FeatureNode {
            id: sketch_id.clone(), body: body_id.clone(), name: "Sketch".into(),
            definition: FeatureDefinition::Sketch { sketch: SketchDefinition {
                plane: SketchPlane::GlobalXy, entities: Vec::new(), constraints: Vec::new(),
            }},
            suppressed: false, state: FeatureState::UpToDate, last_error: None,
        });
        before.features.insert(extrude_id.clone(), FeatureNode {
            id: extrude_id.clone(), body: body_id.clone(), name: "Extrude".into(),
            definition: FeatureDefinition::Extrude {
                profile: sketch_id.clone(), distance: ParameterValue::Expression("wall".into()), symmetric: false,
            },
            suppressed: false, state: FeatureState::UpToDate, last_error: None,
        });
        before.features.insert(pocket_id.clone(), FeatureNode {
            id: pocket_id.clone(), body: body_id.clone(), name: "Pocket".into(),
            definition: FeatureDefinition::Pocket {
                target: extrude_id.clone(), profile: sketch_id.clone(),
                depth: ParameterValue::Scalar { value: 2.0, unit: ParameterUnit::Millimeter },
                extent: PocketExtent::Blind, termination_face: None,
            },
            suppressed: false, state: FeatureState::UpToDate, last_error: None,
        });
        let mut after = before.clone();
        after.parameters.insert("wall".into(), "12 mm".into());
        mark_parameter_affected_features(&mut after, &before).unwrap();
        assert_eq!(after.features[&sketch_id].state, FeatureState::UpToDate);
        assert_eq!(after.features[&extrude_id].state, FeatureState::Dirty);
        assert_eq!(after.features[&pocket_id].state, FeatureState::Dirty);
    }


    #[test]
    fn parameter_removal_is_rejected_while_a_feature_dimension_references_it() {
        let mut session = NativeModelingSession::new();
        session.set_parameter_expression("wall", "10 mm").unwrap();
        let body = BodyId::new("body-a");
        session.document.features.insert(FeatureId::new("extrude-a"), FeatureNode {
            id: FeatureId::new("extrude-a"), body, name: "Extrude".into(),
            definition: FeatureDefinition::Extrude {
                profile: FeatureId::new("sketch-a"),
                distance: ParameterValue::Expression("wall * 2".into()),
                symmetric: false,
            },
            suppressed: false, state: FeatureState::UpToDate, last_error: None,
        });
        assert!(session.remove_parameter("wall").unwrap_err().contains("仍被 Feature Tree"));
        assert!(session.document.parameters.contains_key("wall"));
    }



    #[test]
    fn create_sketch_on_body_is_a_native_undoable_feature_tree_transaction() {
        let mut session = NativeModelingSession::new();
        let body_id = session.create_body("body-ai-sketch", "AI 草图零件").unwrap();
        let before_revision = session.document.revision;
        let sketch_id = FeatureId::new("sketch-ai-created");
        session.create_sketch_on_body(
            &body_id,
            sketch_id.clone(),
            "AI 轮廓草图",
            SketchDefinition {
                plane: SketchPlane::GlobalXy,
                entities: vec![SketchEntity {
                    id: "origin-point".into(),
                    geometry: SketchEntityGeometry::Point { position: [0.0, 0.0] },
                }],
                constraints: Vec::new(),
            },
        ).unwrap();
        assert_eq!(session.document.revision, before_revision + 1);
        assert!(matches!(
            &session.document.features[&sketch_id].definition,
            FeatureDefinition::Sketch { .. }
        ));
        assert!(session.document.bodies[&body_id].tip.is_none());
        assert_eq!(session.feature_tree_snapshot_for_body(&body_id).unwrap().entries.len(), 1);
        session.undo_bodies().unwrap();
        assert!(!session.document.features.contains_key(&sketch_id));
        assert!(session.document.bodies.contains_key(&body_id));
    }



    #[test]
    fn revolve_from_existing_sketch_feature_preserves_native_sketch_identity() {
        let mut session = NativeModelingSession::new();
        let body_id = session.create_body("body-revolve-existing-sketch", "已有草图旋转件").unwrap();
        let sketch_id = FeatureId::new("sketch-revolve-existing");
        let sketch = crate::cad::parse_profile_text(
            "L,10,0,30,0\nL,30,0,30,20\nL,30,20,10,20\nL,10,20,10,0"
        ).unwrap();
        session.create_sketch_on_body(
            &body_id, sketch_id.clone(), "旋转轮廓", sketch,
        ).unwrap();

        let solid = session.create_revolve_from_sketch_feature(
            &body_id,
            &sketch_id,
            crate::cad::AxisReference {
                origin: [0.0, 0.0, 0.0],
                direction: [0.0, 1.0, 0.0],
                sketch_local: Some(crate::cad::SketchLocalAxis {
                    origin: [0.0, 0.0],
                    direction: [0.0, 1.0],
                }),
            },
            360.0,
        ).unwrap();

        assert!(solid.is_valid());
        assert!(solid.volume() > 0.0);
        let tip = session.document.bodies[&body_id].tip.clone().unwrap();
        assert!(matches!(
            &session.document.features[&tip].definition,
            FeatureDefinition::Revolve { profile, .. } if profile == &sketch_id
        ));
        assert_eq!(session.document.features.len(), 2);
        session.undo_bodies().unwrap();
        assert!(session.document.bodies[&body_id].tip.is_none());
        assert!(session.document.features.contains_key(&sketch_id));
    }

    #[test]
    fn pocket_from_sketch_feature_rejects_cross_body_and_non_sketch_inputs() {
        let mut session = NativeModelingSession::new();
        let first = session.create_body("body-pocket-a", "A").unwrap();
        let second = session.create_body("body-pocket-b", "B").unwrap();
        let sketch_id = FeatureId::new("sketch-pocket-wrong-body");
        session.create_sketch_on_body(
            &first,
            sketch_id.clone(),
            "独立草图",
            SketchDefinition {
                plane: SketchPlane::GlobalXy,
                entities: vec![SketchEntity {
                    id: "point".into(),
                    geometry: SketchEntityGeometry::Point { position: [0.0, 0.0] },
                }],
                constraints: Vec::new(),
            },
        ).unwrap();
        let error = session.create_pocket_from_sketch_feature(
            &second, &sketch_id, 2.0, PocketExtent::Blind, None,
        ).unwrap_err();
        assert!(error.contains("不属于 Body"));
        assert!(session.document.bodies[&second].tip.is_none());
    }

    #[test]
    fn extrude_from_existing_sketch_feature_creates_occt_body_without_copying_sketch() {
        let mut session = NativeModelingSession::new();
        let body_id = session.create_body("body-extrude-existing-sketch", "草图拉伸件").unwrap();
        let sketch_id = FeatureId::new("sketch-extrude-existing");
        let sketch = crate::cad::parse_profile_text(
            "L,0,0,20,0\nL,20,0,20,10\nL,20,10,0,10\nL,0,10,0,0"
        ).unwrap();
        session.create_sketch_on_body(
            &body_id, sketch_id.clone(), "矩形轮廓", sketch,
        ).unwrap();

        let solid = session.create_extrude_from_sketch_feature(
            &body_id, &sketch_id, 5.0, false,
        ).unwrap();
        assert!(solid.is_valid());
        assert!((solid.volume() - 1_000.0).abs() < 1.0e-6);
        let tip = session.document.bodies[&body_id].tip.clone().unwrap();
        assert!(matches!(
            &session.document.features[&tip].definition,
            FeatureDefinition::Extrude { profile, .. } if profile == &sketch_id
        ));
        assert_eq!(session.document.features.len(), 2);
        session.undo_bodies().unwrap();
        assert!(session.document.bodies[&body_id].tip.is_none());
        assert!(session.document.features.contains_key(&sketch_id));
    }

    #[test]
    fn editing_datum_plane_with_sketch_only_document_is_valid_and_undoable() {
        let mut session = NativeModelingSession::new();
        let body = session.create_body("datum-only-body", "Datum Only Body").unwrap();
        session.create_datum_plane(DatumPlane {
            id: "datum-only".into(), name: "Datum Only".into(),
            origin: [0.0, 0.0, 10.0], u_axis: [1.0, 0.0, 0.0], v_axis: [0.0, 1.0, 0.0],
        }).unwrap();
        let sketch_id = FeatureId::new("datum-only-sketch");
        session.create_sketch_on_body(&body, sketch_id.clone(), "Datum Sketch", SketchDefinition {
            plane: SketchPlane::Datum("datum-only".into()),
            entities: vec![SketchEntity {
                id: "datum-point".into(),
                geometry: SketchEntityGeometry::Point { position: [1.0, 2.0] },
            }],
            constraints: Vec::new(),
        }).unwrap();
        session.update_datum_plane(DatumPlane {
            id: "datum-only".into(), name: "Datum Only".into(),
            origin: [0.0, 0.0, 30.0], u_axis: [1.0, 0.0, 0.0], v_axis: [0.0, 1.0, 0.0],
        }).unwrap();
        assert_eq!(session.document.resolved_datum_plane("datum-only").unwrap().origin, [0.0, 0.0, 30.0]);
        assert!(matches!(
            &session.document.features[&sketch_id].definition,
            FeatureDefinition::Sketch { sketch } if matches!(&sketch.plane, SketchPlane::Datum(id) if id == "datum-only")
        ));
        session.undo_bodies().unwrap();
        assert_eq!(session.document.resolved_datum_plane("datum-only").unwrap().origin, [0.0, 0.0, 10.0]);
    }

    #[test]
    fn datum_backed_hole_and_countersink_keep_stable_plane_reference() {
        let mut session = NativeModelingSession::new();
        session.create_datum_plane(DatumPlane {
            id: "datum-top-face".into(),
            name: "Top Face".into(),
            origin: [0.0, 0.0, 8.0],
            u_axis: [1.0, 0.0, 0.0],
            v_axis: [0.0, 1.0, 0.0],
        }).unwrap();
        session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 20.0, height: 10.0, depth: 8.0,
        }).unwrap();
        let body_id = BodyId::new(BODY_ID);
        session.create_hole_on_body_on_plane(
            &body_id, SketchPlane::Datum("datum-top-face".into()),
            [10.0, 5.0], 4.0, 6.0, PocketExtent::Blind,
        ).unwrap();
        let hole_id = session.document.bodies[&body_id].tip.clone().unwrap();
        let hole_solid = session.current_body_solid(&body_id).unwrap();
        session.create_countersink_for_hole(&body_id, &hole_id, 8.0, 90.0).unwrap();
        let countersink_id = session.document.bodies[&body_id].tip.clone().unwrap();
        assert!(session.current_body_solid(&body_id).unwrap().volume() < hole_solid.volume());
        assert!(matches!(
            &session.document.features[&hole_id].definition,
            FeatureDefinition::Hole { plane: SketchPlane::Datum(id), .. } if id == "datum-top-face"
        ));
        assert!(matches!(
            &session.document.features[&countersink_id].definition,
            FeatureDefinition::Countersink { plane: SketchPlane::Datum(id), .. } if id == "datum-top-face"
        ));
        session.update_datum_plane(DatumPlane {
            id: "datum-top-face".into(),
            name: "Top Face".into(),
            origin: [0.0, 0.0, 9.0],
            u_axis: [1.0, 0.0, 0.0],
            v_axis: [0.0, 1.0, 0.0],
        }).unwrap();
        assert!(session.current_body_solid(&body_id).unwrap().is_valid());
    }

    #[test]
    fn countersink_for_hole_creates_conical_feature_and_rejects_invalid_dimensions() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 20.0, height: 10.0, depth: 8.0,
        }).unwrap();
        let body_id = BodyId::new(BODY_ID);
        session.create_hole_on_body(
            &body_id, [10.0, 5.0], 4.0, 6.0, PocketExtent::Blind,
        ).unwrap();
        let hole_id = session.document.bodies[&body_id].tip.clone().unwrap();
        let before = session.current_body_solid(&body_id).unwrap();
        let countersunk = session.create_countersink_for_hole(
            &body_id, &hole_id, 8.0, 90.0,
        ).unwrap();
        assert!(countersunk.is_valid());
        assert!(countersunk.volume() < before.volume());
        let countersink_id = session.document.bodies[&body_id].tip.clone().unwrap();
        assert!(matches!(
            &session.document.features[&countersink_id].definition,
            FeatureDefinition::Countersink {
                target, center,
                outer_diameter: ParameterValue::Scalar { value: 8.0, .. },
                included_angle: ParameterValue::Scalar { value: 90.0, .. },
                ..
            } if target == &hole_id && *center == [10.0, 5.0]
        ));
        assert!(session.create_countersink_for_hole(&body_id, &countersink_id, 8.0, 90.0).is_err());
        session.undo_bodies().unwrap();
        assert!(session.create_countersink_for_hole(&body_id, &hole_id, 4.0, 90.0).is_err());
        assert!(session.create_countersink_for_hole(&body_id, &hole_id, 8.0, 180.0).is_err());
        assert!(session.create_countersink_for_hole(&body_id, &hole_id, 20.0, 90.0).is_err());
    }

    #[test]
    fn editing_pilot_hole_expression_synchronizes_dependent_countersink() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 20.0, height: 10.0, depth: 8.0,
        }).unwrap();
        let body_id = BodyId::new(BODY_ID);
        session.create_hole_on_body(
            &body_id, [10.0, 5.0], 4.0, 6.0, PocketExtent::Blind,
        ).unwrap();
        let hole_id = session.document.bodies[&body_id].tip.clone().unwrap();
        session.create_countersink_for_hole(&body_id, &hole_id, 8.0, 90.0).unwrap();
        let countersink_id = session.document.bodies[&body_id].tip.clone().unwrap();
        session.set_parameter_expression("pilot_diameter", "5 mm").unwrap();
        let solids = session.set_feature_parameter_expression_and_recompute(
            &hole_id, "diameter", "pilot_diameter",
        ).unwrap();
        assert!(solids[&body_id].is_valid());
        assert!(matches!(
            &session.document.features[&hole_id].definition,
            FeatureDefinition::Hole { diameter: ParameterValue::Expression(value), .. }
                if value == "pilot_diameter"
        ));
        assert!(matches!(
            &session.document.features[&countersink_id].definition,
            FeatureDefinition::Countersink {
                hole_diameter: ParameterValue::Expression(value), ..
            } if value == "pilot_diameter"
        ));
    }

    #[test]
    fn deleting_terminal_countersink_restores_the_pilot_hole_solid() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 20.0, height: 10.0, depth: 8.0,
        }).unwrap();
        let body_id = BodyId::new(BODY_ID);
        session.create_hole_on_body(
            &body_id, [10.0, 5.0], 4.0, 6.0, PocketExtent::Blind,
        ).unwrap();
        let hole_id = session.document.bodies[&body_id].tip.clone().unwrap();
        let hole_solid = session.current_body_solid(&body_id).unwrap();
        session.create_countersink_for_hole(&body_id, &hole_id, 8.0, 90.0).unwrap();
        let restored = session.delete_terminal_feature().unwrap();
        assert!((restored.volume() - hole_solid.volume()).abs() < 1.0e-6);
        assert_eq!(session.document.bodies[&body_id].tip.as_ref(), Some(&hole_id));
        assert!(!session.document.features.values().any(|node|
            matches!(&node.definition, FeatureDefinition::Countersink { .. })
        ));
    }

    #[test]
    fn counterbore_for_hole_inherits_placement_and_enforces_standard_geometry_relation() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 20.0, height: 10.0, depth: 8.0,
        }).unwrap();
        let body_id = BodyId::new(BODY_ID);
        session.create_hole_on_body(
            &body_id, [10.0, 5.0], 4.0, 6.0, PocketExtent::Blind,
        ).unwrap();
        let hole_id = session.document.bodies[&body_id].tip.clone().unwrap();
        let before = session.current_body_solid(&body_id).unwrap();
        let counterbored = session.create_counterbore_for_hole(
            &body_id, &hole_id, 8.0, 2.0,
        ).unwrap();
        assert!(counterbored.is_valid());
        assert!(counterbored.volume() < before.volume());
        let counterbore_id = session.document.bodies[&body_id].tip.clone().unwrap();
        assert!(matches!(
            &session.document.features[&counterbore_id].definition,
            FeatureDefinition::Counterbore { target, plane: SketchPlane::GlobalXy, center, .. }
                if target == &hole_id && *center == [10.0, 5.0]
        ));
        assert!(session.create_counterbore_for_hole(
            &body_id, &counterbore_id, 8.0, 1.0,
        ).is_err());
        session.undo_bodies().unwrap();
        assert!(session.create_counterbore_for_hole(
            &body_id, &hole_id, 4.0, 2.0,
        ).is_err());
        assert!(session.create_counterbore_for_hole(
            &body_id, &hole_id, 8.0, 6.0,
        ).is_err());
    }

    #[test]
    fn counterbore_is_a_native_feature_tree_operation_evaluated_by_occt() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 20.0, height: 10.0, depth: 8.0,
        }).unwrap();
        let body_id = BodyId::new(BODY_ID);
        session.create_hole_on_body(
            &body_id, [10.0, 5.0], 4.0, 6.0, PocketExtent::Blind,
        ).unwrap();
        let hole_id = session.document.bodies[&body_id].tip.clone().unwrap();
        let before = session.current_body_solid(&body_id).unwrap();
        let result = session.create_counterbore_for_hole(&body_id, &hole_id, 8.0, 2.0).unwrap();
        assert!(result.is_valid());
        assert!(result.volume() > 0.0);
        assert!(result.volume() < before.volume());
        let tip = session.document.bodies[&body_id].tip.clone().unwrap();
        assert!(matches!(
            &session.document.features[&tip].definition,
            FeatureDefinition::Counterbore { target, diameter: ParameterValue::Scalar { value: 8.0, .. }, .. }
                if target == &hole_id
        ));
        assert_eq!(session.feature_tree_snapshot_for_body(&body_id).unwrap().entries.len(), 4);
        session.undo_bodies().unwrap();
        let restored = session.current_body_solid(&body_id).unwrap();
        assert!((restored.volume() - before.volume()).abs() < 1.0e-6);
    }


    #[test]
    fn undo_and_redo_keep_the_rebuilt_feature_cache_in_the_live_session() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 20.0, height: 10.0, depth: 8.0,
        }).unwrap();

        session.rename_feature(&FeatureId::new(EXTRUDE_ID), "Renamed Extrusion").unwrap();

        let undone = session.undo().unwrap().unwrap();
        assert!(undone.is_valid());
        let undo_stats = session.recompute_cache_stats();
        assert_eq!(undo_stats.retained_outputs, 2);
        assert_eq!(undo_stats.misses, 2);
        assert_eq!(undo_stats.hits, 0);

        // The next read must reuse the exact cache built during undo.
        session.current_solid().unwrap();
        let warm_undo_stats = session.recompute_cache_stats();
        assert_eq!(warm_undo_stats.hits, 2);
        assert_eq!(warm_undo_stats.misses, 0);

        let redone = session.redo().unwrap().unwrap();
        assert!(redone.is_valid());
        let redo_stats = session.recompute_cache_stats();
        assert_eq!(redo_stats.retained_outputs, 2);
        assert_eq!(redo_stats.misses, 2);
        assert_eq!(redo_stats.hits, 0);

        session.current_solid().unwrap();
        let warm_redo_stats = session.recompute_cache_stats();
        assert_eq!(warm_redo_stats.hits, 2);
        assert_eq!(warm_redo_stats.misses, 0);
    }


    #[test]
    fn multi_body_undo_and_redo_retain_only_restored_document_outputs() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 20.0, height: 10.0, depth: 8.0,
        }).unwrap();
        session.create_body_rectangle_extrusion(
            "body-secondary",
            "Secondary Body",
            RectExtrudeParameters { width: 12.0, height: 8.0, depth: 6.0 },
        ).unwrap();

        let undone = session.undo_bodies().unwrap().unwrap();
        assert_eq!(undone.len(), 1);
        let undo_stats = session.recompute_cache_stats();
        assert_eq!(undo_stats.retained_outputs, 2);
        assert_eq!(undo_stats.misses, 2);

        let redone = session.redo_bodies().unwrap().unwrap();
        assert_eq!(redone.len(), 2);
        let redo_stats = session.recompute_cache_stats();
        assert_eq!(redo_stats.retained_outputs, 4);
        assert_eq!(redo_stats.misses, 4);

        session.current_body_solids().unwrap();
        let warm_stats = session.recompute_cache_stats();
        assert_eq!(warm_stats.hits, 4);
        assert_eq!(warm_stats.misses, 0);
        assert_eq!(warm_stats.retained_outputs, 4);
    }


    #[test]
    fn cascade_delete_revision_overflow_is_atomic_for_single_and_multi_body_sessions() {
        let mut single = NativeModelingSession::new();
        single.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let single_target = single.document.bodies[&BodyId::new(BODY_ID)].tip.clone().unwrap();
        single.document.revision = u64::MAX;
        let single_feature_count = single.document.features.len();
        let single_cache = single.recompute_cache_stats();
        let single_undo_len = single.undo.len();
        assert!(single.delete_feature_cascade(&single_target).is_err());
        assert_eq!(single.document.revision, u64::MAX);
        assert_eq!(single.document.features.len(), single_feature_count);
        assert!(single.document.features.contains_key(&single_target));
        assert_eq!(single.undo.len(), single_undo_len);
        assert_eq!(single.recompute_cache_stats(), single_cache);

        let mut multi = NativeModelingSession::new();
        multi.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let first_body = BodyId::new(BODY_ID);
        let second_body = BodyId::new("body-overflow-delete");
        multi.create_body_rectangle_extrusion(
            second_body.0.clone(), "Overflow Body",
            RectExtrudeParameters { width: 8.0, height: 6.0, depth: 4.0 },
        ).unwrap();
        let second_tip = multi.document.bodies[&second_body].tip.clone().unwrap();
        multi.document.revision = u64::MAX;
        let multi_feature_count = multi.document.features.len();
        let multi_cache = multi.recompute_cache_stats();
        let multi_undo_len = multi.undo.len();
        assert!(multi.delete_feature_cascade_all_bodies(&second_tip).is_err());
        assert_eq!(multi.document.revision, u64::MAX);
        assert_eq!(multi.document.features.len(), multi_feature_count);
        assert!(multi.document.bodies.contains_key(&first_body));
        assert!(multi.document.bodies.contains_key(&second_body));
        assert!(multi.document.features.contains_key(&second_tip));
        assert_eq!(multi.undo.len(), multi_undo_len);
        assert_eq!(multi.recompute_cache_stats(), multi_cache);
    }


    #[test]
    fn batch_edits_migrate_multiple_disjoint_occt_history_roots_atomically() {
        fn add_two_fillet_chain(
            session: &mut NativeModelingSession,
            body_id: &BodyId,
            base: &Solid,
        ) -> FeatureId {
            let source = session.document.bodies[body_id].tip.clone().unwrap();
            let first_edge = capture_edge_reference(source, base.iter_edge().next().unwrap()).unwrap();
            let first_result = session.create_fillet_on_body(body_id, &[first_edge], 1.0).unwrap();
            let first_fillet = session.document.bodies[body_id].tip.clone().unwrap();
            let history = first_result.iter_history().collect::<Vec<_>>();
            let mut accepted = None;
            for edge in first_result.iter_edge() {
                let ancestors: std::collections::BTreeSet<_> = history.iter()
                    .filter_map(|[post, source]| (*post == edge.id()).then_some(*source)).collect();
                if ancestors.len() != 1 { continue; }
                let Ok(reference) = capture_edge_reference(first_fillet.clone(), &edge) else { continue; };
                let mut candidate = session.clone();
                if candidate.create_fillet_on_body(body_id, &[reference], 0.5).is_ok() {
                    accepted = Some(candidate);
                    break;
                }
            }
            *session = accepted.expect("each independent Body should accept a downstream Fillet");
            first_fillet
        }

        let mut session = NativeModelingSession::new();
        let first_body = BodyId::new(BODY_ID);
        let first_base = session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 30.0, height: 20.0, depth: 10.0,
        }).unwrap();
        let second_body = BodyId::new("body-independent-history");
        let second_base = session.create_body_rectangle_extrusion(
            second_body.0.clone(), "独立历史 Body",
            RectExtrudeParameters { width: 30.0, height: 20.0, depth: 10.0 },
        ).unwrap();
        let first_root = add_two_fillet_chain(&mut session, &first_body, &first_base);
        let second_root = add_two_fillet_chain(&mut session, &second_body, &second_base);
        assert_ne!(first_root, second_root);

        let before = session.current_body_solids().unwrap();
        let undo_before = session.undo.len();
        let rebuilt = session.set_feature_parameter_expressions_batch_and_recompute(vec![
            (first_root.clone(), "radius".into(), "1mm".into()),
            (second_root.clone(), "radius".into(), "1mm".into()),
        ]).unwrap();
        assert_eq!(rebuilt.len(), 2);
        for body in [&first_body, &second_body] {
            assert!(rebuilt[body].is_valid());
            assert!((rebuilt[body].volume() - before[body].volume()).abs() < 1.0e-5);
        }
        assert_eq!(session.undo.len(), undo_before + 1);
        session.undo_bodies().unwrap();
        session.redo_bodies().unwrap();
        let after_redo = session.current_body_solids().unwrap();
        for body in [&first_body, &second_body] {
            assert!((after_redo[body].volume() - before[body].volume()).abs() < 1.0e-5);
        }

        let mut first_definition = session.document.features[&first_root].definition.clone();
        if let FeatureDefinition::Fillet { radius, .. } = &mut first_definition {
            *radius = ParameterValue::Expression("1mm".into());
        }
        let mut second_definition = session.document.features[&second_root].definition.clone();
        if let FeatureDefinition::Fillet { radius, .. } = &mut second_definition {
            *radius = ParameterValue::Expression("1mm".into());
        }
        let definitions = session.edit_feature_definitions_all_bodies(vec![
            (first_root, first_definition),
            (second_root, second_definition),
        ]).unwrap();
        assert_eq!(definitions.len(), 2);
        assert!(definitions.values().all(Solid::is_valid));
    }

}
