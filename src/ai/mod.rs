//! Provider-neutral, deterministic AI-planning contracts for RAi.
mod planner;
mod request;
pub mod design;
pub mod session_store;
pub mod native_validation;
pub mod plan_graph;
pub mod native_tools;
pub mod agent_context;
pub mod agent_protocol;
pub mod provider;
pub use provider::{OpenAiCompatibleClient, OpenAiCompatibleConfig, ProviderToolCall, ProviderTurn};
pub use agent_context::{AgentContextIssue, AgentContextIssueKind, NativeAgentBrief};
pub use native_tools::{NativeBodyContext, NativeCadContextSnapshot, NativeEditProposal, NativeEditTarget, NativeFeatureContext, NativeFeatureEditBatch, NativeSketchConstraintProposal, NativeSketchGeometryProposal, NativeSketchCreationProposal, NativeSketchSolidProposal, NativeTopologyModifierProposal, NativeSketchContext};
pub use plan_graph::{NativePlanGraph, NativePlanNode, PlanGraphError};
pub use native_validation::{BodyValidationMetrics, NativeValidationReport, validate_applied_design, validate_native_document};
pub use session_store::DesignSessionStore;
pub use design::{
    DesignLessonCandidate, DesignReview, DesignSession, DesignSessionStatus, EngineeringInterface,
    EngineeringRequirements, Envelope, DesignLoad, LessonDecision, RequirementUnit, ValidationEvidence,
};
pub use planner::{FeaturePlan, PlanError, plan_from_text, plan_from_text_with_selection};
pub use request::{LengthUnit, LoftSectionParameters, ModelingIntent, ModelingRequest};

pub use agent_protocol::{dispatch_native_agent_tool, execute_native_agent_turn, native_agent_tool_schema, parse_native_agent_tool_call, NativeAgentRun, NativeAgentRunStatus, NativeAgentToolCall, NativeAgentToolRequest, NativeAgentToolResponse, NativeAgentToolResult, NATIVE_AGENT_TOOL_NAMES, MAX_NATIVE_AGENT_TOOL_CALLS_PER_TURN};
