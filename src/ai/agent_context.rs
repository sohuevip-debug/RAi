//! Compact, deterministic native context projection for provider/tool adapters.
//!
//! This module contains no provider SDK and performs no CAD mutations. It turns
//! the authoritative NativeCadContextSnapshot into an engineering brief.
use super::native_tools::NativeCadContextSnapshot;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentContextIssueKind {
    NoBody, NoActiveBody, NoFeatures, SketchSolveFailed, SuppressedFeature, MissingDependency,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentContextIssue {
    pub kind: AgentContextIssueKind,
    pub subject_id: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeAgentBrief {
    pub document_id: String,
    pub document_name: String,
    pub revision: u64,
    pub length_unit: String,
    pub body_count: usize,
    pub active_body_ids: Vec<String>,
    pub feature_count: usize,
    pub sketch_count: usize,
    pub named_parameter_count: usize,
    pub issues: Vec<AgentContextIssue>,
    pub prompt_context: String,
}

impl NativeAgentBrief {
    pub fn from_snapshot(snapshot: &NativeCadContextSnapshot) -> Self {
        let active_body_ids: Vec<String> = snapshot.bodies.iter()
            .filter(|body| body.active).map(|body| body.id.clone()).collect();
        let mut issues = Vec::new();

        if snapshot.bodies.is_empty() {
            issues.push(AgentContextIssue { kind: AgentContextIssueKind::NoBody,
                subject_id: None, message: "当前文档没有 Body；不能假设存在可编辑实体。".into() });
        } else if active_body_ids.is_empty() {
            issues.push(AgentContextIssue { kind: AgentContextIssueKind::NoActiveBody,
                subject_id: None, message: "当前没有活动 Body；新增特征前必须明确目标 Body。".into() });
        }
        if snapshot.features.is_empty() {
            issues.push(AgentContextIssue { kind: AgentContextIssueKind::NoFeatures,
                subject_id: None, message: "Feature Tree 为空；当前没有可引用的原生特征。".into() });
        }
        for sketch in &snapshot.sketches {
            if let Some(error) = &sketch.solve_error {
                issues.push(AgentContextIssue { kind: AgentContextIssueKind::SketchSolveFailed,
                    subject_id: Some(sketch.feature_id.clone()), message: format!("草图求解诊断失败：{error}") });
            }
        }
        for feature in &snapshot.features {
            if feature.suppressed {
                issues.push(AgentContextIssue { kind: AgentContextIssueKind::SuppressedFeature,
                    subject_id: Some(feature.id.clone()), message: format!("特征 '{}' 当前处于抑制状态。", feature.name) });
            }
            for dependency in &feature.dependencies {
                if !snapshot.features.iter().any(|candidate| candidate.id == *dependency) {
                    issues.push(AgentContextIssue { kind: AgentContextIssueKind::MissingDependency,
                        subject_id: Some(feature.id.clone()),
                        message: format!("特征 '{}' 引用了缺失依赖 '{}'。", feature.name, dependency) });
                }
            }
        }

        let mut lines = vec![
            format!("Document: {} ({})", snapshot.document_name, snapshot.document_id),
            format!("Revision: {}", snapshot.document_revision),
            format!("Length unit: {}", snapshot.length_unit),
            format!("Bodies: {}; active: {}", snapshot.bodies.len(),
                if active_body_ids.is_empty() { "none".into() } else { active_body_ids.join(", ") }),
            format!("Features: {}; sketches: {}; named parameters: {}",
                snapshot.features.len(), snapshot.sketches.len(), snapshot.named_parameters.len()),
            "Authority: native CadDocument + Feature Tree + RAi evaluator + OCCT.".into(),
            "Policy: inspect first; propose typed edits; require explicit approval; reject stale revisions.".into(),
            "Hole: use propose_sketch_solid_feature(operation=hole) with a single-circle Sketch; value is bore depth and pocket_extent is blind or through_all.".into(),
            "Counterbore: use a single-circle diameter Sketch on the current Blind Hole's exact plane and center; value is the seat depth.".into(),
            "Countersink: use a single-circle outer-diameter Sketch on the current Blind Hole's exact plane and center; value is the full included angle in degrees (60°–120°).".into(),
            "Counterbore/Countersink are hole-derived terminal features; inspect the current Body Tip and never invent or offset the pilot-hole center.".into(),
        ];
        for body in &snapshot.bodies {
            lines.push(format!("BODY {} name={:?} tip={} features={} active={}",
                body.id, body.name, body.tip_feature_id.as_deref().unwrap_or("none"),
                body.feature_count, body.active));
        }
        for feature in &snapshot.features {
            lines.push(format!("FEATURE {} kind={} name={:?} deps=[{}] downstream=[{}] tip={} suppressed={}",
                feature.id, feature.kind, feature.name, feature.dependencies.join(","),
                feature.downstream.join(","), feature.is_body_tip, feature.suppressed));
        }
        for sketch in &snapshot.sketches {
            let solver = if let Some(report) = &sketch.solve_report {
                format!("backend={} dof={:?} iterations={} conflicts={} warnings={}",
                    report.backend, report.degrees_of_freedom, report.iterations,
                    report.conflicting_constraints, report.warnings)
            } else {
                format!("solver-error={}", sketch.solve_error.as_deref().unwrap_or("unknown"))
            };
            lines.push(format!("SKETCH {} {}", sketch.feature_id, solver));
        }
        for plane in &snapshot.datum_planes {
            lines.push(format!(
                "DATUM_PLANE {} name={:?} origin_mm={:?} u_axis={:?} v_axis={:?} parent={} offset_mm={:?} rotation_deg={:?}",
                plane.id, plane.name, plane.origin_mm, plane.u_axis, plane.v_axis,
                plane.attachment_parent.as_deref().unwrap_or("none"),
                plane.attachment_offset_mm, plane.attachment_rotation_degrees
            ));
        }
        for body_topology in &snapshot.topology {
            lines.push(format!(
                "TOPOLOGY body={} source_feature={} faces={} edges={}",
                body_topology.body_id, body_topology.source_feature_id,
                body_topology.face_references.len(), body_topology.edge_references.len()
            ));
            if body_topology.omitted_face_count > 0 || body_topology.omitted_edge_count > 0 {
                lines.push(format!("TOPOLOGY_TRUNCATED body={} omitted_faces={} omitted_edges={} request a narrower topology inspection before selecting unseen topology.",
                    body_topology.body_id, body_topology.omitted_face_count, body_topology.omitted_edge_count));
            }
            for (index, reference) in body_topology.face_references.iter().enumerate() {
                lines.push(format!("FACE_REF body={} index={} source={} token={}",
                    body_topology.body_id, index, reference.source_feature.0, reference.persistent_name));
            }
            for (index, reference) in body_topology.edge_references.iter().enumerate() {
                lines.push(format!("EDGE_REF body={} index={} source={} token={}",
                    body_topology.body_id, index, reference.source_feature.0, reference.persistent_name));
            }
        }
        for (name, expression) in &snapshot.named_parameters {
            lines.push(format!("PARAM {} = {}", name, expression));
        }
        for issue in &issues {
            lines.push(format!("ISSUE {:?} subject={} {}", issue.kind,
                issue.subject_id.as_deref().unwrap_or("-"), issue.message));
        }

        Self {
            document_id: snapshot.document_id.clone(), document_name: snapshot.document_name.clone(),
            revision: snapshot.document_revision, length_unit: snapshot.length_unit.clone(),
            body_count: snapshot.bodies.len(), active_body_ids,
            feature_count: snapshot.features.len(), sketch_count: snapshot.sketches.len(),
            named_parameter_count: snapshot.named_parameters.len(), issues,
            prompt_context: lines.join("\n"),
        }
    }

    pub fn has_blocking_issues(&self) -> bool {
        self.issues.iter().any(|issue| matches!(issue.kind,
            AgentContextIssueKind::NoBody | AgentContextIssueKind::NoActiveBody
            | AgentContextIssueKind::SketchSolveFailed | AgentContextIssueKind::MissingDependency))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::native_tools::{NativeBodyContext, NativeFeatureContext};

    fn empty_snapshot() -> NativeCadContextSnapshot {
        NativeCadContextSnapshot {
            document_id: "doc-1".into(), document_name: "Bracket".into(),
            document_revision: 4, length_unit: "Millimeter".into(),
            bodies: vec![], features: vec![], sketches: vec![], datum_planes: vec![],
            topology: vec![], named_parameters: vec![],
        }
    }

    #[test]
    fn empty_document_is_reported_as_blocked_context() {
        let brief = NativeAgentBrief::from_snapshot(&empty_snapshot());
        assert!(brief.has_blocking_issues());
        assert!(brief.prompt_context.contains("Bodies: 0"));
    }

    #[test]
    fn reports_missing_dependencies_and_suppressed_features() {
        let mut snapshot = empty_snapshot();
        snapshot.bodies.push(NativeBodyContext { id: "body".into(), name: "Body".into(),
            tip_feature_id: Some("f1".into()), feature_count: 1, active: true });
        snapshot.features.push(NativeFeatureContext { id: "f1".into(), name: "Pocket".into(),
            kind: "Pocket".into(), dependencies: vec!["missing".into()], downstream: vec![],
            is_body_tip: true, suppressed: true });
        let brief = NativeAgentBrief::from_snapshot(&snapshot);
        assert!(brief.has_blocking_issues());
        assert!(brief.issues.iter().any(|issue| issue.kind == AgentContextIssueKind::MissingDependency));
        assert!(brief.issues.iter().any(|issue| issue.kind == AgentContextIssueKind::SuppressedFeature));
    }

    #[test]
    fn prompt_context_exposes_persistent_topology_tokens_not_viewport_indices() {
        let mut snapshot = empty_snapshot();
        snapshot.topology.push(crate::ai::native_tools::NativeBodyTopologyContext {
            body_id: "body-a".into(),
            source_feature_id: "pad-1".into(),
            face_references: vec![crate::cad::TopologyReference {
                source_feature: crate::cad::FeatureId::new("pad-1"),
                kind: crate::cad::TopologyReferenceKind::Face,
                persistent_name: "face:v1:opaque-token".into(),
            }],
            edge_references: vec![crate::cad::TopologyReference {
                source_feature: crate::cad::FeatureId::new("pad-1"),
                kind: crate::cad::TopologyReferenceKind::Edge,
                persistent_name: "edge:v1:opaque-token".into(),
            }],
            omitted_face_count: 3,
            omitted_edge_count: 4,
        });
        let brief = NativeAgentBrief::from_snapshot(&snapshot);
        assert!(brief.prompt_context.contains("TOPOLOGY body=body-a source_feature=pad-1 faces=1 edges=1"));
        assert!(brief.prompt_context.contains("FACE_REF body=body-a index=0 source=pad-1 token=face:v1:opaque-token"));
        assert!(brief.prompt_context.contains("EDGE_REF body=body-a index=0 source=pad-1 token=edge:v1:opaque-token"));
        assert!(brief.prompt_context.contains("TOPOLOGY_TRUNCATED body=body-a omitted_faces=3 omitted_edges=4"));
    }

    #[test]
    fn prompt_context_is_revision_bound_and_deterministic() {
        let snapshot = empty_snapshot();
        let first = NativeAgentBrief::from_snapshot(&snapshot);
        let second = NativeAgentBrief::from_snapshot(&snapshot);
        assert_eq!(first.prompt_context, second.prompt_context);
        assert!(first.prompt_context.contains("Revision: 4"));
    }
}
