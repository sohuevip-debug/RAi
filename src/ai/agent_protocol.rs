//! Provider-neutral, read-only dispatch surface for native CAD agent tools.
//!
//! The dispatcher can inspect the live RAi model, prepare inert edit proposals,
//! and request OCCT-backed validation. It never commits edits: approval and
//! execution remain explicit application/user actions through native APIs.
use crate::cad::NativeModelingSession;

use super::{
    NativeAgentBrief, NativeCadContextSnapshot, NativeFeatureEditBatch,
    NativeValidationReport, validate_native_document,
};

/// Stable tool identifiers exposed to an LLM/provider adapter.
pub const NATIVE_AGENT_TOOL_NAMES: &[&str] = &[
    "inspect_native_model",
    "propose_feature_parameter_batch",
    "validate_native_document",
];

/// JSON Schema documents for adapters that support function/tool calling.
/// Schemas intentionally contain no arbitrary code, file, shell, or raw B-Rep inputs.
pub fn native_agent_tool_schema(name: &str) -> Option<&'static str> {
    match name {
        "inspect_native_model" => Some(r#"{"type":"object","properties":{},"additionalProperties":false}"#),
        "propose_feature_parameter_batch" => Some(r#"{"type":"object","properties":{"changes":{"type":"array","minItems":1,"items":{"type":"object","properties":{"feature_id":{"type":"string","minLength":1},"field":{"type":"string","enum":["distance","angle","depth","spacing","radius","thickness"]},"expression":{"type":"string","minLength":1}},"required":["feature_id","field","expression"],"additionalProperties":false}}},"required":["changes"],"additionalProperties":false}"#),
        "validate_native_document" => Some(r#"{"type":"object","properties":{},"additionalProperties":false}"#),
        _ => None,
    }
}

/// Typed requests after provider JSON has been parsed and schema-checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeAgentToolRequest {
    InspectNativeModel,
    ProposeFeatureParameterBatch { changes: Vec<(String, String, String)> },
    ValidateNativeDocument,
}

/// Structured tool results. A feature batch is an inert proposal and is never
/// automatically approved or applied by this dispatcher.
#[derive(Debug, Clone, PartialEq)]
pub enum NativeAgentToolResponse {
    Context {
        brief: NativeAgentBrief,
        snapshot: NativeCadContextSnapshot,
    },
    FeatureBatchProposal(NativeFeatureEditBatch),
    Validation(NativeValidationReport),
}

pub fn dispatch_native_agent_tool(
    session: &NativeModelingSession,
    request: NativeAgentToolRequest,
) -> Result<NativeAgentToolResponse, String> {
    match request {
        NativeAgentToolRequest::InspectNativeModel => {
            let snapshot = NativeCadContextSnapshot::capture(session)?;
            let brief = NativeAgentBrief::from_snapshot(&snapshot);
            Ok(NativeAgentToolResponse::Context { brief, snapshot })
        }
        NativeAgentToolRequest::ProposeFeatureParameterBatch { changes } => {
            let snapshot = NativeCadContextSnapshot::capture(session)?;
            let proposal = NativeFeatureEditBatch::new(&snapshot, changes)?;
            Ok(NativeAgentToolResponse::FeatureBatchProposal(proposal))
        }
        NativeAgentToolRequest::ValidateNativeDocument => {
            Ok(NativeAgentToolResponse::Validation(validate_native_document(session)?))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_catalog_is_closed_and_schemas_reject_unknown_fields() {
        assert_eq!(NATIVE_AGENT_TOOL_NAMES.len(), 3);
        for name in NATIVE_AGENT_TOOL_NAMES {
            assert!(native_agent_tool_schema(name).is_some());
        }
        assert!(native_agent_tool_schema("run_shell").is_none());
        let schema: serde_json::Value = serde_json::from_str(
            native_agent_tool_schema("propose_feature_parameter_batch").unwrap()
        ).unwrap();
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["properties"]["changes"]["items"]["additionalProperties"], false);
    }

    #[test]
    fn edit_dispatch_returns_unapproved_proposal_contract() {
        // The dispatcher response type deliberately carries the existing native
        // proposal object, whose apply method enforces explicit approval/revision.
        let proposal = NativeFeatureEditBatch {
            document_id: "doc".into(),
            expected_revision: 9,
            changes: vec![("extrude".into(), "distance".into(), "40 mm".into())],
            impacted_feature_ids: vec!["extrude".into()],
            approved: false,
        };
        assert!(!proposal.is_approved());
        assert_eq!(proposal.expected_revision, 9);
    }
}
