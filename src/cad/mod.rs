//! RAi-owned native CAD document and parametric feature model.
//!
//! This module deliberately does not depend on cad-IR. Imported source models
//! remain immutable source documents; this is the separate native authoring domain.

mod document;
mod feature;
mod sketch;
mod profile;
pub mod evaluator;
pub mod ezpz_solver;
pub mod solver;
pub mod modeling;
pub mod command;
pub use modeling::{
    DatumPlaneTreeEntry, FeatureDependencyEntry, FeatureDeletionPlan, FeatureTreeEntry, FeatureTreeSnapshot,
    NativeModelingSession, RectExtrudeParameters,
};
pub mod topology;

pub use document::{
    Body, CadDocument, CadDocumentError, CadLengthUnit, FeatureState, RecomputePlan, RecomputeScopePlan,
};
pub use feature::{
    AxisReference, SketchLocalAxis, BodyId, BooleanOperation, FeatureDefinition, FeatureId, FeatureNode,
    ParameterUnit, ParameterValue, PocketExtent, TopologyReference, TopologyReferenceKind,
};
pub use profile::{parse_profile_text, profile_to_text};
pub use evaluator::{
    CadKernel, CadrumKernel, FeatureEvaluatorRegistry, FeatureOutputCache,
    FeatureOutputCacheStats, recompute_document, recompute_document_with_cache,
};
pub use sketch::{
    DatumPlane, DatumPlaneAttachment, SketchConstraint, SketchConstraintKind, SketchDefinition, SketchEntity,
    SketchEntityGeometry, SketchPlane,
};

pub const NATIVE_DOCUMENT_SCHEMA_VERSION: u32 = 1;
