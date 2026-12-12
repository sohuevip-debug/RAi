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
