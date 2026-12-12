//! Provider-neutral, deterministic AI-planning contracts for RAi.
mod planner;
mod request;
pub mod design;
pub mod session_store;
pub mod native_validation;
pub use native_validation::{BodyValidationMetrics, NativeValidationReport, validate_applied_design, validate_native_document};
pub use session_store::DesignSessionStore;
pub use design::{
    DesignLessonCandidate, DesignReview, DesignSession, DesignSessionStatus, EngineeringInterface,
    EngineeringRequirements, Envelope, DesignLoad, LessonDecision, RequirementUnit, ValidationEvidence,
};
pub use planner::{FeaturePlan, PlanError, plan_from_text};
pub use request::{LengthUnit, LoftSectionParameters, ModelingIntent, ModelingRequest};
