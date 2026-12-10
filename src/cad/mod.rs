//! RAi-owned native CAD document and parametric feature model.
//!
//! This module deliberately does not depend on cad-IR. Imported source models
//! remain immutable source documents; this is the separate native authoring domain.

mod document;
mod feature;
mod sketch;
pub mod modeling;

pub use document::{
    Body, BodyId, CadDocument, CadDocumentError, CadLengthUnit, FeatureId,
    FeatureState, RecomputePlan,
};
pub use feature::{
    AxisReference, BooleanOperation, FeatureDefinition, FeatureNode,
    ParameterUnit, ParameterValue, TopologyReference, TopologyReferenceKind,
};
pub use sketch::{
    SketchConstraint, SketchConstraintKind, SketchDefinition, SketchEntity,
    SketchEntityGeometry, SketchPlane,
};

pub const NATIVE_DOCUMENT_SCHEMA_VERSION: u32 = 1;
