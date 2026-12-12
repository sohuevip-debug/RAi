//! Mechanical design lifecycle primitives inspired by production engineering-agent workflows.
//!
//! This module is deliberately independent of providers, FreeCAD, cad-IR, and OCCT.
//! It records engineering intent and review/evidence state; geometry is still created
//! exclusively through RAi's native CAD command/session boundary.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequirementUnit {
    Millimeter,
    Centimeter,
    Meter,
    Inch,
}

impl RequirementUnit {
    pub fn to_mm(self, value: f64) -> f64 {
        match self {
            Self::Millimeter => value,
            Self::Centimeter => value * 10.0,
            Self::Meter => value * 1000.0,
            Self::Inch => value * 25.4,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub unit: RequirementUnit,
}

impl Envelope {
    pub fn dimensions_mm(&self) -> [f64; 3] {
        [
            self.unit.to_mm(self.x),
            self.unit.to_mm(self.y),
            self.unit.to_mm(self.z),
        ]
    }

    fn validate(&self) -> Result<(), String> {
        let dimensions = self.dimensions_mm();
        if dimensions.iter().any(|v| !v.is_finite() || *v <= 0.0 || *v > 1_000_000.0) {
            return Err("外形尺寸必须是有限正数，且换算后不超过 1,000,000 mm。".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngineeringInterface {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub reference: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignLoad {
    pub name: String,
    pub value: f64,
    pub unit: String,
    #[serde(default)]
    pub direction: Option<[f64; 3]>,
    #[serde(default)]
    pub condition: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct EngineeringRequirements {
    pub purpose: String,
    #[serde(default)]
    pub sequence_of_operation: Option<String>,
    #[serde(default)]
    pub envelope: Option<Envelope>,
    #[serde(default)]
    pub interfaces: Vec<EngineeringInterface>,
    #[serde(default)]
    pub loads: Vec<DesignLoad>,
    #[serde(default)]
    pub motion: Option<String>,
    #[serde(default)]
    pub material: Option<String>,
    #[serde(default)]
    pub environment: Option<String>,
    #[serde(default)]
    pub standards: Vec<String>,
    #[serde(default)]
    pub manufacturing_process: Option<String>,
    #[serde(default)]
    pub maintenance_constraints: Option<String>,
    #[serde(default)]
    pub safety_constraints: Vec<String>,
    #[serde(default)]
    pub acceptance_criteria: Vec<String>,
    #[serde(default)]
    pub unresolved_questions: Vec<String>,
}

impl EngineeringRequirements {
    /// Validate facts that RAi can check without inventing missing engineering data.
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();
        if self.purpose.trim().is_empty() {
            errors.push("必须说明设计用途。".into());
        }
        if let Some(envelope) = &self.envelope {
            if let Err(error) = envelope.validate() {
                errors.push(error);
            }
        }
        for (index, load) in self.loads.iter().enumerate() {
            if !load.value.is_finite() || load.unit.trim().is_empty() {
                errors.push(format!("载荷 {} 必须具有有限数值和明确单位。", index + 1));
            }
            if let Some(direction) = load.direction {
                if direction.iter().any(|v| !v.is_finite())
                    || direction.iter().map(|v| v * v).sum::<f64>() <= 1.0e-18
                {
                    errors.push(format!("载荷 {} 的方向向量无效。", index + 1));
                }
            }
        }
        if self.acceptance_criteria.iter().any(|v| v.trim().is_empty()) {
            errors.push("验收准则不能包含空条目。".into());
        }
        if errors.is_empty() { Ok(()) } else { Err(errors) }
    }

    pub fn is_ready_for_review(&self) -> bool {
        self.validate().is_ok() && self.unresolved_questions.iter().all(|q| q.trim().is_empty())
            && self.unresolved_questions.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesignSessionStatus {
    Draft,
    AwaitingReview,
    Approved,
    Rejected,
    Applied,
    Validated,
    Stale,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignReview {
    pub reviewer: String,
    pub approved: bool,
    pub comment: String,
    pub requirements_revision: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ValidationEvidence {
    pub id: String,
    pub validator: String,
    pub summary: String,
    pub passed: bool,
    pub document_id: String,
    pub document_revision: u64,
    /// SHA-256 of the exact serialized native model snapshot supplied by the caller.
    pub model_sha256: String,
    pub report_reference: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignSession {
    pub id: String,
    pub title: String,
    pub status: DesignSessionStatus,
    pub requirements: EngineeringRequirements,
    pub requirements_revision: u64,
    pub review: Option<DesignReview>,
    pub target_document_id: Option<String>,
    pub applied_document_revision: Option<u64>,
    pub applied_model_sha256: Option<String>,
    pub validation_evidence: Vec<ValidationEvidence>,
}

impl DesignSession {
    pub fn new(id: impl Into<String>, title: impl Into<String>, requirements: EngineeringRequirements) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            status: DesignSessionStatus::Draft,
            requirements,
            requirements_revision: 0,
            review: None,
            target_document_id: None,
            applied_document_revision: None,
            applied_model_sha256: None,
            validation_evidence: Vec::new(),
        }
    }

    pub fn update_requirements(&mut self, requirements: EngineeringRequirements) -> Result<(), String> {
        if matches!(self.status, DesignSessionStatus::Applied | DesignSessionStatus::Validated) {
            return Err("设计已应用；请创建新会话或显式回退到草稿后再修改要求。".into());
        }
        self.requirements = requirements;
        self.requirements_revision = self.requirements_revision.saturating_add(1);
        self.review = None;
        self.status = DesignSessionStatus::Draft;
        Ok(())
    }

    pub fn submit_for_review(&mut self) -> Result<(), Vec<String>> {
        if self.status != DesignSessionStatus::Draft {
            return Err(vec!["只有草稿状态的设计会话可以提交评审。".into()]);
        }
        self.requirements.validate()?;
        if !self.requirements.unresolved_questions.is_empty() {
            return Err(self.requirements.unresolved_questions.iter()
                .map(|q| format!("待澄清：{q}")).collect());
        }
        self.status = DesignSessionStatus::AwaitingReview;
        Ok(())
    }

    pub fn record_review(&mut self, reviewer: impl Into<String>, approved: bool, comment: impl Into<String>) -> Result<(), String> {
        if self.status != DesignSessionStatus::AwaitingReview {
            return Err("当前会话不在待评审状态。".into());
        }
        let reviewer = reviewer.into();
        if reviewer.trim().is_empty() {
            return Err("评审人不能为空。".into());
        }
        self.review = Some(DesignReview {
            reviewer,
            approved,
            comment: comment.into(),
            requirements_revision: self.requirements_revision,
        });
        self.status = if approved { DesignSessionStatus::Approved } else { DesignSessionStatus::Rejected };
        Ok(())
    }

    pub fn mark_applied(
        &mut self,
        document_id: impl Into<String>,
        document_revision: u64,
        model_sha256: impl Into<String>,
    ) -> Result<(), String> {
        if self.status != DesignSessionStatus::Approved {
            return Err("只有已批准的设计会话可以应用到 CAD 文档。".into());
        }
        let document_id = document_id.into();
        let model_sha256 = model_sha256.into();
        if document_id.trim().is_empty() || model_sha256.trim().is_empty() {
            return Err("应用记录必须绑定文档 ID 和模型 SHA-256。".into());
        }
        self.target_document_id = Some(document_id);
        self.applied_document_revision = Some(document_revision);
        self.applied_model_sha256 = Some(model_sha256);
        self.validation_evidence.clear();
        self.status = DesignSessionStatus::Applied;
        Ok(())
    }

    pub fn add_validation_evidence(&mut self, evidence: ValidationEvidence) -> Result<(), String> {
        if self.status != DesignSessionStatus::Applied && self.status != DesignSessionStatus::Validated {
            return Err("只有已应用的设计会话可以记录模型验证证据。".into());
        }
        if Some(evidence.document_id.as_str()) != self.target_document_id.as_deref()
            || Some(evidence.document_revision) != self.applied_document_revision
            || Some(evidence.model_sha256.as_str()) != self.applied_model_sha256.as_deref()
        {
            self.status = DesignSessionStatus::Stale;
            return Err("验证证据与当前应用的文档版本或模型 SHA-256 不一致；证据已拒绝。".into());
        }
        if evidence.id.trim().is_empty() || evidence.validator.trim().is_empty()
            || evidence.model_sha256.trim().is_empty()
        {
            return Err("验证证据缺少 ID、验证器或模型 SHA-256。".into());
        }
        self.validation_evidence.push(evidence);
        self.status = if self.validation_evidence.iter().all(|item| item.passed) {
            DesignSessionStatus::Validated
        } else {
            DesignSessionStatus::Applied
        };
        Ok(())
    }

    /// Invalidate evidence as soon as the native document changes.
    pub fn observe_document_revision(&mut self, document_id: &str, revision: u64, model_sha256: &str) {
        let changed = self.target_document_id.as_deref() == Some(document_id)
            && (self.applied_document_revision != Some(revision)
                || self.applied_model_sha256.as_deref() != Some(model_sha256));
        if changed && matches!(self.status, DesignSessionStatus::Applied | DesignSessionStatus::Validated) {
            self.status = DesignSessionStatus::Stale;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LessonDecision {
    Proposed,
    Accepted,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesignLessonCandidate {
    pub id: String,
    pub reusable_problem: String,
    pub design_decision: String,
    pub evidence_ids: Vec<String>,
    pub applicability: String,
    pub prevention_action: String,
    pub search_terms: Vec<String>,
    pub decision: LessonDecision,
}

impl DesignLessonCandidate {
    pub fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();
        for (label, value) in [
            ("可复用问题", &self.reusable_problem),
            ("设计决策", &self.design_decision),
            ("适用范围", &self.applicability),
            ("预防措施", &self.prevention_action),
        ] {
            if value.trim().is_empty() { errors.push(format!("{label}不能为空。")); }
        }
        if self.evidence_ids.is_empty() { errors.push("设计经验必须关联至少一条验证证据。".into()); }
        if self.search_terms.is_empty() { errors.push("设计经验必须包含检索关键词。".into()); }
        if errors.is_empty() { Ok(()) } else { Err(errors) }
    }

    pub fn accept(&mut self) -> Result<(), Vec<String>> {
        self.validate()?;
        self.decision = LessonDecision::Accepted;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn requirements() -> EngineeringRequirements {
        EngineeringRequirements {
            purpose: "支撑设备安装".into(),
            envelope: Some(Envelope { x: 100.0, y: 80.0, z: 40.0, unit: RequirementUnit::Millimeter }),
            acceptance_criteria: vec!["外形尺寸满足包络".into()],
            ..Default::default()
        }
    }

    #[test]
    fn review_and_apply_require_explicit_approval() {
        let mut session = DesignSession::new("ds-1", "支架", requirements());
        assert!(session.mark_applied("doc-1", 1, "abc").is_err());
        session.submit_for_review().unwrap();
        session.record_review("reviewer", true, "通过").unwrap();
        session.mark_applied("doc-1", 7, "sha256-a").unwrap();
        assert_eq!(session.status, DesignSessionStatus::Applied);
    }

    #[test]
    fn changed_model_invalidates_validation_state() {
        let mut session = DesignSession::new("ds-2", "支架", requirements());
        session.submit_for_review().unwrap();
        session.record_review("reviewer", true, "").unwrap();
        session.mark_applied("doc-1", 7, "sha256-a").unwrap();
        session.add_validation_evidence(ValidationEvidence {
            id: "e-1".into(), validator: "occt-brep".into(), summary: "B-Rep valid".into(),
            passed: true, document_id: "doc-1".into(), document_revision: 7,
            model_sha256: "sha256-a".into(), report_reference: None,
        }).unwrap();
        assert_eq!(session.status, DesignSessionStatus::Validated);
        session.observe_document_revision("doc-1", 8, "sha256-b");
        assert_eq!(session.status, DesignSessionStatus::Stale);
    }

    #[test]
    fn unresolved_questions_block_review() {
        let mut req = requirements();
        req.unresolved_questions.push("材料牌号？".into());
        let mut session = DesignSession::new("ds-3", "支架", req);
        assert!(session.submit_for_review().is_err());
        assert_eq!(session.status, DesignSessionStatus::Draft);
    }
}
