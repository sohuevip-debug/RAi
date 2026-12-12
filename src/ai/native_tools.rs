//! Safe, revision-bound native CAD context and edit proposals for AI agents.
//! This is an adapter over the existing Feature Tree and NativeModelingSession APIs;
//! it never creates geometry outside the native OCCT-backed evaluator.
use crate::cad::{FeatureDefinition, FeatureId, NativeModelingSession, SketchConstraint, SketchDefinition, SketchEntity};
use crate::cad::solver::SketchSolveReport;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeBodyContext {
    pub id: String,
    pub name: String,
    pub tip_feature_id: Option<String>,
    pub feature_count: usize,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeFeatureContext {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub dependencies: Vec<String>,
    pub downstream: Vec<String>,
    pub is_body_tip: bool,
    pub suppressed: bool,
}

/// Full RAi-owned sketch definition plus non-mutating solver diagnostics.
/// This lets an AI planner inspect real entities and constraints instead of
/// inferring sketch geometry from feature names or viewport text.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeSketchContext {
    pub feature_id: String,
    pub sketch: SketchDefinition,
    pub solve_report: Option<SketchSolveReport>,
    pub solve_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NativeCadContextSnapshot {
    pub document_id: String,
    pub document_name: String,
    pub document_revision: u64,
    pub length_unit: String,
    pub bodies: Vec<NativeBodyContext>,
    pub features: Vec<NativeFeatureContext>,
    pub sketches: Vec<NativeSketchContext>,
    pub datum_planes: Vec<NativeDatumPlaneContext>,
    pub topology: Vec<NativeBodyTopologyContext>,
    pub named_parameters: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NativeBodyTopologyContext {
    pub body_id: String,
    pub source_feature_id: String,
    /// Opaque persistent references, never transient viewport indices.
    pub face_references: Vec<crate::cad::TopologyReference>,
    pub edge_references: Vec<crate::cad::TopologyReference>,
    pub omitted_face_count: usize,
    pub omitted_edge_count: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NativeDatumPlaneContext {
    pub id: String,
    pub name: String,
    pub origin_mm: [f64; 3],
    pub u_axis: [f64; 3],
    pub v_axis: [f64; 3],
    pub attachment_parent: Option<String>,
    pub attachment_offset_mm: Option<f64>,
    pub attachment_rotation_degrees: Option<f64>,
}

impl NativeCadContextSnapshot {
    /// Read-only, stable projection for an AI planner. The native document remains authoritative.
    pub fn capture(session: &NativeModelingSession) -> Result<Self, String> {
        let document = &session.document;
        let body_entries = session.body_tree_entries();
        let mut bodies = Vec::with_capacity(body_entries.len());
        let mut features = Vec::new();
        for body in body_entries {
            let snapshot = session.feature_tree_snapshot_for_body(&body.id)?;
            bodies.push(NativeBodyContext {
                id: body.id.0.clone(),
                name: body.name,
                tip_feature_id: body.tip.map(|id| id.0),
                feature_count: body.feature_count,
                active: body.is_active,
            });
            features.extend(snapshot.entries.into_iter().map(|feature| NativeFeatureContext {
                id: feature.id.0,
                name: feature.name,
                kind: feature.kind.to_string(),
                dependencies: feature.dependencies.into_iter().map(|id| id.0).collect(),
                downstream: feature.downstream.into_iter().map(|id| id.0).collect(),
                is_body_tip: feature.is_body_tip,
                suppressed: feature.is_suppressed,
            }));
        }
        let sketches = document.features.iter().filter_map(|(id, node)| {
            let FeatureDefinition::Sketch { sketch } = &node.definition else { return None; };
            let mut solve_input = sketch.clone();
            if let crate::cad::SketchPlane::Datum(plane_id) = &sketch.plane {
                match document.resolved_datum_plane(plane_id) {
                    Ok(plane) => solve_input.plane = plane.sketch_plane(),
                    Err(error) => return Some(NativeSketchContext {
                        feature_id: id.0.clone(), sketch: sketch.clone(),
                        solve_report: None, solve_error: Some(error),
                    }),
                }
            }
            let (solve_report, solve_error) = match crate::cad::solver::solve_sketch(&solve_input) {
                Ok((_, report)) => (Some(report), None),
                Err(error) => (None, Some(error)),
            };
            Some(NativeSketchContext {
                feature_id: id.0.clone(),
                sketch: sketch.clone(),
                solve_report,
                solve_error,
            })
        }).collect();
        // Give the agent real persistent topology tokens for downstream
        // feature proposals. Viewport indices are intentionally not persisted.
        let mut topology = Vec::new();
        for body in document.bodies.values() {
            let Some(source_feature_id) = body.tip.as_ref() else { continue };
            let solid = session.current_body_solid(&body.id)?;
            let face_count = solid.iter_face().count();
            let edge_count = solid.iter_edge().count();
            // Bound prompt growth on production models with thousands of
            // faces/edges. The full topology remains in the native model;
            // this is an inspection window, not a topology deletion.
            const MAX_AGENT_FACES: usize = 64;
            const MAX_AGENT_EDGES: usize = 96;
            let face_limit = face_count.min(MAX_AGENT_FACES);
            let edge_limit = edge_count.min(MAX_AGENT_EDGES);
            let mut face_references = Vec::new();
            let mut edge_references = Vec::new();
            let mut face_names = std::collections::HashSet::new();
            let mut edge_names = std::collections::HashSet::new();
            let mut omitted_face_count = face_count.saturating_sub(face_limit);
            let mut omitted_edge_count = edge_count.saturating_sub(edge_limit);
            for face in solid.iter_face().take(face_limit) {
                match crate::cad::capture_face_reference(source_feature_id.clone(), face) {
                    Ok(reference) if face_names.insert(reference.persistent_name.clone()) => face_references.push(reference),
                    _ => omitted_face_count += 1,
                }
            }
            for edge in solid.iter_edge().take(edge_limit) {
                match crate::cad::capture_edge_reference(source_feature_id.clone(), edge) {
                    Ok(reference) if edge_names.insert(reference.persistent_name.clone()) => edge_references.push(reference),
                    _ => omitted_edge_count += 1,
                }
            }
            topology.push(NativeBodyTopologyContext {
                body_id: body.id.0.clone(),
                source_feature_id: source_feature_id.0.clone(),
                face_references,
                edge_references,
                omitted_face_count,
                omitted_edge_count,
            });
        }
        let datum_planes = document.datum_planes.iter().filter_map(|(id, _)| {
            let resolved = match document.resolved_datum_plane(id) {
                Ok(plane) => plane,
                Err(_) => return None,
            };
            let attachment = document.datum_plane_attachments.get(id);
            Some(NativeDatumPlaneContext {
                id: id.clone(),
                name: resolved.name,
                origin_mm: resolved.origin,
                u_axis: resolved.u_axis,
                v_axis: resolved.v_axis,
                attachment_parent: attachment.map(|item| item.parent_id.clone()),
                attachment_offset_mm: attachment.map(|item| item.offset_mm),
                attachment_rotation_degrees: attachment.map(|item| item.rotation_degrees),
            })
        }).collect();
        Ok(Self {
            document_id: document.id.clone(),
            document_name: document.name.clone(),
            document_revision: document.revision,
            length_unit: format!("{:?}", document.length_unit),
            bodies,
            features,
            sketches,
            datum_planes,
            topology,
            named_parameters: document.parameters.iter().map(|(name, expression)| {
                (name.clone(), expression.clone())
            }).collect(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeEditTarget {
    NamedParameter { name: String },
    FeatureParameter { feature_id: String, field: String },
}

/// A proposal is inert until explicitly approved. The expected revision prevents
/// an AI plan prepared against an old Feature Tree from mutating a newer document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeEditProposal {
    pub document_id: String,
    pub expected_revision: u64,
    pub target: NativeEditTarget,
    pub expression: String,
    approved: bool,
}

impl NativeEditProposal {
    pub fn new(
        context: &NativeCadContextSnapshot,
        target: NativeEditTarget,
        expression: impl Into<String>,
    ) -> Result<Self, String> {
        let expression = expression.into();
        if expression.trim().is_empty() {
            return Err("参数表达式不能为空。".into());
        }
        match &target {
            NativeEditTarget::NamedParameter { name } => {
                if name.trim().is_empty()
                    || !name.chars().all(|character| character.is_ascii_alphanumeric() || character == '_') {
                    return Err("参数名只能包含英文字母、数字和下划线。".into());
                }
            }
            NativeEditTarget::FeatureParameter { feature_id, field } => {
                if !context.features.iter().any(|feature| feature.id.as_str() == feature_id.as_str()) {
                    return Err(format!("Feature Tree 中不存在特征 '{}'。", feature_id));
                }
                if !matches!(field.as_str(), "distance" | "angle" | "depth" | "diameter" | "spacing" | "radius" | "thickness") {
                    return Err(format!("不允许 AI 修改特征参数字段 '{}'。", field));
                }
            }
        }
        Ok(Self {
            document_id: context.document_id.clone(),
            expected_revision: context.document_revision,
            target,
            expression,
            approved: false,
        })
    }

    pub fn approve(&mut self) {
        self.approved = true;
    }

    pub fn is_approved(&self) -> bool {
        self.approved
    }

    /// Apply an approved proposal through existing native transactional APIs.
    /// Native recompute failure is handled by NativeModelingSession's rollback path.
    pub fn apply(
        &self,
        session: &mut NativeModelingSession,
    ) -> Result<NativeCadContextSnapshot, String> {
        if !self.approved {
            return Err("AI 修改提案尚未获得用户批准，拒绝执行。".into());
        }
        if self.expression.trim().is_empty() {
            return Err("AI 修改提案的参数表达式为空，拒绝执行。".into());
        }
        if session.document.id != self.document_id {
            return Err("原生文档已切换，当前提案失效。请重新读取 Feature Tree。".into());
        }
        if session.document.revision != self.expected_revision {
            return Err(format!(
                "原生文档版本已变化（提案基于 {}, 当前为 {}），拒绝应用过期提案。",
                self.expected_revision, session.document.revision
            ));
        }
        match &self.target {
            NativeEditTarget::NamedParameter { name } => {
                session.set_parameter_expression_and_recompute(name.clone(), self.expression.clone())?;
            }
            NativeEditTarget::FeatureParameter { feature_id, field } => {
                let id = FeatureId::new(feature_id.clone());
                session.set_feature_parameter_expression_and_recompute(&id, field, &self.expression)?;
            }
        }
        NativeCadContextSnapshot::capture(session)
    }
}

/// Multi-feature edit plan. All changes are committed as one native undo step
/// and trigger one native recompute, never a sequence of partially visible edits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeFeatureEditBatch {
    pub document_id: String,
    pub expected_revision: u64,
    pub changes: Vec<(String, String, String)>,
    pub impacted_feature_ids: Vec<String>,
    approved: bool,
}

impl NativeFeatureEditBatch {
    pub fn new(
        context: &NativeCadContextSnapshot,
        changes: Vec<(String, String, String)>,
    ) -> Result<Self, String> {
        if changes.is_empty() {
            return Err("批量修改至少需要一个特征参数。".into());
        }
        let mut changed = std::collections::BTreeSet::new();
        for (feature_id, field, expression) in &changes {
            if !changed.insert((feature_id.clone(), field.clone())) {
                return Err(format!("重复的特征参数修改：{} / {}", feature_id, field));
            }
            if expression.trim().is_empty() {
                return Err(format!("特征 '{}' 的表达式不能为空。", feature_id));
            }
            if !context.features.iter().any(|feature| feature.id == *feature_id) {
                return Err(format!("Feature Tree 中不存在特征 '{}'。", feature_id));
            }
            if !matches!(field.as_str(), "distance" | "angle" | "depth" | "diameter" | "spacing" | "radius" | "thickness") {
                return Err(format!("不允许修改特征参数字段 '{}'。", field));
            }
        }

        // Compute the transitive downstream closure against the captured native graph.
        let mut impacted: std::collections::BTreeSet<String> =
            changes.iter().map(|(id, _, _)| id.clone()).collect();
        loop {
            let previous = impacted.len();
            for feature in &context.features {
                if !impacted.contains(&feature.id)
                    && feature.dependencies.iter().any(|dependency| impacted.contains(dependency)) {
                    impacted.insert(feature.id.clone());
                }
            }
            if previous == impacted.len() { break; }
        }
        Ok(Self {
            document_id: context.document_id.clone(),
            expected_revision: context.document_revision,
            changes,
            impacted_feature_ids: impacted.into_iter().collect(),
            approved: false,
        })
    }

    pub fn approve(&mut self) {
        self.approved = true;
    }

    pub fn is_approved(&self) -> bool {
        self.approved
    }

    pub fn apply(
        &self,
        session: &mut NativeModelingSession,
    ) -> Result<NativeCadContextSnapshot, String> {
        if !self.approved {
            return Err("批量修改尚未获得用户批准，拒绝执行。".into());
        }
        if session.document.id != self.document_id {
            return Err("原生文档已切换，批量修改提案失效。".into());
        }
        if session.document.revision != self.expected_revision {
            return Err(format!(
                "原生文档版本已变化（提案基于 {}, 当前为 {}），拒绝执行批量修改。",
                self.expected_revision, session.document.revision
            ));
        }
        let changes = self.changes.iter().map(|(id, field, expression)| {
            (FeatureId::new(id.clone()), field.clone(), expression.clone())
        }).collect();
        session.set_feature_parameter_expressions_batch_and_recompute(changes)?;
        NativeCadContextSnapshot::capture(session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proposals_require_explicit_approval() {
        let proposal = NativeEditProposal {
            document_id: "doc".into(),
            expected_revision: 7,
            target: NativeEditTarget::NamedParameter { name: "width".into() },
            expression: "80 mm".into(),
            approved: false,
        };
        assert!(!proposal.is_approved());
    }

    #[test]
    fn approval_is_an_explicit_state_transition() {
        let mut proposal = NativeEditProposal {
            document_id: "doc".into(),
            expected_revision: 7,
            target: NativeEditTarget::FeatureParameter {
                feature_id: "extrude-main".into(),
                field: "distance".into(),
            },
            expression: "thickness * 2".into(),
            approved: false,
        };
        proposal.approve();
        assert!(proposal.is_approved());
    }

    #[test]
    fn batch_edit_computes_transitive_downstream_impact_and_requires_approval() {
        let context = NativeCadContextSnapshot {
            document_id: "doc".into(),
            document_name: "Assembly".into(),
            document_revision: 12,
            length_unit: "Millimeter".into(),
            bodies: vec![],
            features: vec![
                NativeFeatureContext {
                    id: "sketch".into(), name: "Sketch".into(), kind: "Sketch".into(),
                    dependencies: vec![], downstream: vec!["extrude".into()],
                    is_body_tip: false, suppressed: false,
                },
                NativeFeatureContext {
                    id: "extrude".into(), name: "Extrude".into(), kind: "Extrude".into(),
                    dependencies: vec!["sketch".into()], downstream: vec!["pocket".into()],
                    is_body_tip: false, suppressed: false,
                },
                NativeFeatureContext {
                    id: "pocket".into(), name: "Pocket".into(), kind: "Pocket".into(),
                    dependencies: vec!["extrude".into()], downstream: vec![],
                    is_body_tip: true, suppressed: false,
                },
            ],
            named_parameters: vec![],
        };
        let batch = NativeFeatureEditBatch::new(
            &context,
            vec![("extrude".into(), "distance".into(), "80 mm".into())],
        ).unwrap();
        assert_eq!(batch.impacted_feature_ids, vec!["extrude", "pocket"]);
        assert!(!batch.is_approved());
    }

    #[test]
    fn empty_expressions_are_rejected_at_proposal_creation() {
        let context = NativeCadContextSnapshot {
            document_id: "doc".into(),
            document_name: "Part".into(),
            document_revision: 3,
            length_unit: "Millimeter".into(),
            bodies: vec![],
            features: vec![],
            sketches: vec![],
            named_parameters: vec![],
        };
        assert!(NativeEditProposal::new(
            &context,
            NativeEditTarget::NamedParameter { name: "width".into() },
            "  ",
        ).is_err());
    }
}


/// A revision-bound, solver-backed sketch constraint proposal. It previews against
/// a copy of the native Sketch, then commits the solved definition through the
/// existing native document transaction and OCCT recompute path.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeSketchConstraintProposal {
    pub document_id: String,
    pub expected_revision: u64,
    pub feature_id: String,
    pub constraint_id: String,
    pub constraint: SketchConstraint,
    pub solve_report: crate::cad::solver::SketchSolveReport,
    solved_sketch: SketchDefinition,
    approved: bool,
}

impl NativeSketchConstraintProposal {
    pub fn new(
        session: &NativeModelingSession,
        feature_id: impl Into<String>,
        constraint: SketchConstraint,
    ) -> Result<Self, String> {
        let feature_id = feature_id.into();
        let id = FeatureId::new(feature_id.clone());
        let node = session.document.features.get(&id)
            .ok_or_else(|| format!("Feature Tree 中不存在草图特征 '{}'.", feature_id))?;
        let FeatureDefinition::Sketch { sketch } = &node.definition else {
            return Err(format!("特征 '{}' 不是 Sketch，拒绝添加草图约束。", feature_id));
        };
        if constraint.id.trim().is_empty()
            || sketch.constraints.iter().any(|existing| existing.id == constraint.id) {
            return Err("草图约束 ID 不能为空且不能重复。".into());
        }
        let constraint_id = constraint.id.clone();
        let mut candidate = sketch.clone();
        candidate.constraints.push(constraint.clone());
        candidate.validate()?;
        // Use RAi's configured native sketch solver (EZPZ first, MitCad fallback).
        // No geometry kernel or document state is created by the AI proposal.
        let (solved_sketch, solve_report) = crate::cad::solver::solve_sketch(&candidate)?;
        solved_sketch.validate()?;
        Ok(Self {
            document_id: session.document.id.clone(),
            expected_revision: session.document.revision,
            feature_id,
            constraint_id,
            constraint,
            solve_report,
            solved_sketch,
            approved: false,
        })
    }

    pub fn approve(&mut self) {
        self.approved = true;
    }

    pub fn is_approved(&self) -> bool {
        self.approved
    }

    /// Commit the solver result as one native Feature Tree edit. The native
    /// evaluator rebuilds downstream features through OCCT; failures roll back.
    pub fn apply(
        &self,
        session: &mut NativeModelingSession,
    ) -> Result<NativeCadContextSnapshot, String> {
        if !self.approved {
            return Err("草图约束提案尚未获得用户批准，拒绝执行。".into());
        }
        if session.document.id != self.document_id
            || session.document.revision != self.expected_revision {
            return Err("原生文档已变化，草图约束提案已过期；请重新读取 Sketch 后再规划。".into());
        }
        let feature_id = FeatureId::new(self.feature_id.clone());
        let node = session.document.features.get(&feature_id)
            .ok_or_else(|| format!("草图特征 '{}' 已不存在。", self.feature_id))?;
        if !matches!(&node.definition, FeatureDefinition::Sketch { .. }) {
            return Err("目标特征已不再是 Sketch，拒绝应用过期提案。".into());
        }
        session.edit_feature_definitions_all_bodies(vec![(
            feature_id,
            FeatureDefinition::Sketch { sketch: self.solved_sketch.clone() },
        )])?;
        NativeCadContextSnapshot::capture(session)
    }
}


/// Revision-bound native sketch geometry proposal. New entities are validated
/// and solved on a copy; only explicit approval can replace the native Sketch.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeSketchGeometryProposal {
    pub document_id: String,
    pub expected_revision: u64,
    pub feature_id: String,
    pub entities: Vec<SketchEntity>,
    pub solve_report: crate::cad::solver::SketchSolveReport,
    solved_sketch: SketchDefinition,
    approved: bool,
}

impl NativeSketchGeometryProposal {
    pub fn new(
        session: &NativeModelingSession,
        feature_id: impl Into<String>,
        entities: Vec<SketchEntity>,
    ) -> Result<Self, String> {
        let feature_id = feature_id.into();
        if entities.is_empty() || entities.len() > 128 {
            return Err("一次草图几何提案必须包含 1 到 128 个实体。".into());
        }
        let id = FeatureId::new(feature_id.clone());
        let node = session.document.features.get(&id)
            .ok_or_else(|| format!("Feature Tree 中不存在草图特征 '{}'。", feature_id))?;
        let FeatureDefinition::Sketch { sketch } = &node.definition else {
            return Err(format!("特征 '{}' 不是 Sketch，拒绝添加几何。", feature_id));
        };
        let mut candidate = sketch.clone();
        let mut ids = std::collections::HashSet::new();
        for entity in &entities {
            if entity.id.trim().is_empty()
                || candidate.entities.iter().any(|existing| existing.id == entity.id)
                || !ids.insert(entity.id.as_str()) {
                return Err(format!("草图实体 ID '{}' 为空或重复。", entity.id));
            }
            candidate.entities.push(entity.clone());
        }
        candidate.validate()?;
        let (solved_sketch, solve_report) = crate::cad::solver::solve_sketch(&candidate)?;
        solved_sketch.validate()?;
        Ok(Self {
            document_id: session.document.id.clone(),
            expected_revision: session.document.revision,
            feature_id,
            entities,
            solve_report,
            solved_sketch,
            approved: false,
        })
    }

    pub fn approve(&mut self) { self.approved = true; }
    pub fn is_approved(&self) -> bool { self.approved }

    pub fn apply(
        &self,
        session: &mut NativeModelingSession,
    ) -> Result<NativeCadContextSnapshot, String> {
        if !self.approved {
            return Err("草图几何提案尚未获得用户批准，拒绝执行。".into());
        }
        if session.document.id != self.document_id
            || session.document.revision != self.expected_revision {
            return Err("原生文档已变化，草图几何提案已过期；请重新读取 Sketch。".into());
        }
        let feature_id = FeatureId::new(self.feature_id.clone());
        let node = session.document.features.get(&feature_id)
            .ok_or_else(|| format!("草图特征 '{}' 已不存在。", self.feature_id))?;
        if !matches!(&node.definition, FeatureDefinition::Sketch { .. }) {
            return Err("目标特征已不再是 Sketch，拒绝应用过期提案。".into());
        }
        session.edit_feature_definitions_all_bodies(vec![(
            feature_id,
            FeatureDefinition::Sketch { sketch: self.solved_sketch.clone() },
        )])?;
        NativeCadContextSnapshot::capture(session)
    }
}


/// Proposal for creating a new native Sketch feature on an existing Body.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeSketchCreationProposal {
    pub document_id: String,
    pub expected_revision: u64,
    pub body_id: String,
    pub feature_id: String,
    pub name: String,
    pub sketch: SketchDefinition,
    pub solve_report: crate::cad::solver::SketchSolveReport,
    approved: bool,
}

impl NativeSketchCreationProposal {
    pub fn new(
        session: &NativeModelingSession,
        body_id: impl Into<String>,
        feature_id: impl Into<String>,
        name: impl Into<String>,
        sketch: SketchDefinition,
    ) -> Result<Self, String> {
        let body_id = body_id.into();
        let feature_id = feature_id.into();
        let name = name.into();
        if body_id.trim().is_empty() || feature_id.trim().is_empty() || name.trim().is_empty() {
            return Err("Body ID、Sketch Feature ID 和名称不能为空。".into());
        }
        if !session.document.bodies.contains_key(&crate::cad::BodyId::new(body_id.clone())) {
            return Err(format!("Body '{}' 不存在。", body_id));
        }
        if session.document.features.contains_key(&FeatureId::new(feature_id.clone())) {
            return Err(format!("Feature ID '{}' 已存在。", feature_id));
        }
        if sketch.entities.is_empty() {
            return Err("新建 Sketch 至少需要一个几何实体。".into());
        }
        // Solve in resolved coordinates, then restore the stable Datum Plane
        // reference so later plane edits can drive this Sketch and its consumers.
        let original_plane = sketch.plane.clone();
        let mut solve_input = sketch.clone();
        if let crate::cad::SketchPlane::Datum(id) = &sketch.plane {
            solve_input.plane = session.document.resolved_datum_plane(id)?.sketch_plane();
        }
        solve_input.validate()?;
        let (mut sketch, solve_report) = crate::cad::solver::solve_sketch(&solve_input)?;
        sketch.plane = original_plane;
        Ok(Self {
            document_id: session.document.id.clone(),
            expected_revision: session.document.revision,
            body_id,
            feature_id,
            name,
            sketch,
            solve_report,
            approved: false,
        })
    }

    pub fn approve(&mut self) { self.approved = true; }
    pub fn is_approved(&self) -> bool { self.approved }

    pub fn apply(
        &self,
        session: &mut NativeModelingSession,
    ) -> Result<NativeCadContextSnapshot, String> {
        if !self.approved {
            return Err("新建 Sketch 提案尚未获得用户批准，拒绝执行。".into());
        }
        if session.document.id != self.document_id
            || session.document.revision != self.expected_revision {
            return Err("原生文档已变化，新建 Sketch 提案已过期。".into());
        }
        session.create_sketch_on_body(
            &crate::cad::BodyId::new(self.body_id.clone()),
            FeatureId::new(self.feature_id.clone()),
            self.name.clone(),
            self.sketch.clone(),
        )?;
        NativeCadContextSnapshot::capture(session)
    }
}


/// A single approval-gated native solid feature driven by an existing Sketch Feature.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeSketchSolidProposal {
    pub document_id: String,
    pub expected_revision: u64,
    pub body_id: String,
    pub sketch_feature_id: String,
    pub operation: String,
    pub distance_or_angle: f64,
    pub symmetric: bool,
    pub axis: Option<crate::cad::AxisReference>,
    pub pocket_extent: Option<crate::cad::PocketExtent>,
    approved: bool,
}

impl NativeSketchSolidProposal {
    pub fn new(
        session: &NativeModelingSession,
        body_id: impl Into<String>,
        sketch_feature_id: impl Into<String>,
        operation: impl Into<String>,
        value: f64,
        symmetric: bool,
        axis: Option<crate::cad::AxisReference>,
        pocket_extent: Option<crate::cad::PocketExtent>,
    ) -> Result<Self, String> {
        let body_id = body_id.into();
        let sketch_feature_id = sketch_feature_id.into();
        let operation = operation.into();
        if !value.is_finite() || value <= 0.0 {
            return Err("Extrude/Revolve/Pocket/Hole 参数或 Countersink 全角必须是有限正数。".into());
        }
        let body = crate::cad::BodyId::new(body_id.clone());
        let feature = FeatureId::new(sketch_feature_id.clone());
        let node = session.document.features.get(&feature)
            .ok_or_else(|| format!("Sketch Feature '{}' 不存在。", sketch_feature_id))?;
        if node.body != body {
            return Err(format!("Sketch Feature '{}' 不属于 Body '{}'。", sketch_feature_id, body_id));
        }
        if !matches!(&node.definition, FeatureDefinition::Sketch { .. }) {
            return Err(format!("Feature '{}' 不是 Sketch。", sketch_feature_id));
        }
        match operation.as_str() {
            "extrude" => {
                if axis.is_some() || pocket_extent.is_some() { return Err("Extrude 不接受 axis 或 pocket_extent。".into()); }
                if session.document.bodies.get(&body).and_then(|item| item.tip.as_ref()).is_some()
                    || session.document.features.values().any(|node| {
                        node.body == body && !matches!(&node.definition, FeatureDefinition::Sketch { .. })
                    }) {
                    return Err("首个 Extrude 要求目标 Body 尚无实体 Tip 或其他非 Sketch 特征。".into());
                }
            }
            "revolve" => {
                let axis = axis.as_ref().ok_or_else(|| "Revolve 必须提供轴定义。".to_string())?;
                if pocket_extent.is_some() { return Err("Revolve 不接受 pocket_extent。".into()); }
                if axis.origin.iter().chain(axis.direction.iter()).any(|v| !v.is_finite())
                    || axis.direction.iter().map(|v| v*v).sum::<f64>() <= 1.0e-20 {
                    return Err("Revolve 轴必须是有限且非零的方向。".into());
                }
                if let Some(local) = &axis.sketch_local { local.validate()?; }
                if session.document.bodies.get(&body).and_then(|item| item.tip.as_ref()).is_some()
                    || session.document.features.values().any(|node| {
                        node.body == body && !matches!(&node.definition, FeatureDefinition::Sketch { .. })
                    }) {
                    return Err("首个 Revolve 要求目标 Body 尚无实体 Tip 或其他非 Sketch 特征。".into());
                }
            }
            "pocket" => {
                if axis.is_some() || symmetric { return Err("Pocket 不接受 axis 或 symmetric。".into()); }
                if !matches!(pocket_extent, Some(crate::cad::PocketExtent::Blind | crate::cad::PocketExtent::ThroughAll)) {
                    return Err("Pocket extent 仅支持 blind 或 through_all。".into());
                }
                if session.document.bodies.get(&body).and_then(|item| item.tip.as_ref()).is_none() {
                    return Err("Pocket 要求目标 Body 已有实体 Tip。".into());
                }
            }
            "hole" => {
                if axis.is_some() || symmetric {
                    return Err("Hole 不接受 axis 或 symmetric。".into());
                }
                if !matches!(pocket_extent, Some(crate::cad::PocketExtent::Blind | crate::cad::PocketExtent::ThroughAll)) {
                    return Err("Hole extent 必须是 blind 或 through_all。".into());
                }
                if session.document.bodies.get(&body).and_then(|item| item.tip.as_ref()).is_none() {
                    return Err("Hole 要求目标 Body 已有实体 Tip。".into());
                }
                let FeatureDefinition::Sketch { sketch } = &node.definition else { unreachable!() };
                if sketch.entities.len() != 1 {
                    return Err("Hole 草图必须且只能包含一个圆。".into());
                }
                match &sketch.entities[0].geometry {
                    crate::cad::SketchEntityGeometry::Circle {
                        radius: crate::cad::ParameterValue::Scalar {
                            value, unit: crate::cad::ParameterUnit::Millimeter
                        }, ..
                    } if value.is_finite() && *value > 0.0 => {}
                    crate::cad::SketchEntityGeometry::Circle { .. } =>
                        return Err("Hole 圆半径必须是正毫米数值。".into()),
                    _ => return Err("Hole 输入草图必须是单圆轮廓。".into()),
                }
                if !value.is_finite() || value <= 0.0 {
                    return Err("Hole 深度必须是正毫米数值。".into());
                }
            }
            "countersink" => {
                if axis.is_some() || pocket_extent.is_some() || symmetric {
                    return Err("Countersink 不接受 axis、pocket_extent 或 symmetric。".into());
                }
                let hole_id = session.document.bodies.get(&body)
                    .and_then(|item| item.tip.as_ref())
                    .ok_or("Countersink 要求当前 Body Tip 是 Blind Hole。")?;
                let hole = session.document.features.get(hole_id)
                    .ok_or("Countersink 当前 Hole Tip 不存在。")?;
                let (hole_plane, hole_center, hole_diameter, hole_depth) = match &hole.definition {
                    FeatureDefinition::Hole {
                        plane, center, diameter, depth,
                        extent: crate::cad::PocketExtent::Blind,
                        ..
                    } => (plane, center, diameter, depth),
                    _ => return Err("Countersink 必须直接关联当前 Body Tip 上的 Blind Hole。".into()),
                };
                hole_diameter.validate_positive("底孔直径")?;
                hole_depth.validate_positive("底孔深度")?;
                let FeatureDefinition::Sketch { sketch } = &node.definition else { unreachable!() };
                if sketch.entities.len() != 1 {
                    return Err("Countersink 直径输入草图必须且只能包含一个圆。".into());
                }
                let (center, radius_mm) = match &sketch.entities[0].geometry {
                    crate::cad::SketchEntityGeometry::Circle {
                        center,
                        radius: crate::cad::ParameterValue::Scalar {
                            value, unit: crate::cad::ParameterUnit::Millimeter
                        },
                    } if value.is_finite() && *value > 0.0 => (*center, *value),
                    crate::cad::SketchEntityGeometry::Circle { .. } =>
                        return Err("Countersink 大端圆半径必须是正毫米数值。".into()),
                    _ => return Err("Countersink 直径输入必须是单圆草图。".into()),
                };
                if &sketch.plane != hole_plane || center != *hole_center {
                    return Err("Countersink 大端圆必须与关联 Hole 使用相同平面和中心。".into());
                }
                if !(60.0..=120.0).contains(&value) {
                    return Err("Countersink 全角必须在 60°–120°。".into());
                }
                if let (
                    crate::cad::ParameterValue::Scalar { value: hole_diameter, unit: crate::cad::ParameterUnit::Millimeter },
                    crate::cad::ParameterValue::Scalar { value: hole_depth, unit: crate::cad::ParameterUnit::Millimeter },
                ) = (hole_diameter, hole_depth) {
                    if radius_mm * 2.0 <= *hole_diameter + 1.0e-9 {
                        return Err("Countersink 大端直径必须大于底孔直径。".into());
                    }
                    let cone_depth = (radius_mm * 2.0 - *hole_diameter) * 0.5
                        / (value.to_radians() * 0.5).tan();
                    if !cone_depth.is_finite() || cone_depth >= *hole_depth - 1.0e-9 {
                        return Err("Countersink 锥深必须小于关联 Blind Hole 的深度。".into());
                    }
                }
            }
            "counterbore" => {
                if axis.is_some() || pocket_extent.is_some() || symmetric {
                    return Err("Counterbore 不接受 axis、pocket_extent 或 symmetric。".into());
                }
                if session.document.bodies.get(&body).and_then(|item| item.tip.as_ref()).is_none() {
                    return Err("Counterbore 要求目标 Body 已有实体 Tip。".into());
                }
                let hole_id = session.document.bodies.get(&body)
                    .and_then(|item| item.tip.as_ref())
                    .ok_or("Counterbore 要求当前 Body Tip 是一个 Blind Hole。")?;
                let hole = session.document.features.get(hole_id)
                    .ok_or("Counterbore 当前 Hole Tip 不存在。")?;
                let (hole_plane, hole_center, hole_diameter, hole_depth) = match &hole.definition {
                    FeatureDefinition::Hole {
                        plane, center,
                        diameter: crate::cad::ParameterValue::Scalar { value: diameter, unit: crate::cad::ParameterUnit::Millimeter },
                        depth: crate::cad::ParameterValue::Scalar { value: depth, unit: crate::cad::ParameterUnit::Millimeter },
                        extent: crate::cad::PocketExtent::Blind,
                        ..
                    } => (plane, center, *diameter, *depth),
                    _ => return Err("Counterbore 必须直接关联当前 Body Tip 上的 Blind Hole。".into()),
                };
                let FeatureDefinition::Sketch { sketch } = &node.definition else { unreachable!() };
                if sketch.entities.len() != 1 {
                    return Err("Counterbore 草图必须且只能包含一个圆。".into());
                }
                let (center, radius_mm) = match &sketch.entities[0].geometry {
                    crate::cad::SketchEntityGeometry::Circle {
                        center,
                        radius: crate::cad::ParameterValue::Scalar {
                            value, unit: crate::cad::ParameterUnit::Millimeter
                        },
                    } if value.is_finite() && *value > 0.0 => (*center, *value),
                    crate::cad::SketchEntityGeometry::Circle { .. } =>
                        return Err("Counterbore 圆半径必须是正毫米数值。".into()),
                    _ => return Err("Counterbore 草图必须是单圆轮廓。".into()),
                };
                if &sketch.plane != hole_plane || center != *hole_center {
                    return Err("Counterbore 圆必须与关联 Hole 使用完全相同的草图平面和中心。".into());
                }
                if radius_mm * 2.0 <= hole_diameter + 1.0e-9 {
                    return Err("Counterbore 直径必须大于关联 Hole 的底孔直径。".into());
                }
                if value >= hole_depth - 1.0e-9 {
                    return Err("Counterbore 深度必须小于关联 Blind Hole 的深度。".into());
                }
            }
            _ => return Err(format!("不支持的 Sketch 实体特征：{operation}")),
        }
        Ok(Self {
            document_id: session.document.id.clone(),
            expected_revision: session.document.revision,
            body_id,
            sketch_feature_id,
            operation,
            distance_or_angle: value,
            symmetric,
            axis,
            pocket_extent,
            approved: false,
        })
    }

    pub fn approve(&mut self) { self.approved = true; }
    pub fn is_approved(&self) -> bool { self.approved }

    pub fn apply(&self, session: &mut NativeModelingSession) -> Result<NativeCadContextSnapshot, String> {
        if !self.approved { return Err("原生实体特征提案尚未获得用户批准。".into()); }
        if session.document.id != self.document_id || session.document.revision != self.expected_revision {
            return Err("原生文档已变化，实体特征提案已过期；请重新检查 Feature Tree。".into());
        }
        let body = crate::cad::BodyId::new(self.body_id.clone());
        let sketch = FeatureId::new(self.sketch_feature_id.clone());
        match self.operation.as_str() {
            "extrude" => { session.create_extrude_from_sketch_feature(&body, &sketch, self.distance_or_angle, self.symmetric)?; }
            "revolve" => { session.create_revolve_from_sketch_feature(&body, &sketch, self.axis.clone().ok_or("Revolve 轴缺失。")?, self.distance_or_angle)?; }
            "pocket" => { session.create_pocket_from_sketch_feature(&body, &sketch, self.distance_or_angle, self.pocket_extent.ok_or("Pocket extent 缺失。")?, None)?; }
            "hole" => {
                let (plane, center, diameter_mm) = {
                    let node = session.document.features.get(&sketch)
                        .ok_or("Hole 草图特征不存在。")?;
                    let FeatureDefinition::Sketch { sketch: definition } = &node.definition else {
                        return Err("Hole 输入必须是 Sketch 特征。".into());
                    };
                    let circle = definition.entities.first()
                        .ok_or("Hole 草图缺少圆轮廓。")?;
                    let crate::cad::SketchEntityGeometry::Circle { center, radius } = &circle.geometry else {
                        return Err("Hole 输入必须是单圆轮廓。".into());
                    };
                    let crate::cad::ParameterValue::Scalar { value: radius_mm, unit: crate::cad::ParameterUnit::Millimeter } = radius else {
                        return Err("Hole 圆半径必须是毫米数值。".into());
                    };
                    (definition.plane.clone(), *center, *radius_mm * 2.0)
                };
                session.create_hole_on_body_on_plane(
                    &body, plane, center, diameter_mm, self.distance_or_angle,
                    self.pocket_extent.ok_or("Hole extent 缺失。")?,
                )?;
            }
            "countersink" => {
                let hole_id = session.document.bodies.get(&body)
                    .and_then(|item| item.tip.clone())
                    .ok_or("Countersink 当前 Body Tip 缺失。")?;
                let outer_diameter_mm = {
                    let node = session.document.features.get(&sketch).ok_or("Countersink 直径草图不存在。")?;
                    let FeatureDefinition::Sketch { sketch: definition } = &node.definition else {
                        return Err("Countersink 直径输入必须是 Sketch 特征。".into());
                    };
                    let crate::cad::SketchEntityGeometry::Circle { radius, .. } = &definition.entities[0].geometry else {
                        return Err("Countersink 直径输入必须是单圆草图。".into());
                    };
                    let crate::cad::ParameterValue::Scalar { value: radius_mm, unit: crate::cad::ParameterUnit::Millimeter } = radius else {
                        return Err("Countersink 大端圆半径必须是毫米数值。".into());
                    };
                    *radius_mm * 2.0
                };
                session.create_countersink_for_hole(&body, &hole_id, outer_diameter_mm, self.distance_or_angle)?;
            }
            "counterbore" => {
                let hole_id = session.document.bodies.get(&body)
                    .and_then(|item| item.tip.clone())
                    .ok_or("Counterbore 当前 Body Tip 缺失。")?;
                let diameter_mm = {
                    let node = session.document.features.get(&sketch).ok_or("Counterbore 草图特征不存在。")?;
                    let FeatureDefinition::Sketch { sketch: definition } = &node.definition else {
                        return Err("Counterbore 输入必须是 Sketch 特征。".into());
                    };
                    let crate::cad::SketchEntityGeometry::Circle { radius, .. } = &definition.entities[0].geometry else {
                        return Err("Counterbore 输入必须是单圆草图。".into());
                    };
                    let crate::cad::ParameterValue::Scalar { value: radius_mm, unit: crate::cad::ParameterUnit::Millimeter } = radius else {
                        return Err("Counterbore 圆半径必须是毫米数值。".into());
                    };
                    *radius_mm * 2.0
                };
                session.create_counterbore_for_hole(&body, &hole_id, diameter_mm, self.distance_or_angle)?;
            }
            _ => return Err("实体特征操作类型无效。".into()),
        }
        NativeCadContextSnapshot::capture(session)
    }
}


/// Approval-gated native topology modifier. References must belong to the
/// Body's current Tip and are revalidated by the OCCT-backed modeling path.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeTopologyModifierProposal {
    pub document_id: String,
    pub expected_revision: u64,
    pub body_id: String,
    pub source_feature_id: String,
    pub operation: String,
    pub references: Vec<crate::cad::TopologyReference>,
    pub value_mm: f64,
    approved: bool,
}

impl NativeTopologyModifierProposal {
    pub fn new(
        session: &NativeModelingSession,
        body_id: impl Into<String>,
        source_feature_id: impl Into<String>,
        operation: impl Into<String>,
        references: Vec<crate::cad::TopologyReference>,
        value_mm: f64,
    ) -> Result<Self, String> {
        let body_id = body_id.into();
        let source_feature_id = source_feature_id.into();
        let operation = operation.into();
        if !value_mm.is_finite() || value_mm <= 0.0 || value_mm > 1.0e6 {
            return Err("Fillet 半径、Chamfer 距离或 Shell 壁厚必须是有限正毫米数值，且不超过 1,000,000。".into());
        }
        if references.is_empty() || references.len() > 64 {
            return Err("拓扑选择必须包含 1 至 64 个持久引用。".into());
        }
        let body = crate::cad::BodyId::new(body_id.clone());
        let source = FeatureId::new(source_feature_id.clone());
        let tip = session.document.bodies.get(&body)
            .and_then(|item| item.tip.as_ref())
            .ok_or_else(|| format!("Body '{}' 没有实体 Tip。", body_id))?;
        if tip != &source {
            return Err("拓扑引用的 source_feature 必须是目标 Body 当前 Tip。请重新 inspect。".into());
        }
        let expected_kind = match operation.as_str() {
            "fillet" | "chamfer" => crate::cad::TopologyReferenceKind::Edge,
            "shell" => crate::cad::TopologyReferenceKind::Face,
            _ => return Err("拓扑修改操作仅支持 fillet/chamfer/shell。".into()),
        };
        if references.iter().any(|reference|
            reference.source_feature != source || reference.kind != expected_kind
                || reference.persistent_name.trim().is_empty()
        ) {
            return Err("拓扑引用类型或来源 Feature 与操作不匹配。".into());
        }
        let unique: std::collections::HashSet<_> =
            references.iter().map(|reference| reference.persistent_name.as_str()).collect();
        if unique.len() != references.len() {
            return Err("拓扑引用包含重复 Token。".into());
        }
        // Resolve the entire selection now. Ambiguous/stale references are
        // rejected before a proposal can be presented for approval.
        let solid = session.current_body_solid(&body)?;
        match expected_kind {
            crate::cad::TopologyReferenceKind::Edge =>
                crate::cad::resolve_edge_references(&source, &solid, &references).map_err(|e| format!("Edge 引用无法完整解析：{e}"))?,
            crate::cad::TopologyReferenceKind::Face =>
                crate::cad::resolve_face_references(&source, &solid, &references).map_err(|e| format!("Face 引用无法完整解析：{e}"))?,
            crate::cad::TopologyReferenceKind::Vertex =>
                return Err("当前拓扑修改工具不接受 Vertex 引用。".into()),
        };
        Ok(Self {
            document_id: session.document.id.clone(),
            expected_revision: session.document.revision,
            body_id,
            source_feature_id,
            operation,
            references,
            value_mm,
            approved: false,
        })
    }

    pub fn approve(&mut self) { self.approved = true; }
    pub fn is_approved(&self) -> bool { self.approved }

    pub fn apply(&self, session: &mut NativeModelingSession) -> Result<NativeCadContextSnapshot, String> {
        if !self.approved { return Err("原生拓扑修改提案尚未获得用户批准。".into()); }
        if session.document.id != self.document_id || session.document.revision != self.expected_revision {
            return Err("原生文档已变化，拓扑修改提案已过期；请重新 inspect 并生成提案。".into());
        }
        let body = crate::cad::BodyId::new(self.body_id.clone());
        let source = FeatureId::new(self.source_feature_id.clone());
        if session.document.bodies.get(&body).and_then(|item| item.tip.as_ref()) != Some(&source) {
            return Err("目标 Body Tip 已变化，拒绝应用旧拓扑引用。".into());
        }
        match self.operation.as_str() {
            "fillet" => { session.create_fillet_on_body(&body, &self.references, self.value_mm)?; }
            "chamfer" => { session.create_chamfer_on_body(&body, &self.references, self.value_mm)?; }
            "shell" => { session.create_shell_on_body(&body, &self.references, self.value_mm)?; }
            _ => return Err("拓扑修改操作类型无效。".into()),
        }
        NativeCadContextSnapshot::capture(session)
    }
}


#[cfg(test)]
mod sketch_solid_proposal_tests {
    use super::*;

    #[test]
    fn sketch_solid_proposal_is_revision_bound_and_requires_approval() {
        let mut session = NativeModelingSession::new();
        let body = session.create_body("agent-solid-body", "Agent Body").unwrap();
        let sketch_id = FeatureId::new("agent-solid-sketch");
        let sketch = crate::cad::parse_profile_text(
            "L,0,0,20,0\nL,20,0,20,10\nL,20,10,0,10\nL,0,10,0,0"
        ).unwrap();
        session.create_sketch_on_body(&body, sketch_id.clone(), "Profile", sketch).unwrap();
        let mut proposal = NativeSketchSolidProposal::new(
            &session, body.0.clone(), sketch_id.0.clone(), "extrude",
            12.0, false, None, None,
        ).unwrap();
        assert!(!proposal.is_approved());
        assert!(proposal.apply(&mut session).is_err());
        proposal.approve();
        session.create_body("revision-change", "Revision Change").unwrap();
        let error = proposal.apply(&mut session).unwrap_err();
        assert!(error.contains("已变化"));
        assert!(session.document.bodies[&body].tip.is_none());
    }

    #[test]
    fn approved_sketch_solid_proposal_creates_one_native_extrude_feature() {
        let mut session = NativeModelingSession::new();
        let body = session.create_body("agent-solid-success", "Agent Solid").unwrap();
        let sketch_id = FeatureId::new("agent-solid-success-sketch");
        let sketch = crate::cad::parse_profile_text(
            "L,0,0,20,0\nL,20,0,20,10\nL,20,10,0,10\nL,0,10,0,0"
        ).unwrap();
        session.create_sketch_on_body(&body, sketch_id.clone(), "Profile", sketch).unwrap();
        let mut proposal = NativeSketchSolidProposal::new(
            &session, body.0.clone(), sketch_id.0.clone(), "extrude",
            15.0, false, None, None,
        ).unwrap();
        proposal.approve();
        let snapshot = proposal.apply(&mut session).unwrap();
        assert_eq!(snapshot.document_id, session.document.id);
        assert!(session.document.bodies[&body].tip.is_some());
        assert_eq!(
            session.document.features.values()
                .filter(|node| node.body == body && matches!(&node.definition, FeatureDefinition::Sketch { .. }))
                .count(),
            1,
            "Extrude must reference the existing Sketch rather than clone it"
        );
        assert_eq!(
            session.document.features.values()
                .filter(|node| node.body == body && matches!(&node.definition, FeatureDefinition::Extrude { profile, .. } if profile == &sketch_id))
                .count(),
            1,
            "native Extrude must reference the original Sketch Feature ID"
        );
    }


    #[test]
    fn approved_hole_sketch_proposal_creates_native_parametric_hole() {
        let mut session = NativeModelingSession::new();
        let body = session.create_body("agent-hole-body", "Hole Body").unwrap();
        let base_sketch_id = FeatureId::new("agent-hole-base-sketch");
        let base_sketch = crate::cad::parse_profile_text(
            "L,0,0,20,0\nL,20,0,20,10\nL,20,10,0,10\nL,0,10,0,0"
        ).unwrap();
        session.create_sketch_on_body(&body, base_sketch_id.clone(), "Base", base_sketch).unwrap();
        session.create_extrude_from_sketch_feature(&body, &base_sketch_id, 8.0, false).unwrap();
        let circle_id = FeatureId::new("agent-hole-circle");
        let circle_sketch = crate::cad::SketchDefinition {
            plane: crate::cad::SketchPlane::GlobalXy,
            entities: vec![crate::cad::SketchEntity {
                id: "hole-circle".into(),
                geometry: crate::cad::SketchEntityGeometry::Circle {
                    center: [10.0, 5.0],
                    radius: crate::cad::ParameterValue::Scalar {
                        value: 2.0,
                        unit: crate::cad::ParameterUnit::Millimeter,
                    },
                },
            }],
            constraints: Vec::new(),
        };
        session.create_sketch_on_body(&body, circle_id.clone(), "Hole Profile", circle_sketch).unwrap();
        let mut proposal = NativeSketchSolidProposal::new(
            &session, body.0.clone(), circle_id.0.clone(), "hole", 6.0,
            false, None, Some(crate::cad::PocketExtent::Blind),
        ).unwrap();
        assert!(proposal.apply(&mut session).is_err());
        proposal.approve();
        NativeSketchSolidProposal::apply(&proposal, &mut session).unwrap();
        let hole_id = session.document.bodies[&body].tip.clone().unwrap();
        assert!(matches!(
            &session.document.features[&hole_id].definition,
            FeatureDefinition::Hole {
                center,
                diameter: crate::cad::ParameterValue::Scalar { value: diameter, .. },
                depth: crate::cad::ParameterValue::Scalar { value: depth, .. },
                extent: crate::cad::PocketExtent::Blind,
                ..
            } if *center == [10.0, 5.0] && *diameter == 4.0 && *depth == 6.0
        ));
    }

    #[test]
    fn approved_countersink_sketch_proposal_creates_native_conical_feature() {
        let mut session = NativeModelingSession::new();
        let body = session.create_body("agent-countersink-body", "Countersink Body").unwrap();
        let base_sketch_id = FeatureId::new("agent-countersink-base-sketch");
        let base_sketch = crate::cad::parse_profile_text(
            "L,0,0,20,0\nL,20,0,20,10\nL,20,10,0,10\nL,0,10,0,0"
        ).unwrap();
        session.create_sketch_on_body(&body, base_sketch_id.clone(), "Base", base_sketch).unwrap();
        session.create_extrude_from_sketch_feature(&body, &base_sketch_id, 8.0, false).unwrap();
        session.create_hole_on_body(
            &body, [10.0, 5.0], 4.0, 6.0, crate::cad::PocketExtent::Blind,
        ).unwrap();
        let hole_id = session.document.bodies[&body].tip.clone().unwrap();
        let circle_id = FeatureId::new("agent-countersink-circle");
        let circle_sketch = crate::cad::SketchDefinition {
            plane: crate::cad::SketchPlane::GlobalXy,
            entities: vec![crate::cad::SketchEntity {
                id: "countersink-circle".into(),
                geometry: crate::cad::SketchEntityGeometry::Circle {
                    center: [10.0, 5.0],
                    radius: crate::cad::ParameterValue::Scalar {
                        value: 4.0,
                        unit: crate::cad::ParameterUnit::Millimeter,
                    },
                },
            }],
            constraints: Vec::new(),
        };
        session.create_sketch_on_body(&body, circle_id.clone(), "Countersink Diameter", circle_sketch).unwrap();
        let mut proposal = NativeSketchSolidProposal::new(
            &session, body.0.clone(), circle_id.0.clone(), "countersink", 90.0,
            false, None, None,
        ).unwrap();
        assert!(proposal.apply(&mut session).is_err());
        proposal.approve();
        NativeSketchSolidProposal::apply(&proposal, &mut session).unwrap();
        let countersink_id = session.document.bodies[&body].tip.clone().unwrap();
        assert!(matches!(
            &session.document.features[&countersink_id].definition,
            FeatureDefinition::Countersink {
                target, center,
                outer_diameter: crate::cad::ParameterValue::Scalar { value: outer_diameter, .. },
                included_angle: crate::cad::ParameterValue::Scalar { value: included_angle, .. },
                ..
            } if target == &hole_id && *center == [10.0, 5.0]
                && *outer_diameter == 8.0 && *included_angle == 90.0
        ));
    }

    #[test]
    fn approved_counterbore_sketch_proposal_creates_native_occt_feature() {
        let mut session = NativeModelingSession::new();
        let body = session.create_body("agent-counterbore-body", "Counterbore Body").unwrap();
        let base_sketch_id = FeatureId::new("agent-counterbore-base-sketch");
        let base_sketch = crate::cad::parse_profile_text(
            "L,0,0,20,0\nL,20,0,20,10\nL,20,10,0,10\nL,0,10,0,0"
        ).unwrap();
        session.create_sketch_on_body(&body, base_sketch_id.clone(), "Base", base_sketch).unwrap();
        session.create_extrude_from_sketch_feature(&body, &base_sketch_id, 8.0, false).unwrap();
        session.create_hole_on_body(
            &body, [10.0, 5.0], 4.0, 6.0, crate::cad::PocketExtent::Blind,
        ).unwrap();
        let hole_id = session.document.bodies[&body].tip.clone().unwrap();
        let circle_id = FeatureId::new("agent-counterbore-circle");
        let circle_sketch = crate::cad::SketchDefinition {
            plane: crate::cad::SketchPlane::GlobalXy,
            entities: vec![crate::cad::SketchEntity {
                id: "counterbore-circle".into(),
                geometry: crate::cad::SketchEntityGeometry::Circle {
                    center: [10.0, 5.0],
                    radius: crate::cad::ParameterValue::Scalar {
                        value: 4.0,
                        unit: crate::cad::ParameterUnit::Millimeter,
                    },
                },
            }],
            constraints: Vec::new(),
        };
        session.create_sketch_on_body(&body, circle_id.clone(), "Counterbore Profile", circle_sketch).unwrap();
        let mut proposal = NativeSketchSolidProposal::new(
            &session, body.0.clone(), circle_id.0.clone(), "counterbore", 2.0,
            false, None, None,
        ).unwrap();
        let revision = session.document.revision;
        assert!(proposal.apply(&mut session).is_err());
        proposal.approve();
        NativeSketchSolidProposal::apply(&proposal, &mut session).unwrap();
        assert!(session.document.revision > revision);
        let counterbore_id = session.document.bodies[&body].tip.clone().unwrap();
        assert!(matches!(
            &session.document.features[&counterbore_id].definition,
            FeatureDefinition::Counterbore { target, center, diameter: crate::cad::ParameterValue::Scalar { value: 8.0, .. }, .. }
                if target == &hole_id && *center == [10.0, 5.0]
        ));
    }

    #[test]
    fn datum_backed_sketch_proposal_solves_and_preserves_stable_plane_reference() {
        let mut session = NativeModelingSession::new();
        let body = session.create_body("datum-sketch-body", "Datum Sketch Body").unwrap();
        session.create_datum_plane(crate::cad::DatumPlane {
            id: "offset-profile-plane".into(),
            name: "Offset Profile Plane".into(),
            origin: [0.0, 0.0, 25.0],
            u_axis: [1.0, 0.0, 0.0],
            v_axis: [0.0, 1.0, 0.0],
        }).unwrap();
        let sketch = SketchDefinition {
            plane: crate::cad::SketchPlane::Datum("offset-profile-plane".into()),
            entities: vec![SketchEntity {
                id: "datum-origin".into(),
                geometry: SketchEntityGeometry::Point { position: [0.0, 0.0] },
            }],
            constraints: Vec::new(),
        };
        let mut proposal = NativeSketchCreationProposal::new(
            &session, body.0.clone(), "datum-profile-sketch", "Datum Profile", sketch,
        ).unwrap();
        assert!(!proposal.is_approved());
        proposal.approve();
        proposal.apply(&mut session).unwrap();
        let node = &session.document.features[&FeatureId::new("datum-profile-sketch")];
        match &node.definition {
            FeatureDefinition::Sketch { sketch } => {
                assert!(matches!(&sketch.plane, crate::cad::SketchPlane::Datum(id) if id == "offset-profile-plane"));
            }
            _ => panic!("expected native Sketch feature"),
        }
        let resolved = session.document.resolved_datum_plane("offset-profile-plane").unwrap();
        assert_eq!(resolved.origin, [0.0, 0.0, 25.0]);
        let context = NativeCadContextSnapshot::capture(&session).unwrap();
        assert!(context.datum_planes.iter().any(|plane| plane.id == "offset-profile-plane"));
        let captured_sketch = context.sketches.iter()
            .find(|item| item.feature_id == "datum-profile-sketch").unwrap();
        assert!(captured_sketch.solve_error.is_none(),
            "inspection must solve a Datum-backed Sketch in its resolved frame");
        assert!(captured_sketch.solve_report.is_some());
    }

    #[test]
    fn topology_modifier_proposal_is_revision_bound_and_requires_approval() {
        let mut session = NativeModelingSession::new();
        let body = session.create_body("topology-proposal-body", "Topology Proposal Body").unwrap();
        let sketch_id = FeatureId::new("topology-proposal-sketch");
        let sketch = crate::cad::parse_profile_text(
            "L,0,0,20,0\nL,20,0,20,10\nL,20,10,0,10\nL,0,10,0,0"
        ).unwrap();
        session.create_sketch_on_body(&body, sketch_id.clone(), "Profile", sketch).unwrap();
        session.create_extrude_from_sketch_feature(&body, &sketch_id, 12.0, false).unwrap();
        let source = session.document.bodies[&body].tip.clone().unwrap();
        let solid = session.current_body_solid(&body).unwrap();
        let edge = solid.iter_edge().next().unwrap();
        let reference = crate::cad::capture_edge_reference(source.clone(), edge).unwrap();
        let mut proposal = NativeTopologyModifierProposal::new(
            &session, body.0.clone(), source.0.clone(), "fillet", vec![reference], 1.0,
        ).unwrap();
        assert!(!proposal.is_approved());
        assert!(proposal.apply(&mut session).is_err());
        proposal.approve();
        session.create_body("topology-revision-change", "Revision Change").unwrap();
        let error = proposal.apply(&mut session).unwrap_err();
        assert!(error.contains("已变化"));
        assert_eq!(session.document.bodies[&body].tip.as_ref(), Some(&source));
    }

}
