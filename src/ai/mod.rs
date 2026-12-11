//! Provider-neutral, deterministic AI-planning contracts for RAi.
mod planner;
mod request;
pub use planner::{FeaturePlan, PlanError, plan_from_text};
pub use request::{LengthUnit, LoftSectionParameters, ModelingIntent, ModelingRequest};
