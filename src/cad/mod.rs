//! RAi-owned native CAD document and parametric feature model.
//!
//! This module deliberately does not depend on cad-IR. Imported source models
//! remain immutable source documents; this is the separate native authoring domain.

pub mod expression;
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
    NativeModelingSession, RectExtrudeParameters, TopologyReferenceHealth, TopologyReferenceImpactEntry,
};
pub mod topology;
pub use topology::{
    capture_edge_reference, capture_face_reference, capture_vertex_reference,
    resolve_edge_reference, resolve_edge_references, resolve_vertex_reference,
    resolve_face_reference, resolve_face_references, resolve_vertex_reference_through_history,
    resolve_face_reference_through_history, resolve_face_references_through_history,
    resolve_edge_reference_through_history, resolve_edge_references_through_history,
    transfer_face_reference_through_history, transfer_edge_reference_through_history,
    transfer_vertex_reference_through_history, transfer_face_references_through_history,
    transfer_edge_references_through_history, transfer_topology_references_through_history,
    transfer_topology_references_between_outputs,
    transfer_topology_references_to_predecessor, transfer_topology_references_from_predecessor,
    TopologyResolutionError,
};

pub use document::{
    Body, CadDocument, CadDocumentError, CadLengthUnit, FeatureState, RecomputePlan, RecomputeScopePlan,
};
pub use feature::{
    AxisReference, SketchLocalAxis, BodyId, BooleanOperation, FeatureDefinition, FeatureId, FeatureNode,
    ParameterUnit, ParameterValue, PocketExtent, TopologyReference, TopologyReferenceKind,
};
pub use profile::{parse_profile_text, profile_to_text};
pub use evaluator::{
    CadKernel, CadrumKernel, FeatureEvaluatorRegistry, FeatureOutput, FeatureOutputCache,
    FeatureOutputCacheStats, recompute_document, recompute_document_with_cache,
    recompute_document_bodies_with_cache, recompute_document_bodies_dirty_with_cache,
    recompute_document_bodies_from_changes_with_cache,
};
pub use sketch::{
    DatumPlane, DatumPlaneAttachment, SketchConstraint, SketchConstraintKind, SketchDefinition, SketchEntity,
    SketchEntityGeometry, SketchPlane,
};

pub const NATIVE_DOCUMENT_SCHEMA_VERSION: u32 = 1;
