//! Append-only drawing approval and release records.
//!
//! A release ledger commits to the exact spec, resolved plan, audit findings,
//! and exported artifact bytes. Events form a SHA-256 hash chain so edits and
//! reordering are detectable; truncation requires comparison with an externally
//! retained head digest because this ledger is not a trusted timestamp service.
//! This is tamper-evident evidence, not a digital signature or trusted timestamp.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{DrawingPlan, DrawingSpec};
use super::projection::ProjectionResult;

const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseStage {
    Checked,
    Approved,
    Released,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseAction {
    Check,
    Approve,
    Release,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseEvent {
    pub sequence: u64,
    pub action: ReleaseAction,
    pub actor: String,
    /// Caller-supplied RFC 3339 timestamp. It is recorded, not independently trusted.
    pub timestamp: String,
    pub evidence_sha256: String,
    pub previous_event_sha256: Option<String>,
    pub event_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ReleaseEventPayload<'a> {
    sequence: u64,
    action: ReleaseAction,
    actor: &'a str,
    timestamp: &'a str,
    evidence_sha256: &'a str,
    previous_event_sha256: &'a Option<String>,
}

/// Fields are private to prevent ordinary callers from editing a committed
/// package in place. Deserialize untrusted ledgers only after verify_integrity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrawingReleaseLedger {
    schema_version: u32,
    drawing_id: String,
    model_document_id: String,
    model_revision: u64,
    spec_sha256: String,
    plan_sha256: String,
    audit_sha256: String,
    artifact_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gdt_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    annotations_sha256: Option<String>,
    events: Vec<ReleaseEvent>,
}

fn sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn event_hash(
    sequence: u64,
    action: ReleaseAction,
    actor: &str,
    timestamp: &str,
    evidence_sha256: &str,
    previous_event_sha256: &Option<String>,
) -> Result<String, String> {
    let payload = ReleaseEventPayload {
        sequence, action, actor, timestamp, evidence_sha256, previous_event_sha256,
    };
    let bytes = serde_json::to_vec(&payload)
        .map_err(|error| format!("cannot serialize release event: {error}"))?;
    Ok(sha256(&bytes))
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

impl DrawingReleaseLedger {
    /// Create a checked release candidate only from a complete plan with no
    /// error-severity findings. The artifact is committed byte-for-byte.
    pub fn create_checked(
        spec: &DrawingSpec,
        plan: &DrawingPlan,
        artifact: &[u8],
        projections: &[ProjectionResult],
        checker: &str,
        timestamp: &str,
    ) -> Result<Self, String> {
        if checker.trim().is_empty() || timestamp.trim().is_empty() {
            return Err("checker and timestamp are required".into());
        }
        if artifact.is_empty() {
            return Err("cannot check an empty drawing artifact".into());
        }
        if spec.id != plan.drawing_id
            || spec.model_document_id != plan.model_document_id
            || spec.model_revision != plan.model_revision
        {
            return Err("drawing spec and plan identity/revision do not match".into());
        }
        if !plan.is_complete() {
            return Err("cannot check an incomplete drawing plan".into());
        }
        let audit_findings = super::validation::audit_drawing_plan(spec, plan, projections);
        if audit_findings.iter().any(|finding| finding.severity == super::ProblemSeverity::Error) {
            return Err("drawing pre-release audit contains error-severity findings".into());
        }

        let spec_bytes = serde_json::to_vec(spec)
            .map_err(|error| format!("cannot serialize drawing spec: {error}"))?;
        let plan_bytes = serde_json::to_vec(plan)
            .map_err(|error| format!("cannot serialize drawing plan: {error}"))?;
        let audit_bytes = serde_json::to_vec(audit_findings)
            .map_err(|error| format!("cannot serialize drawing audit: {error}"))?;
        let spec_sha256 = sha256(&spec_bytes);
        let plan_sha256 = sha256(&plan_bytes);
        let audit_sha256 = sha256(&audit_bytes);
        let artifact_sha256 = sha256(artifact);

        let mut ledger = Self {
            schema_version: SCHEMA_VERSION,
            drawing_id: spec.id.clone(),
            model_document_id: spec.model_document_id.clone(),
            model_revision: spec.model_revision,
            spec_sha256,
            plan_sha256,
            audit_sha256: audit_sha256.clone(),
            artifact_sha256,
            gdt_sha256: None,
            annotations_sha256: None,
            events: Vec::new(),
        };
        ledger.append(ReleaseAction::Check, checker, timestamp, audit_sha256)?;
        Ok(ledger)
    }

    pub fn approve(&mut self, approver: &str, timestamp: &str) -> Result<(), String> {
        let checker = self.events.first().map(|event| event.actor.as_str()).unwrap_or("");
        if approver.trim().is_empty() || approver == checker {
            return Err("approval requires a non-empty approver distinct from the checker".into());
        }
        self.append(ReleaseAction::Approve, approver, timestamp, self.plan_sha256.clone())
    }

    pub fn release(&mut self, releaser: &str, timestamp: &str) -> Result<(), String> {
        self.append(ReleaseAction::Release, releaser, timestamp, self.artifact_sha256.clone())
    }

    fn append(
        &mut self,
        action: ReleaseAction,
        actor: &str,
        timestamp: &str,
        evidence_sha256: String,
    ) -> Result<(), String> {
        if actor.trim().is_empty() || timestamp.trim().is_empty() || !valid_digest(&evidence_sha256) {
            return Err("release event requires actor, timestamp, and a SHA-256 evidence digest".into());
        }
        let expected = match (self.stage(), action) {
            (None, ReleaseAction::Check) => true,
            (Some(ReleaseStage::Checked), ReleaseAction::Approve) => true,
            (Some(ReleaseStage::Approved), ReleaseAction::Release) => true,
            _ => false,
        };
        if !expected {
            return Err(format!("invalid release transition from {:?} via {:?}", self.stage(), action));
        }
        let sequence = self.events.len() as u64;
        let previous_event_sha256 = self.events.last().map(|event| event.event_sha256.clone());
        let digest = event_hash(sequence, action, actor, timestamp, &evidence_sha256, &previous_event_sha256)?;
        self.events.push(ReleaseEvent {
            sequence, action, actor: actor.to_owned(), timestamp: timestamp.to_owned(),
            evidence_sha256, previous_event_sha256, event_sha256: digest,
        });
        Ok(())
    }

    pub fn stage(&self) -> Option<ReleaseStage> {
        match self.events.last().map(|event| event.action) {
            Some(ReleaseAction::Check) => Some(ReleaseStage::Checked),
            Some(ReleaseAction::Approve) => Some(ReleaseStage::Approved),
            Some(ReleaseAction::Release) => Some(ReleaseStage::Released),
            None => None,
        }
    }

    pub fn drawing_id(&self) -> &str { &self.drawing_id }
    pub fn model_document_id(&self) -> &str { &self.model_document_id }
    pub fn model_revision(&self) -> u64 { self.model_revision }
    pub fn artifact_sha256(&self) -> &str { &self.artifact_sha256 }
    pub fn events(&self) -> &[ReleaseEvent] { &self.events }

    /// Return the chain head for storage in an independent, access-controlled
    /// audit system. The external anchor is what makes tail deletion detectable.
    pub fn head_digest(&self) -> Option<&str> {
        self.events.last().map(|event| event.event_sha256.as_str())
    }

    /// Verify against a chain-head digest retained outside this package.
    /// This is the required check for detecting deletion of trailing events.
    pub fn verify_external_anchor(&self, expected_head_sha256: &str) -> Result<(), String> {
        self.verify_integrity()?;
        if !valid_digest(expected_head_sha256)
            || self.head_digest() != Some(expected_head_sha256)
        {
            return Err("release ledger does not match the independently retained chain-head digest".into());
        }
        Ok(())
    }

    /// Verify the ledger against the actual current inputs and exported bytes.
    pub fn verify_package(
        &self,
        spec: &DrawingSpec,
        plan: &DrawingPlan,
        artifact: &[u8],
        projections: &[ProjectionResult],
    ) -> Result<(), String> {
        self.verify_integrity()?;
        if spec.id != self.drawing_id
            || spec.model_document_id != self.model_document_id
            || spec.model_revision != self.model_revision
            || plan.drawing_id != self.drawing_id
            || plan.model_document_id != self.model_document_id
            || plan.model_revision != self.model_revision
        {
            return Err("release package identity or model revision does not match supplied inputs".into());
        }
        let spec_bytes = serde_json::to_vec(spec)
            .map_err(|error| format!("cannot serialize drawing spec: {error}"))?;
        let plan_bytes = serde_json::to_vec(plan)
            .map_err(|error| format!("cannot serialize drawing plan: {error}"))?;
        let audit = super::validation::audit_drawing_plan(spec, plan, projections);
        if audit.iter().any(|finding| finding.severity == super::ProblemSeverity::Error) {
            return Err("current drawing audit contains error-severity findings".into());
        }
        let audit_bytes = serde_json::to_vec(&audit)
            .map_err(|error| format!("cannot serialize drawing audit: {error}"))?;
        if sha256(&spec_bytes) != self.spec_sha256
            || sha256(&plan_bytes) != self.plan_sha256
            || sha256(&audit_bytes) != self.audit_sha256
            || sha256(artifact) != self.artifact_sha256
        {
            return Err("drawing release package payload differs from its committed SHA-256 evidence".into());
        }
        Ok(())
    }


    /// Create a checked package that commits to authored GD&T, its exact
    /// OCCT-projected placements, and the combined drawing/GD&T audit.
    pub fn create_checked_with_gdt(
        spec: &DrawingSpec,
        plan: &DrawingPlan,
        artifact: &[u8],
        projections: &[ProjectionResult],
        gdt: &super::gdt::GdtIntent,
        placed: &super::gdt_layout::PlannedGdtAnnotations,
        checker: &str,
        timestamp: &str,
    ) -> Result<Self, String> {
        let mut ledger = Self::create_checked(spec, plan, artifact, projections, checker, timestamp)?;
        let gdt_findings = super::gdt_layout::audit_gdt_annotations(spec, plan, gdt, placed);
        if gdt_findings.iter().any(|finding| finding.severity == super::ProblemSeverity::Error) {
            return Err("GD&T pre-release audit contains error-severity findings".into());
        }
        let drawing_findings = super::validation::audit_drawing_plan(spec, plan, projections);
        let gdt_bytes = serde_json::to_vec(&(gdt, placed))
            .map_err(|error| format!("cannot serialize GD&T release evidence: {error}"))?;
        let gdt_sha256 = sha256(&gdt_bytes);
        let audit_bytes = serde_json::to_vec(&(drawing_findings, gdt_findings, &gdt_sha256))
            .map_err(|error| format!("cannot serialize combined drawing/GD&T audit evidence: {error}"))?;
        ledger.audit_sha256 = sha256(&audit_bytes);
        ledger.gdt_sha256 = Some(gdt_sha256);
        let check = ledger.events.first_mut().ok_or_else(|| "checked ledger has no check event".to_owned())?;
        check.evidence_sha256 = ledger.audit_sha256.clone();
        check.event_sha256 = event_hash(
            check.sequence, check.action, &check.actor, &check.timestamp,
            &check.evidence_sha256, &check.previous_event_sha256,
        )?;
        Ok(ledger)
    }

    /// Verify a GD&T-aware package. Plain verify_package intentionally rejects
    /// ledgers that require this richer evidence set.
    pub fn verify_package_with_gdt(
        &self,
        spec: &DrawingSpec,
        plan: &DrawingPlan,
        artifact: &[u8],
        projections: &[ProjectionResult],
        gdt: &super::gdt::GdtIntent,
        placed: &super::gdt_layout::PlannedGdtAnnotations,
    ) -> Result<(), String> {
        self.verify_integrity()?;
        if self.gdt_sha256.is_none() {
            return Err("release ledger does not contain GD&T evidence".into());
        }
        if spec.id != self.drawing_id || spec.model_document_id != self.model_document_id
            || spec.model_revision != self.model_revision || plan.drawing_id != self.drawing_id
            || plan.model_document_id != self.model_document_id || plan.model_revision != self.model_revision {
            return Err("release package identity or model revision does not match supplied inputs".into());
        }
        let drawing_findings = super::validation::audit_drawing_plan(spec, plan, projections);
        let gdt_findings = super::gdt_layout::audit_gdt_annotations(spec, plan, gdt, placed);
        if drawing_findings.iter().chain(gdt_findings.iter()).any(|finding| finding.severity == super::ProblemSeverity::Error) {
            return Err("current drawing/GD&T audit contains error-severity findings".into());
        }
        let spec_bytes = serde_json::to_vec(spec).map_err(|error| error.to_string())?;
        let plan_bytes = serde_json::to_vec(plan).map_err(|error| error.to_string())?;
        let gdt_bytes = serde_json::to_vec(&(gdt, placed)).map_err(|error| error.to_string())?;
        let gdt_sha256 = sha256(&gdt_bytes);
        let audit_bytes = serde_json::to_vec(&(drawing_findings, gdt_findings, &gdt_sha256)).map_err(|error| error.to_string())?;
        if sha256(&spec_bytes) != self.spec_sha256 || sha256(&plan_bytes) != self.plan_sha256
            || sha256(&audit_bytes) != self.audit_sha256
            || Some(gdt_sha256) != self.gdt_sha256
            || sha256(artifact) != self.artifact_sha256 {
            return Err("drawing/GD&T release payload differs from committed SHA-256 evidence".into());
        }
        Ok(())
    }

    /// Commit the complete cross-family annotation plan as release evidence.
    /// This includes authored GD&T, its OCCT attachments, dimension placements,
    /// and planned manufacturing/inspection notes.
    pub fn create_checked_with_annotations(
        spec: &DrawingSpec,
        plan: &DrawingPlan,
        artifact: &[u8],
        projections: &[ProjectionResult],
        gdt_intent: &super::gdt::GdtIntent,
        annotations: &super::annotations::DrawingAnnotationPlan,
        checker: &str,
        timestamp: &str,
    ) -> Result<Self, String> {
        let mut ledger = Self::create_checked_with_gdt(
            spec, plan, artifact, projections, gdt_intent, &annotations.gdt, checker, timestamp,
        )?;
        let annotation_findings = super::annotations::audit_drawing_annotations(
            spec, plan, gdt_intent, annotations,
        );
        if annotation_findings.iter().any(|finding| finding.severity == super::ProblemSeverity::Error) {
            return Err("unified annotation pre-release audit contains error-severity findings".into());
        }
        let drawing_findings = super::validation::audit_drawing_plan(spec, plan, projections);
        let gdt_findings = super::gdt_layout::audit_gdt_annotations(spec, plan, gdt_intent, &annotations.gdt);
        let annotation_bytes = serde_json::to_vec(annotations)
            .map_err(|error| format!("cannot serialize unified annotation evidence: {error}"))?;
        let annotations_sha256 = sha256(&annotation_bytes);
        let gdt_sha256 = ledger.gdt_sha256.clone().ok_or_else(|| "GD&T evidence digest missing".to_owned())?;
        let audit_bytes = serde_json::to_vec(&(
            drawing_findings, gdt_findings, annotation_findings, &gdt_sha256, &annotations_sha256,
        )).map_err(|error| format!("cannot serialize unified drawing audit evidence: {error}"))?;
        ledger.audit_sha256 = sha256(&audit_bytes);
        ledger.annotations_sha256 = Some(annotations_sha256);
        let check = ledger.events.first_mut().ok_or_else(|| "checked ledger has no check event".to_owned())?;
        check.evidence_sha256 = ledger.audit_sha256.clone();
        check.event_sha256 = event_hash(
            check.sequence, check.action, &check.actor, &check.timestamp,
            &check.evidence_sha256, &check.previous_event_sha256,
        )?;
        Ok(ledger)
    }

    /// Verify a release whose digest includes the complete unified annotation plan.
    pub fn verify_package_with_annotations(
        &self,
        spec: &DrawingSpec,
        plan: &DrawingPlan,
        artifact: &[u8],
        projections: &[ProjectionResult],
        gdt_intent: &super::gdt::GdtIntent,
        annotations: &super::annotations::DrawingAnnotationPlan,
    ) -> Result<(), String> {
        self.verify_integrity()?;
        if self.annotations_sha256.is_none() || self.gdt_sha256.is_none() {
            return Err("release ledger does not contain unified annotation evidence".into());
        }
        if spec.id != self.drawing_id || spec.model_document_id != self.model_document_id
            || spec.model_revision != self.model_revision || plan.drawing_id != self.drawing_id
            || plan.model_document_id != self.model_document_id || plan.model_revision != self.model_revision {
            return Err("release package identity or model revision does not match supplied inputs".into());
        }
        let drawing_findings = super::validation::audit_drawing_plan(spec, plan, projections);
        let gdt_findings = super::gdt_layout::audit_gdt_annotations(spec, plan, gdt_intent, &annotations.gdt);
        let annotation_findings = super::annotations::audit_drawing_annotations(spec, plan, gdt_intent, annotations);
        if drawing_findings.iter().chain(gdt_findings.iter()).chain(annotation_findings.iter())
            .any(|finding| finding.severity == super::ProblemSeverity::Error) {
            return Err("current drawing/unified annotation audit contains error-severity findings".into());
        }
        let spec_bytes = serde_json::to_vec(spec).map_err(|error| error.to_string())?;
        let plan_bytes = serde_json::to_vec(plan).map_err(|error| error.to_string())?;
        let gdt_bytes = serde_json::to_vec(&(gdt_intent, &annotations.gdt)).map_err(|error| error.to_string())?;
        let annotation_bytes = serde_json::to_vec(annotations).map_err(|error| error.to_string())?;
        let gdt_sha256 = sha256(&gdt_bytes);
        let annotations_sha256 = sha256(&annotation_bytes);
        let audit_bytes = serde_json::to_vec(&(
            drawing_findings, gdt_findings, annotation_findings, &gdt_sha256, &annotations_sha256,
        )).map_err(|error| error.to_string())?;
        if sha256(&spec_bytes) != self.spec_sha256 || sha256(&plan_bytes) != self.plan_sha256
            || sha256(&audit_bytes) != self.audit_sha256 || Some(gdt_sha256) != self.gdt_sha256
            || Some(annotations_sha256) != self.annotations_sha256
            || sha256(artifact) != self.artifact_sha256 {
            return Err("drawing/unified annotation release payload differs from committed SHA-256 evidence".into());
        }
        Ok(())
    }

    /// Re-check event order, transition legality, evidence digests, and every
    /// hash link. This detects tampering but does not authenticate identities.
    pub fn verify_integrity(&self) -> Result<(), String> {
        if self.annotations_sha256.is_some() && self.gdt_sha256.is_none() {
            return Err("unified annotation evidence requires GD&T evidence".into());
        }
        if self.gdt_sha256.is_some() && self.events.first().map(|event| event.action) != Some(ReleaseAction::Check) {
            return Err("GD&T release evidence requires a check event".into());
        }
        if self.schema_version != SCHEMA_VERSION
            || self.drawing_id.trim().is_empty()
            || self.model_document_id.trim().is_empty()
            || !valid_digest(&self.spec_sha256)
            || !valid_digest(&self.plan_sha256)
            || !valid_digest(&self.audit_sha256)
            || !valid_digest(&self.artifact_sha256)
            || self.gdt_sha256.as_deref().map_or(false, |digest| !valid_digest(digest))
            || self.annotations_sha256.as_deref().map_or(false, |digest| !valid_digest(digest))
            || self.events.is_empty()
            || self.events.len() > 3
        {
            return Err("release package schema, identity, event count, or committed digest is invalid".into());
        }
        let mut previous: Option<String> = None;
        let mut stage: Option<ReleaseStage> = None;
        let mut checker: Option<&str> = None;
        for (index, event) in self.events.iter().enumerate() {
            if event.sequence != index as u64
                || event.previous_event_sha256 != previous
                || event.actor.trim().is_empty()
                || event.timestamp.trim().is_empty()
                || !valid_digest(&event.evidence_sha256)
            {
                return Err(format!("release event {} has invalid sequence or fields", index));
            }
            let legal = match (stage, event.action) {
                (None, ReleaseAction::Check) => {
                    checker = Some(event.actor.as_str());
                    true
                }
                (Some(ReleaseStage::Checked), ReleaseAction::Approve) => {
                    Some(event.actor.as_str()) != checker
                }
                (Some(ReleaseStage::Approved), ReleaseAction::Release) => true,
                _ => false,
            };
            if !legal {
                return Err(format!("release event {} violates the approval state machine", index));
            }
            let evidence_matches_package = match event.action {
                ReleaseAction::Check => event.evidence_sha256 == self.audit_sha256,
                ReleaseAction::Approve => event.evidence_sha256 == self.plan_sha256,
                ReleaseAction::Release => event.evidence_sha256 == self.artifact_sha256,
            };
            if !evidence_matches_package {
                return Err(format!("release event {} does not reference its committed package evidence", index));
            }
            let expected = event_hash(
                event.sequence, event.action, &event.actor, &event.timestamp,
                &event.evidence_sha256, &event.previous_event_sha256,
            )?;
            if expected != event.event_sha256 {
                return Err(format!("release event {} hash does not match its contents", index));
            }
            stage = match event.action {
                ReleaseAction::Check => Some(ReleaseStage::Checked),
                ReleaseAction::Approve => Some(ReleaseStage::Approved),
                ReleaseAction::Release => Some(ReleaseStage::Released),
            };
            previous = Some(event.event_sha256.clone());
        }
        if stage.is_none() {
            return Err("release ledger has no check event".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_is_stable_and_sha256_sized() {
        let digest = sha256(b"RAi drawing release");
        assert_eq!(digest.len(), 64);
        assert_eq!(digest, sha256(b"RAi drawing release"));
    }

    #[test]
    fn event_hash_commits_to_order_and_previous_event() {
        let first = event_hash(0, ReleaseAction::Check, "checker", "2026-12-12T10:00:00Z", &"a".repeat(64), &None).unwrap();
        let second = event_hash(1, ReleaseAction::Approve, "approver", "2026-12-12T11:00:00Z", &"b".repeat(64), &Some(first.clone())).unwrap();
        let altered = event_hash(1, ReleaseAction::Approve, "approver", "2026-12-12T11:00:00Z", &"b".repeat(64), &None).unwrap();
        assert_ne!(second, altered);
    }

    #[test]
    fn gdt_release_package_reverifies_exact_authored_and_placed_evidence() {
        use crate::cad::{FeatureId,TopologyReference,TopologyReferenceKind};
        use crate::drawing::{
            DrawingStandard,DrawingUnits,SheetPolicy,SheetSize,SheetOrientation,TitleBlock,
            ViewIntent,ViewKind,DrawingScale,PlannedSheet,PlannedView,
        };
        use crate::drawing::gdt::{
            DatumFeatureIntent,DatumReferenceIntent,FeatureControlFrameIntent,
            GdtCharacteristic,GdtIntent,ToleranceZone,
        };
        use crate::drawing::gdt_layout::{
            GdtAttachment,plan_gdt_annotations,
        };
        use crate::drawing::projection::{
            Curve2,CurveRole,CurveVisibility,Point2,Point3,ProjectedCurve,ProjectionFrame,
        };
        fn face(name:&str)->TopologyReference {
            TopologyReference{source_feature:FeatureId::new("pad"),kind:TopologyReferenceKind::Face,persistent_name:name.into()}
        }
        let spec=DrawingSpec {
            schema_version:1,id:"D-GDT-RELEASE".into(),model_document_id:"M-GDT-RELEASE".into(),model_revision:4,
            standard:DrawingStandard::Iso,units:DrawingUnits::Millimeter,sheet:SheetPolicy::default(),
            title_block:TitleBlock::default(),views:vec![ViewIntent{id:"front".into(),kind:ViewKind::Front,scale:None}],
            dimensions:vec![],notes:vec![],
        };
        let plan=DrawingPlan {
            drawing_id:spec.id.clone(),model_document_id:spec.model_document_id.clone(),model_revision:4,
            sheets:vec![PlannedSheet{number:1,size:SheetSize::A3,orientation:SheetOrientation::Landscape,width_mm:420.0,height_mm:297.0}],
            views:vec![PlannedView{view_id:"front".into(),sheet_number:1,center_mm:[75.0,75.0],bounds_mm:[50.0,50.0,100.0,100.0],scale:DrawingScale::FULL_SIZE,basis:"OCCT HLR".into()}],
            dimensions:vec![],problems:vec![],
        };
        let gdt=GdtIntent {
            datums:vec![DatumFeatureIntent{id:"datum-A".into(),label:"A".into(),view_id:"front".into(),reference:face("face-A")}],
            frames:vec![FeatureControlFrameIntent{id:"frame-1".into(),view_id:"front".into(),characteristic:GdtCharacteristic::Position,tolerance:0.1,zone:ToleranceZone::Diameter,material_condition:None,datums:vec![DatumReferenceIntent{datum_label:"A".into(),modifier:None}],controlled_feature:face("face-B")}],
        };
        let attachments=vec![
            GdtAttachment{item_id:"datum-A".into(),view_id:"front".into(),reference:face("face-A"),anchor_mm:[120.0,120.0]},
            GdtAttachment{item_id:"frame-1".into(),view_id:"front".into(),reference:face("face-B"),anchor_mm:[120.0,105.0]},
        ];
        let placed=plan_gdt_annotations(&spec,&plan,&gdt,&attachments).unwrap();
        let projections=vec![ProjectionResult{
            schema_version:1,model_document_id:spec.model_document_id.clone(),model_revision:4,view_id:"front".into(),
            frame:ProjectionFrame{
                origin:Point3{x:0.0,y:0.0,z:0.0},right:Point3{x:1.0,y:0.0,z:0.0},
                up:Point3{x:0.0,y:1.0,z:0.0},direction:Point3{x:0.0,y:0.0,z:1.0},
            },tolerance:1.0e-6,
            curves:vec![ProjectedCurve{id:"edge-1".into(),visibility:CurveVisibility::Visible,role:CurveRole::SharpEdge,
                geometry:Curve2::Line{start:Point2{x:-20.0,y:-10.0},end:Point2{x:20.0,y:10.0}},source_edges:vec![]}],
        }];
        let artifact=b"rendered svg artifact";
        let ledger=DrawingReleaseLedger::create_checked_with_gdt(
            &spec,&plan,artifact,&projections,&gdt,&placed,"checker","2026-12-12T10:00:00Z"
        ).unwrap();
        ledger.verify_package_with_gdt(&spec,&plan,artifact,&projections,&gdt,&placed).unwrap();
        assert!(ledger.verify_package(&spec,&plan,artifact,&projections).is_err());
        let mut altered=placed.clone();
        altered.datums[0].reference=face("tampered-face");
        assert!(ledger.verify_package_with_gdt(&spec,&plan,artifact,&projections,&gdt,&altered).is_err());
    }

    fn empty_ledger() -> DrawingReleaseLedger {
        DrawingReleaseLedger {
            schema_version: SCHEMA_VERSION,
            drawing_id: "D-1".into(),
            model_document_id: "M-1".into(),
            model_revision: 7,
            spec_sha256: "a".repeat(64),
            plan_sha256: "b".repeat(64),
            audit_sha256: "c".repeat(64),
            artifact_sha256: "d".repeat(64),
            gdt_sha256: None,
            events: Vec::new(),
        }
    }

    #[test]
    fn release_state_machine_requires_independent_approval() {
        let mut ledger = empty_ledger();
        assert!(ledger.release("releaser", "2026-12-12T12:00:00Z").is_err());
        ledger.append(ReleaseAction::Check, "checker", "2026-12-12T10:00:00Z", "c".repeat(64)).unwrap();
        assert!(ledger.approve("checker", "2026-12-12T11:00:00Z").is_err());
        ledger.approve("approver", "2026-12-12T11:00:00Z").unwrap();
        ledger.release("releaser", "2026-12-12T12:00:00Z").unwrap();
        assert_eq!(ledger.stage(), Some(ReleaseStage::Released));
        assert!(ledger.verify_integrity().is_ok());
    }

    #[test]
    fn release_integrity_rejects_modified_event() {
        let mut ledger = empty_ledger();
        ledger.append(ReleaseAction::Check, "checker", "2026-12-12T10:00:00Z", "c".repeat(64)).unwrap();
        ledger.events[0].actor = "tampered".into();
        assert!(ledger.verify_integrity().is_err());
    }

    #[test]
    fn external_head_anchor_is_stable_and_changes_with_appended_events() {
        let mut ledger = empty_ledger();
        ledger.append(ReleaseAction::Check, "checker", "2026-12-12T10:00:00Z", "c".repeat(64)).unwrap();
        let checked_head = ledger.head_digest().unwrap().to_owned();
        ledger.approve("approver", "2026-12-12T11:00:00Z").unwrap();
        assert_ne!(ledger.head_digest().unwrap(), checked_head);
        assert_eq!(ledger.head_digest().unwrap(), ledger.events().last().unwrap().event_sha256);
        assert!(ledger.verify_external_anchor(ledger.head_digest().unwrap()).is_ok());
        ledger.events.pop();
        assert!(ledger.verify_integrity().is_ok(), "a valid prefix is internally consistent");
        assert!(ledger.verify_external_anchor(&checked_head).is_err(), "the external anchor detects tail truncation");
    }
}
