//! Safe, revision-bound native CAD context and edit proposals for AI agents.
//! This is an adapter over the existing Feature Tree and NativeModelingSession APIs;
//! it never creates geometry outside the native OCCT-backed evaluator.
use crate::cad::{FeatureId, NativeModelingSession};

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeCadContextSnapshot {
    pub document_id: String,
    pub document_name: String,
    pub document_revision: u64,
    pub length_unit: String,
    pub bodies: Vec<NativeBodyContext>,
    pub features: Vec<NativeFeatureContext>,
    pub named_parameters: Vec<(String, String)>,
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
        Ok(Self {
            document_id: document.id.clone(),
            document_name: document.name.clone(),
            document_revision: document.revision,
            length_unit: format!("{:?}", document.length_unit),
            bodies,
            features,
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
                if !matches!(field.as_str(), "distance" | "angle" | "depth" | "spacing" | "radius" | "thickness") {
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
            if !matches!(field.as_str(), "distance" | "angle" | "depth" | "spacing" | "radius" | "thickness") {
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
            named_parameters: vec![],
        };
        assert!(NativeEditProposal::new(
            &context,
            NativeEditTarget::NamedParameter { name: "width".into() },
            "  ",
        ).is_err());
    }
}
