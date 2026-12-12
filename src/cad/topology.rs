//! RAi-owned geometric references and OCCT topology-history resolution.
//!
//! OCCT TShape IDs and explorer order are runtime identities, not serialized
//! names. Edge, face and vertex tokens use conservative geometric signatures
//! and reject ambiguous matches. Direct OCCT Builder History transfers surviving
//! or modified subshapes across Boolean, Fillet, Chamfer and Shell operations.

use cadrum::{Edge, Face, Solid, Tessellation, Vertex};
use serde::{Deserialize, Serialize};

use super::feature::{FeatureId, TopologyReference, TopologyReferenceKind};

const PREFIX_V1: &str = "rai-edge-v1:";
const FACE_PREFIX_V1: &str = "rai-face-v1:";
const VERTEX_PREFIX_V1: &str = "rai-vertex-v1:";
const PREFIX_V2: &str = "rai-edge-v2:";
const SAMPLE_COUNT: usize = 9;
const QUANTUM: f64 = 1.0e-6;
/// Allow bounded approximation/quantization drift between equivalent OCCT edges.
/// This is deliberately much smaller than normal interactive modeling tolerances.
const MATCH_TOLERANCE_QUANTA: i64 = 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct EdgeFingerprint {
    /// Nine equally spaced points along the edge, quantized in model units.
    /// The sequence is canonicalized so reversed edge orientation is ignored.
    samples: [[i64; 3]; SAMPLE_COUNT],
    /// Quantized total arc length; zero denotes a legacy v1 fingerprint.
    #[serde(default)]
    length_quanta: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FaceFingerprint {
    center: [i64; 3],
    area_quanta: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct VertexFingerprint {
    point: [i64; 3],
    tolerance_quanta: i64,
}

/// Capture a vertex by its world-space point and OCCT geometric tolerance.
/// Resolution requires exactly one matching vertex; explorer order is never used.
pub fn capture_vertex_reference(
    source_feature: FeatureId,
    vertex: &Vertex,
) -> Result<TopologyReference, TopologyResolutionError> {
    let fingerprint = vertex_fingerprint(vertex)?;
    let encoded = serde_json::to_string(&fingerprint)
        .map_err(|error| TopologyResolutionError::InvalidReference(error.to_string()))?;
    Ok(TopologyReference {
        source_feature,
        kind: TopologyReferenceKind::Vertex,
        persistent_name: format!("{VERTEX_PREFIX_V1}{encoded}"),
    })
}

/// Resolve a stored vertex against its source solid using a unique geometric match.
pub fn resolve_vertex_reference(
    source_feature: &FeatureId,
    solid: &Solid,
    reference: &TopologyReference,
) -> Result<Vertex, TopologyResolutionError> {
    if reference.kind != TopologyReferenceKind::Vertex || &reference.source_feature != source_feature {
        return Err(TopologyResolutionError::InvalidReference(
            "reference kind or source feature does not match the requested vertex source".into(),
        ));
    }
    let encoded = reference.persistent_name.strip_prefix(VERTEX_PREFIX_V1)
        .ok_or_else(|| TopologyResolutionError::InvalidReference("unknown vertex-name version".into()))?;
    let expected: VertexFingerprint = serde_json::from_str(encoded)
        .map_err(|error| TopologyResolutionError::InvalidReference(format!("malformed vertex fingerprint: {error}")))?;
    let mut matches = solid.iter_vertex().filter_map(|vertex| {
        vertex_fingerprint(vertex).ok()
            .filter(|actual| vertex_fingerprints_match(actual, &expected))
            .map(|_| vertex)
    });
    let Some(first) = matches.next() else {
        return Err(TopologyResolutionError::StaleReference(
            "no vertex matches the stored point/tolerance fingerprint".into(),
        ));
    };
    if matches.next().is_some() {
        return Err(TopologyResolutionError::AmbiguousReference(
            "multiple vertices share the stored point/tolerance fingerprint".into(),
        ));
    }
    Ok(first.clone())
}

/// Resolve a vertex through the exact OCCT BRepTools_History result/source pair.
pub fn resolve_vertex_reference_through_history(
    source_feature: &FeatureId,
    source_solid: &Solid,
    result_solid: &Solid,
    reference: &TopologyReference,
) -> Result<Vertex, TopologyResolutionError> {
    let source_vertex = resolve_vertex_reference(source_feature, source_solid, reference)?;
    let source_id = source_vertex.id();
    let result_shape_ids: std::collections::BTreeSet<u64> = result_solid.iter_vertex().map(|vertex| vertex.id()).collect();
    let mut result_ids = result_solid.iter_history()
        .filter_map(|[post_id, src_id]| (src_id == source_id && result_shape_ids.contains(&post_id)).then_some(post_id));
    let Some(result_id) = result_ids.next() else {
        return Err(TopologyResolutionError::StaleReference(
            "OCCT builder did not report a surviving or modified result vertex".into(),
        ));
    };
    if result_ids.next().is_some() {
        return Err(TopologyResolutionError::AmbiguousReference(
            "OCCT builder mapped this source vertex to multiple result vertices".into(),
        ));
    }
    if result_solid.iter_history().any(|[post_id, src_id]| post_id == result_id && src_id != source_id) {
        return Err(TopologyResolutionError::AmbiguousReference(
            "OCCT builder reports multiple source ancestors for this result vertex".into(),
        ));
    }
    let mut vertices = result_solid.iter_vertex().filter(|vertex| vertex.id() == result_id);
    let Some(vertex) = vertices.next() else {
        return Err(TopologyResolutionError::StaleReference(
            "OCCT vertex-history target is absent from the result solid".into(),
        ));
    };
    if vertices.next().is_some() {
        return Err(TopologyResolutionError::AmbiguousReference(
            "OCCT vertex-history target resolves to multiple result vertices".into(),
        ));
    }
    Ok(vertex.clone())
}

pub fn transfer_vertex_reference_through_history(
    source_feature: &FeatureId,
    result_feature: FeatureId,
    source_solid: &Solid,
    result_solid: &Solid,
    reference: &TopologyReference,
) -> Result<TopologyReference, TopologyResolutionError> {
    let vertex = resolve_vertex_reference_through_history(
        source_feature, source_solid, result_solid, reference,
    )?;
    capture_vertex_reference(result_feature, &vertex)
}

/// Capture a face by a conservative geometric signature. This is not a
/// universal OCCT topological name: resolution succeeds only for one match.
pub fn capture_face_reference(
    source_feature: FeatureId,
    face: &Face,
) -> Result<TopologyReference, TopologyResolutionError> {
    let fingerprint = face_fingerprint(face)?;
    let encoded = serde_json::to_string(&fingerprint)
        .map_err(|error| TopologyResolutionError::InvalidReference(error.to_string()))?;
    Ok(TopologyReference {
        source_feature,
        kind: TopologyReferenceKind::Face,
        persistent_name: format!("{FACE_PREFIX_V1}{encoded}"),
    })
}

/// Resolve a face against its source feature output. Symmetric faces are
/// rejected rather than selected by explorer order.
pub fn resolve_face_reference(
    source_feature: &FeatureId,
    solid: &Solid,
    reference: &TopologyReference,
) -> Result<Face, TopologyResolutionError> {
    if reference.kind != TopologyReferenceKind::Face || &reference.source_feature != source_feature {
        return Err(TopologyResolutionError::InvalidReference(
            "reference kind or source feature does not match the requested face source".into(),
        ));
    }
    let encoded = reference.persistent_name.strip_prefix(FACE_PREFIX_V1)
        .ok_or_else(|| TopologyResolutionError::InvalidReference("unknown face-name version".into()))?;
    let expected: FaceFingerprint = serde_json::from_str(encoded)
        .map_err(|error| TopologyResolutionError::InvalidReference(format!("malformed face fingerprint: {error}")))?;
    let mut matches = solid.iter_face().filter_map(|face| {
        face_fingerprint(face).ok()
            .filter(|actual| face_fingerprints_match(actual, &expected))
            .map(|_| face)
    });
    let Some(first) = matches.next() else {
        return Err(TopologyResolutionError::StaleReference(
            "no face matches the stored area/centroid fingerprint".into(),
        ));
    };
    if matches.next().is_some() {
        return Err(TopologyResolutionError::AmbiguousReference(
            "multiple faces share the stored area/centroid fingerprint".into(),
        ));
    }
    Ok(first.clone())
}

/// Transfer a face reference from an operation input to its output using
/// cadrum's OCCT BRepTools_History-derived face-lineage pairs. Only direct
/// builder history is supported; absent or one-to-many mappings are rejected.
pub fn resolve_face_reference_through_history(
    source_feature: &FeatureId,
    source_solid: &Solid,
    result_solid: &Solid,
    reference: &TopologyReference,
) -> Result<Face, TopologyResolutionError> {
    let source_face = resolve_face_reference(source_feature, source_solid, reference)?;
    let source_id = source_face.id();
    let result_shape_ids: std::collections::BTreeSet<u64> = result_solid.iter_face().map(|face| face.id()).collect();
    let mut result_ids = result_solid.iter_history()
        .filter_map(|[post_id, src_id]| (src_id == source_id && result_shape_ids.contains(&post_id)).then_some(post_id));
    let Some(result_id) = result_ids.next() else {
        return Err(TopologyResolutionError::StaleReference(
            "OCCT builder did not report a surviving or modified result face for this source face".into(),
        ));
    };
    if result_ids.next().is_some() {
        return Err(TopologyResolutionError::AmbiguousReference(
            "OCCT builder mapped this source face to multiple result faces".into(),
        ));
    }
    if result_solid.iter_history().any(|[post_id, src_id]| post_id == result_id && src_id != source_id) {
        return Err(TopologyResolutionError::AmbiguousReference(
            "OCCT builder reports multiple source ancestors for this result face".into(),
        ));
    }
    let mut faces = result_solid.iter_face().filter(|face| face.id() == result_id);
    let Some(face) = faces.next() else {
        return Err(TopologyResolutionError::StaleReference(
            "OCCT face-history target is absent from the result solid".into(),
        ));
    };
    if faces.next().is_some() {
        return Err(TopologyResolutionError::AmbiguousReference(
            "OCCT face-history target resolves to multiple result faces".into(),
        ));
    }
    Ok(face.clone())
}

/// Rebind a face reference to the output feature after one direct OCCT
/// builder operation. The returned token is captured from the actual history
/// descendant, so subsequent features reference the new feature identity.
pub fn transfer_face_reference_through_history(
    source_feature: &FeatureId,
    result_feature: FeatureId,
    source_solid: &Solid,
    result_solid: &Solid,
    reference: &TopologyReference,
) -> Result<TopologyReference, TopologyResolutionError> {
    let face = resolve_face_reference_through_history(
        source_feature, source_solid, result_solid, reference,
    )?;
    capture_face_reference(result_feature, &face)
}

/// Rebind an edge reference to the output feature after one direct OCCT
/// builder operation. Missing or one-to-many history remains an explicit error.
pub fn transfer_edge_reference_through_history(
    source_feature: &FeatureId,
    result_feature: FeatureId,
    source_solid: &Solid,
    result_solid: &Solid,
    reference: &TopologyReference,
) -> Result<TopologyReference, TopologyResolutionError> {
    let edge = resolve_edge_reference_through_history(
        source_feature, source_solid, result_solid, reference,
    )?;
    capture_edge_reference(result_feature, &edge)
}

/// Transfer a face selection to a new feature atomically. No partial
/// selection is returned if any source face is stale or ambiguous.
pub fn transfer_face_references_through_history(
    source_feature: &FeatureId,
    result_feature: FeatureId,
    source_solid: &Solid,
    result_solid: &Solid,
    references: &[TopologyReference],
) -> Result<Vec<TopologyReference>, TopologyResolutionError> {
    let faces = resolve_face_references_through_history(
        source_feature, source_solid, result_solid, references,
    )?;
    faces.iter()
        .map(|face| capture_face_reference(result_feature.clone(), face))
        .collect()
}

/// Transfer an edge selection to a new feature atomically.
pub fn transfer_edge_references_through_history(
    source_feature: &FeatureId,
    result_feature: FeatureId,
    source_solid: &Solid,
    result_solid: &Solid,
    references: &[TopologyReference],
) -> Result<Vec<TopologyReference>, TopologyResolutionError> {
    let edges = resolve_edge_references_through_history(
        source_feature, source_solid, result_solid, references,
    )?;
    edges.iter()
        .map(|edge| capture_edge_reference(result_feature.clone(), edge))
        .collect()
}

/// Compose the old and new outputs' OCCT builder histories to rebind references
/// after an existing feature is edited. Both outputs must descend from the same
/// unchanged builder input TShapes; missing, one-to-many, or many-to-one lineage
/// is rejected rather than inferred from geometric similarity.
pub fn transfer_topology_references_between_outputs(
    feature_id: &FeatureId,
    old_output: &Solid,
    new_output: &Solid,
    references: &[TopologyReference],
) -> Result<std::collections::BTreeMap<String, TopologyReference>, TopologyResolutionError> {
    if references.is_empty() {
        return Err(TopologyResolutionError::InvalidReference(
            "at least one topology reference is required".into(),
        ));
    }
    let mut replacements = std::collections::BTreeMap::new();
    for reference in references {
        if &reference.source_feature != feature_id {
            return Err(TopologyResolutionError::InvalidReference(
                "topology selection contains a reference from another feature output".into(),
            ));
        }
        if replacements.contains_key(&reference.persistent_name) {
            return Err(TopologyResolutionError::InvalidReference(
                "topology selection contains duplicate persistent names".into(),
            ));
        }
        let old_id = match reference.kind {
            TopologyReferenceKind::Edge => resolve_edge_reference(feature_id, old_output, reference)?.id(),
            TopologyReferenceKind::Face => resolve_face_reference(feature_id, old_output, reference)?.id(),
            TopologyReferenceKind::Vertex => resolve_vertex_reference(feature_id, old_output, reference)?.id(),
        };
        let source_ancestors: std::collections::BTreeSet<u64> = old_output.iter_history()
            .filter_map(|[post_id, source_id]| (post_id == old_id).then_some(source_id))
            .collect();
        let Some(source_id) = source_ancestors.iter().next().copied() else {
            return Err(TopologyResolutionError::StaleReference(
                "old output has no OCCT builder-history ancestor for this selected subshape".into(),
            ));
        };
        if source_ancestors.len() != 1 {
            return Err(TopologyResolutionError::AmbiguousReference(
                "old selected subshape has multiple OCCT source ancestors".into(),
            ));
        }
        let new_shape_ids: std::collections::BTreeSet<u64> = match reference.kind {
            TopologyReferenceKind::Edge => new_output.iter_edge().map(|edge| edge.id()).collect(),
            TopologyReferenceKind::Face => new_output.iter_face().map(|face| face.id()).collect(),
            TopologyReferenceKind::Vertex => new_output.iter_vertex().map(|vertex| vertex.id()).collect(),
        };
        let result_ids: std::collections::BTreeSet<u64> = new_output.iter_history()
            .filter_map(|[post_id, ancestor_id]| (ancestor_id == source_id && new_shape_ids.contains(&post_id)).then_some(post_id))
            .collect();
        let Some(new_id) = result_ids.iter().next().copied() else {
            return Err(TopologyResolutionError::StaleReference(
                "new builder output has no descendant for the old selected subshape's source ancestor".into(),
            ));
        };
        if result_ids.len() != 1 {
            return Err(TopologyResolutionError::AmbiguousReference(
                "new builder output has multiple descendants for the old selected subshape's source ancestor".into(),
            ));
        }
        let new_ancestors: std::collections::BTreeSet<u64> = new_output.iter_history()
            .filter_map(|[post_id, ancestor_id]| (post_id == new_id).then_some(ancestor_id))
            .collect();
        if new_ancestors.len() != 1 {
            return Err(TopologyResolutionError::AmbiguousReference(
                "new result subshape has multiple OCCT source ancestors".into(),
            ));
        }
        let replacement = match reference.kind {
            TopologyReferenceKind::Edge => {
                let edge = new_output.iter_edge().find(|edge| edge.id() == new_id)
                    .ok_or_else(|| TopologyResolutionError::StaleReference("history target edge is absent from the new output".into()))?;
                capture_edge_reference(feature_id.clone(), edge)?
            }
            TopologyReferenceKind::Face => {
                let face = new_output.iter_face().find(|face| face.id() == new_id)
                    .ok_or_else(|| TopologyResolutionError::StaleReference("history target face is absent from the new output".into()))?;
                capture_face_reference(feature_id.clone(), face)?
            }
            TopologyReferenceKind::Vertex => {
                let vertex = new_output.iter_vertex().find(|vertex| vertex.id() == new_id)
                    .ok_or_else(|| TopologyResolutionError::StaleReference("history target vertex is absent from the new output".into()))?;
                capture_vertex_reference(feature_id.clone(), vertex)?
            }
        };
        replacements.insert(reference.persistent_name.clone(), replacement);
    }
    Ok(replacements)
}

/// Rebind references from an active feature output back to its exact predecessor
/// solid when suppressing the feature. Every selected subshape must have exactly
/// one OCCT history ancestor that exists in the predecessor output.
pub fn transfer_topology_references_to_predecessor(
    feature_id: &FeatureId,
    old_output: &Solid,
    predecessor_output: &Solid,
    references: &[TopologyReference],
) -> Result<std::collections::BTreeMap<String, TopologyReference>, TopologyResolutionError> {
    if references.is_empty() {
        return Err(TopologyResolutionError::InvalidReference("at least one topology reference is required".into()));
    }
    let mut replacements = std::collections::BTreeMap::new();
    let mut used_targets = std::collections::HashSet::new();
    for reference in references {
        if &reference.source_feature != feature_id {
            return Err(TopologyResolutionError::InvalidReference("selection contains a reference from another feature".into()));
        }
        if replacements.contains_key(&reference.persistent_name) {
            return Err(TopologyResolutionError::InvalidReference("selection contains duplicate persistent names".into()));
        }
        let old_id = match reference.kind {
            TopologyReferenceKind::Edge => resolve_edge_reference(feature_id, old_output, reference)?.id(),
            TopologyReferenceKind::Face => resolve_face_reference(feature_id, old_output, reference)?.id(),
            TopologyReferenceKind::Vertex => resolve_vertex_reference(feature_id, old_output, reference)?.id(),
        };
        let ancestors: std::collections::BTreeSet<u64> = old_output.iter_history()
            .filter_map(|[post_id, source_id]| (post_id == old_id).then_some(source_id)).collect();
        let Some(predecessor_id) = ancestors.iter().next().copied() else {
            return Err(TopologyResolutionError::StaleReference("selected feature-output subshape has no OCCT predecessor history".into()));
        };
        if ancestors.len() != 1 {
            return Err(TopologyResolutionError::AmbiguousReference("selected feature-output subshape has multiple predecessor ancestors".into()));
        }
        if !used_targets.insert(predecessor_id) {
            return Err(TopologyResolutionError::AmbiguousReference("multiple selections converge on the same predecessor subshape".into()));
        }
        let replacement = match reference.kind {
            TopologyReferenceKind::Edge => {
                let mut matches = predecessor_output.iter_edge().filter(|edge| edge.id() == predecessor_id);
                let Some(edge) = matches.next() else { return Err(TopologyResolutionError::StaleReference("predecessor edge is absent from the pass-through solid".into())); };
                if matches.next().is_some() { return Err(TopologyResolutionError::AmbiguousReference("predecessor edge ID is not unique".into())); }
                capture_edge_reference(feature_id.clone(), edge)?
            }
            TopologyReferenceKind::Face => {
                let mut matches = predecessor_output.iter_face().filter(|face| face.id() == predecessor_id);
                let Some(face) = matches.next() else { return Err(TopologyResolutionError::StaleReference("predecessor face is absent from the pass-through solid".into())); };
                if matches.next().is_some() { return Err(TopologyResolutionError::AmbiguousReference("predecessor face ID is not unique".into())); }
                capture_face_reference(feature_id.clone(), face)?
            }
            TopologyReferenceKind::Vertex => {
                let mut matches = predecessor_output.iter_vertex().filter(|vertex| vertex.id() == predecessor_id);
                let Some(vertex) = matches.next() else { return Err(TopologyResolutionError::StaleReference("predecessor vertex is absent from the pass-through solid".into())); };
                if matches.next().is_some() { return Err(TopologyResolutionError::AmbiguousReference("predecessor vertex ID is not unique".into())); }
                capture_vertex_reference(feature_id.clone(), vertex)?
            }
        };
        replacements.insert(reference.persistent_name.clone(), replacement);
    }
    Ok(replacements)
}

/// Rebind references from a suppressed feature's predecessor pass-through solid
/// into the restored feature output using the restored OCCT builder's exact history.
pub fn transfer_topology_references_from_predecessor(
    feature_id: &FeatureId,
    predecessor_output: &Solid,
    new_output: &Solid,
    references: &[TopologyReference],
) -> Result<std::collections::BTreeMap<String, TopologyReference>, TopologyResolutionError> {
    if references.is_empty() {
        return Err(TopologyResolutionError::InvalidReference("at least one topology reference is required".into()));
    }
    let mut replacements = std::collections::BTreeMap::new();
    let mut used_targets = std::collections::HashSet::new();
    for reference in references {
        if &reference.source_feature != feature_id {
            return Err(TopologyResolutionError::InvalidReference("selection contains a reference from another feature".into()));
        }
        if replacements.contains_key(&reference.persistent_name) {
            return Err(TopologyResolutionError::InvalidReference("selection contains duplicate persistent names".into()));
        }
        let predecessor_id = match reference.kind {
            TopologyReferenceKind::Edge => resolve_edge_reference(feature_id, predecessor_output, reference)?.id(),
            TopologyReferenceKind::Face => resolve_face_reference(feature_id, predecessor_output, reference)?.id(),
            TopologyReferenceKind::Vertex => resolve_vertex_reference(feature_id, predecessor_output, reference)?.id(),
        };
        let new_shape_ids: std::collections::HashSet<u64> = match reference.kind {
            TopologyReferenceKind::Edge => new_output.iter_edge().map(|edge| edge.id()).collect(),
            TopologyReferenceKind::Face => new_output.iter_face().map(|face| face.id()).collect(),
            TopologyReferenceKind::Vertex => new_output.iter_vertex().map(|vertex| vertex.id()).collect(),
        };
        let descendants: std::collections::BTreeSet<u64> = new_output.iter_history()
            .filter_map(|[post_id, source_id]| (source_id == predecessor_id && new_shape_ids.contains(&post_id)).then_some(post_id)).collect();
        let Some(new_id) = descendants.iter().next().copied() else {
            return Err(TopologyResolutionError::StaleReference("restored feature has no descendant for the selected predecessor subshape".into()));
        };
        if descendants.len() != 1 {
            return Err(TopologyResolutionError::AmbiguousReference("restored feature maps the selected predecessor subshape to multiple descendants".into()));
        }
        let ancestors: std::collections::BTreeSet<u64> = new_output.iter_history()
            .filter_map(|[post_id, source_id]| (post_id == new_id).then_some(source_id)).collect();
        if ancestors.len() != 1 || !ancestors.contains(&predecessor_id) {
            return Err(TopologyResolutionError::AmbiguousReference("restored result subshape has missing or multiple predecessor ancestors".into()));
        }
        if !used_targets.insert(new_id) {
            return Err(TopologyResolutionError::AmbiguousReference("multiple predecessor selections converge on the same restored subshape".into()));
        }
        let replacement = match reference.kind {
            TopologyReferenceKind::Edge => {
                let edge = new_output.iter_edge().find(|edge| edge.id() == new_id)
                    .ok_or_else(|| TopologyResolutionError::StaleReference("restored history target edge is absent".into()))?;
                capture_edge_reference(feature_id.clone(), edge)?
            }
            TopologyReferenceKind::Face => {
                let face = new_output.iter_face().find(|face| face.id() == new_id)
                    .ok_or_else(|| TopologyResolutionError::StaleReference("restored history target face is absent".into()))?;
                capture_face_reference(feature_id.clone(), face)?
            }
            TopologyReferenceKind::Vertex => {
                let vertex = new_output.iter_vertex().find(|vertex| vertex.id() == new_id)
                    .ok_or_else(|| TopologyResolutionError::StaleReference("restored history target vertex is absent".into()))?;
                capture_vertex_reference(feature_id.clone(), vertex)?
            }
        };
        replacements.insert(reference.persistent_name.clone(), replacement);
    }
    Ok(replacements)
}

/// Build an atomic old-token -> new-token map for a mixed downstream selection.
/// Face, edge and vertex lineage are transferred from the same OCCT builder pass.
/// Missing, stale or one-to-many descendants reject the entire map.
pub fn transfer_topology_references_through_history(
    source_feature: &FeatureId,
    result_feature: FeatureId,
    source_solid: &Solid,
    result_solid: &Solid,
    references: &[TopologyReference],
) -> Result<std::collections::BTreeMap<String, TopologyReference>, TopologyResolutionError> {
    if references.is_empty() {
        return Err(TopologyResolutionError::InvalidReference(
            "at least one topology reference is required".into(),
        ));
    }
    let mut replacements = std::collections::BTreeMap::new();
    for reference in references {
        if &reference.source_feature != source_feature {
            return Err(TopologyResolutionError::InvalidReference(
                "topology selection contains a reference from another source feature".into(),
            ));
        }
        if replacements.contains_key(&reference.persistent_name) {
            return Err(TopologyResolutionError::InvalidReference(
                "topology selection contains duplicate persistent names".into(),
            ));
        }
        let replacement = match reference.kind {
            TopologyReferenceKind::Edge => transfer_edge_reference_through_history(
                source_feature, result_feature.clone(), source_solid, result_solid, reference,
            )?,
            TopologyReferenceKind::Face => transfer_face_reference_through_history(
                source_feature, result_feature.clone(), source_solid, result_solid, reference,
            )?,
            TopologyReferenceKind::Vertex => transfer_vertex_reference_through_history(
                source_feature, result_feature.clone(), source_solid, result_solid, reference,
            )?,
        };
        replacements.insert(reference.persistent_name.clone(), replacement);
    }
    Ok(replacements)
}

/// Resolve a set of persistent face references atomically. Duplicate references,
/// stale topology, or ambiguous geometric matches reject the entire selection.
pub fn resolve_face_references(
    source_feature: &FeatureId,
    solid: &Solid,
    references: &[TopologyReference],
) -> Result<Vec<Face>, TopologyResolutionError> {
    if references.is_empty() {
        return Err(TopologyResolutionError::InvalidReference(
            "at least one face reference is required".into(),
        ));
    }
    let mut unique = std::collections::HashSet::with_capacity(references.len());
    for reference in references {
        if !unique.insert(reference.persistent_name.as_str()) {
            return Err(TopologyResolutionError::InvalidReference(
                "the face selection contains a duplicate persistent reference".into(),
            ));
        }
    }
    references.iter()
        .map(|reference| resolve_face_reference(source_feature, solid, reference))
        .collect()
}

/// Transfer a complete face selection through one OCCT builder operation.
/// Any face without exactly one history descendant rejects the whole selection.
pub fn resolve_face_references_through_history(
    source_feature: &FeatureId,
    source_solid: &Solid,
    result_solid: &Solid,
    references: &[TopologyReference],
) -> Result<Vec<Face>, TopologyResolutionError> {
    if references.is_empty() {
        return Err(TopologyResolutionError::InvalidReference(
            "at least one face reference is required".into(),
        ));
    }
    let mut unique = std::collections::HashSet::with_capacity(references.len());
    for reference in references {
        if !unique.insert(reference.persistent_name.as_str()) {
            return Err(TopologyResolutionError::InvalidReference(
                "the face selection contains a duplicate persistent reference".into(),
            ));
        }
    }
    let resolved = references.iter()
        .map(|reference| resolve_face_reference_through_history(
            source_feature, source_solid, result_solid, reference,
        ))
        .collect::<Result<Vec<_>, _>>()?;
    let mut descendants = std::collections::HashSet::with_capacity(resolved.len());
    if resolved.iter().any(|face| !descendants.insert(face.id())) {
        return Err(TopologyResolutionError::AmbiguousReference(
            "multiple source faces converge on the same OCCT history descendant".into(),
        ));
    }
    Ok(resolved)
}

fn face_fingerprints_match(actual: &FaceFingerprint, expected: &FaceFingerprint) -> bool {
    actual.center.iter().zip(expected.center.iter())
        .all(|(a, b)| a.abs_diff(*b) <= MATCH_TOLERANCE_QUANTA as u64)
        && actual.area_quanta.abs_diff(expected.area_quanta)
            <= (MATCH_TOLERANCE_QUANTA * 5) as u64
}

fn vertex_fingerprints_match(actual: &VertexFingerprint, expected: &VertexFingerprint) -> bool {
    actual.point.iter().zip(expected.point.iter())
        .all(|(a, b)| a.abs_diff(*b) <= MATCH_TOLERANCE_QUANTA as u64)
        && actual.tolerance_quanta.abs_diff(expected.tolerance_quanta)
            <= (MATCH_TOLERANCE_QUANTA * 5) as u64
}

fn vertex_fingerprint(vertex: &Vertex) -> Result<VertexFingerprint, TopologyResolutionError> {
    let point = vertex.point();
    let tolerance = vertex.tolerance();
    if !point.is_finite() || !tolerance.is_finite() || tolerance < 0.0 {
        return Err(TopologyResolutionError::InvalidReference(
            "vertex has a non-finite point or invalid geometric tolerance".into(),
        ));
    }
    let mut quantized = [0_i64; 3];
    for (axis, value) in point.to_array().into_iter().enumerate() {
        let scaled = (value / QUANTUM).round();
        if !scaled.is_finite() || scaled < i64::MIN as f64 || scaled > i64::MAX as f64 {
            return Err(TopologyResolutionError::InvalidReference(
                "vertex coordinate exceeds persistent fingerprint range".into(),
            ));
        }
        quantized[axis] = scaled as i64;
    }
    let scaled_tolerance = (tolerance / QUANTUM).round();
    if !scaled_tolerance.is_finite() || scaled_tolerance < 0.0 || scaled_tolerance > i64::MAX as f64 {
        return Err(TopologyResolutionError::InvalidReference(
            "vertex tolerance exceeds persistent fingerprint range".into(),
        ));
    }
    Ok(VertexFingerprint { point: quantized, tolerance_quanta: scaled_tolerance as i64 })
}

fn face_fingerprint(face: &Face) -> Result<FaceFingerprint, TopologyResolutionError> {
    let center = face.center();
    let area = face.area();
    if !center.is_finite() || !area.is_finite() || area <= 0.0 {
        return Err(TopologyResolutionError::InvalidReference(
            "face has a non-finite centroid or non-positive area".into(),
        ));
    }
    let mut quantized_center = [0_i64; 3];
    for (axis, value) in center.to_array().into_iter().enumerate() {
        let scaled = (value / QUANTUM).round();
        if !scaled.is_finite() || scaled < i64::MIN as f64 || scaled > i64::MAX as f64 {
            return Err(TopologyResolutionError::InvalidReference(
                "face centroid exceeds persistent fingerprint range".into(),
            ));
        }
        quantized_center[axis] = scaled as i64;
    }
    let scaled_area = (area / QUANTUM).round();
    if !scaled_area.is_finite() || scaled_area <= 0.0 || scaled_area > i64::MAX as f64 {
        return Err(TopologyResolutionError::InvalidReference(
            "face area exceeds persistent fingerprint range".into(),
        ));
    }
    Ok(FaceFingerprint { center: quantized_center, area_quanta: scaled_area as i64 })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TopologyResolutionError {
    InvalidReference(String),
    StaleReference(String),
    AmbiguousReference(String),
}

impl std::fmt::Display for TopologyResolutionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidReference(message) => write!(f, "Invalid topology reference: {message}"),
            Self::StaleReference(message) => write!(f, "Topology reference no longer matches: {message}"),
            Self::AmbiguousReference(message) => write!(f, "Topology reference is ambiguous: {message}"),
        }
    }
}

impl std::error::Error for TopologyResolutionError {}

/// Capture an edge reference for a feature output.
///
/// The resulting token contains geometric data only; it does not persist an
/// OCCT pointer, TShape ID, or unstable edge index.
pub fn capture_edge_reference(
    source_feature: FeatureId,
    edge: &Edge,
) -> Result<TopologyReference, TopologyResolutionError> {
    let fingerprint = fingerprint(edge)?;
    let encoded = serde_json::to_string(&fingerprint)
        .map_err(|error| TopologyResolutionError::InvalidReference(error.to_string()))?;
    Ok(TopologyReference {
        source_feature,
        kind: TopologyReferenceKind::Edge,
        persistent_name: format!("{PREFIX_V2}{encoded}"),
    })
}

/// Resolve a stored edge reference against the current recomputed source solid.
///
/// Resolution requires exactly one geometric match. It deliberately refuses
/// to choose by explorer order when two edges share the same fingerprint.
pub fn resolve_edge_reference(
    source_feature: &FeatureId,
    solid: &Solid,
    reference: &TopologyReference,
) -> Result<Edge, TopologyResolutionError> {
    if reference.kind != TopologyReferenceKind::Edge || &reference.source_feature != source_feature {
        return Err(TopologyResolutionError::InvalidReference(
            "reference kind or source feature does not match the requested source".into(),
        ));
    }
    let encoded = reference.persistent_name
        .strip_prefix(PREFIX_V2)
        .or_else(|| reference.persistent_name.strip_prefix(PREFIX_V1))
        .ok_or_else(|| TopologyResolutionError::InvalidReference(
            "unknown persistent-name version".into()
        ))?;
    let expected: EdgeFingerprint = serde_json::from_str(encoded).map_err(|error| {
        TopologyResolutionError::InvalidReference(format!("malformed fingerprint: {error}"))
    })?;

    let mut matches = solid.iter_edge().filter_map(|edge| {
        fingerprint(edge)
            .ok()
            .filter(|actual| fingerprints_match(actual, &expected))
            .map(|_| edge)
    });
    let Some(first) = matches.next() else {
        return Err(TopologyResolutionError::StaleReference(
            "no edge falls within the stored geometric fingerprint tolerance".into(),
        ));
    };
    if matches.next().is_some() {
        return Err(TopologyResolutionError::AmbiguousReference(
            "multiple edges fall within the stored geometric fingerprint tolerance".into(),
        ));
    }
    // The returned edge owns its handle and remains valid independently of the
    // iterator borrow; cloning is safe here because the caller only needs a
    // transient OCCT edge argument for the next feature evaluation.
    Ok(first.clone())
}

/// Transfer an edge reference from an operation input to its output using
/// cadrum's OCCT BRepTools_History-derived edge-lineage pairs. Only direct
/// builder history is supported; absent or one-to-many mappings are rejected.
pub fn resolve_edge_reference_through_history(
    source_feature: &FeatureId,
    source_solid: &Solid,
    result_solid: &Solid,
    reference: &TopologyReference,
) -> Result<Edge, TopologyResolutionError> {
    let source_edge = resolve_edge_reference(source_feature, source_solid, reference)?;
    let source_id = source_edge.id();
    let result_shape_ids: std::collections::BTreeSet<u64> = result_solid.iter_edge().map(|edge| edge.id()).collect();
    let mut result_ids = result_solid.iter_history()
        .filter_map(|[post_id, src_id]| (src_id == source_id && result_shape_ids.contains(&post_id)).then_some(post_id));
    let Some(result_id) = result_ids.next() else {
        return Err(TopologyResolutionError::StaleReference(
            "OCCT builder did not report a surviving or modified result edge for this source edge".into(),
        ));
    };
    if result_ids.next().is_some() {
        return Err(TopologyResolutionError::AmbiguousReference(
            "OCCT builder mapped this source edge to multiple result edges".into(),
        ));
    }
    if result_solid.iter_history().any(|[post_id, src_id]| post_id == result_id && src_id != source_id) {
        return Err(TopologyResolutionError::AmbiguousReference(
            "OCCT builder reports multiple source ancestors for this result edge".into(),
        ));
    }
    let mut edges = result_solid.iter_edge().filter(|edge| edge.id() == result_id);
    let Some(edge) = edges.next() else {
        return Err(TopologyResolutionError::StaleReference(
            "OCCT edge-history target is absent from the result solid".into(),
        ));
    };
    if edges.next().is_some() {
        return Err(TopologyResolutionError::AmbiguousReference(
            "OCCT edge-history target resolves to multiple result edges".into(),
        ));
    }
    Ok(edge.clone())
}

/// Transfer a complete edge selection through one OCCT builder operation.
/// Any edge without exactly one history descendant rejects the whole selection.
pub fn resolve_edge_references_through_history(
    source_feature: &FeatureId,
    source_solid: &Solid,
    result_solid: &Solid,
    references: &[TopologyReference],
) -> Result<Vec<Edge>, TopologyResolutionError> {
    if references.is_empty() {
        return Err(TopologyResolutionError::InvalidReference(
            "at least one edge reference is required".into(),
        ));
    }
    let mut unique = std::collections::HashSet::with_capacity(references.len());
    for reference in references {
        if !unique.insert(reference.persistent_name.as_str()) {
            return Err(TopologyResolutionError::InvalidReference(
                "the edge selection contains a duplicate persistent reference".into(),
            ));
        }
    }
    let resolved = references.iter()
        .map(|reference| resolve_edge_reference_through_history(
            source_feature, source_solid, result_solid, reference,
        ))
        .collect::<Result<Vec<_>, _>>()?;
    let mut descendants = std::collections::HashSet::with_capacity(resolved.len());
    if resolved.iter().any(|edge| !descendants.insert(edge.id())) {
        return Err(TopologyResolutionError::AmbiguousReference(
            "multiple source edges converge on the same OCCT history descendant".into(),
        ));
    }
    Ok(resolved)
}

/// Resolve a set atomically: a single stale/ambiguous reference rejects the
/// entire selection, preventing partial Fillet/Chamfer application.
pub fn resolve_edge_references(
    source_feature: &FeatureId,
    solid: &Solid,
    references: &[TopologyReference],
) -> Result<Vec<Edge>, TopologyResolutionError> {
    if references.is_empty() {
        return Err(TopologyResolutionError::InvalidReference(
            "at least one edge reference is required".into(),
        ));
    }
    let mut unique = std::collections::HashSet::with_capacity(references.len());
    for reference in references {
        if !unique.insert(reference.persistent_name.as_str()) {
            return Err(TopologyResolutionError::InvalidReference(
                "the edge selection contains a duplicate persistent reference".into(),
            ));
        }
    }
    references
        .iter()
        .map(|reference| resolve_edge_reference(source_feature, solid, reference))
        .collect()
}

fn fingerprints_match(actual: &EdgeFingerprint, expected: &EdgeFingerprint) -> bool {
    let samples_match = actual.samples.iter().zip(expected.samples.iter()).all(|(left, right)| {
        left.iter().zip(right.iter()).all(|(a, b)| {
            a.abs_diff(*b) <= MATCH_TOLERANCE_QUANTA as u64
        })
    });
    // Legacy v1 names had no independent length discriminator.
    let length_matches = expected.length_quanta == 0
        || actual.length_quanta.abs_diff(expected.length_quanta)
            <= (MATCH_TOLERANCE_QUANTA * 5) as u64;
    samples_match && length_matches
}

fn fingerprint(edge: &Edge) -> Result<EdgeFingerprint, TopologyResolutionError> {
    let points = edge.approximation_segments(Tessellation {
        deflection_linear: 1.0e-5,
        deflection_angular: 0.05,
        relative_linear: false,
    });
    if points.len() < 2 || points.iter().any(|point| !point.is_finite()) {
        return Err(TopologyResolutionError::InvalidReference(
            "edge approximation did not produce finite points".into(),
        ));
    }

    let mut cumulative = Vec::with_capacity(points.len());
    cumulative.push(0.0);
    for pair in points.windows(2) {
        let segment = pair[0].distance(pair[1]);
        if !segment.is_finite() {
            return Err(TopologyResolutionError::InvalidReference(
                "edge approximation contains an invalid segment".into(),
            ));
        }
        cumulative.push(cumulative.last().copied().unwrap_or(0.0) + segment);
    }
    let total = *cumulative.last().unwrap_or(&0.0);
    if !total.is_finite() {
        return Err(TopologyResolutionError::InvalidReference(
            "edge approximation length overflowed".into(),
        ));
    }
    if total <= QUANTUM {
        return Err(TopologyResolutionError::InvalidReference(
            "zero-length edge cannot be persistently named".into(),
        ));
    }

    let scaled_length = (total / QUANTUM).round();
    if !scaled_length.is_finite()
        || scaled_length < 0.0
        || scaled_length > i64::MAX as f64
    {
        return Err(TopologyResolutionError::InvalidReference(
            "edge length exceeds persistent fingerprint range".into(),
        ));
    }
    let length_quanta = scaled_length as i64;

    let mut samples = [[0_i64; 3]; SAMPLE_COUNT];
    let mut segment_index = 0;
    for (sample_index, sample) in samples.iter_mut().enumerate() {
        let target = total * sample_index as f64 / (SAMPLE_COUNT - 1) as f64;
        while segment_index + 1 < cumulative.len() - 1
            && cumulative[segment_index + 1] < target
        {
            segment_index += 1;
        }
        let start = cumulative[segment_index];
        let end = cumulative[segment_index + 1];
        let fraction = if end > start { (target - start) / (end - start) } else { 0.0 };
        let point = points[segment_index].lerp(points[segment_index + 1], fraction);
        for (axis, value) in point.to_array().into_iter().enumerate() {
            let scaled = (value / QUANTUM).round();
            if !scaled.is_finite() || scaled < i64::MIN as f64 || scaled > i64::MAX as f64 {
                return Err(TopologyResolutionError::InvalidReference(
                    "edge coordinate exceeds persistent fingerprint range".into(),
                ));
            }
            sample[axis] = scaled as i64;
        }
    }

    let reversed = samples.iter().rev().copied().collect::<Vec<_>>();
    if reversed.as_slice() < samples.as_slice() {
        samples.reverse();
    }
    Ok(EdgeFingerprint { samples, length_quanta })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cadrum::{DVec3, Solid};

    #[test]
    fn face_reference_roundtrips_and_rejects_stale_or_wrong_source() {
        let solid = Solid::cube(DVec3::ZERO, DVec3::new(20.0, 30.0, 40.0));
        let face = solid.iter_face().next().unwrap();
        let source = FeatureId::new("extrude-main");
        let reference = capture_face_reference(source.clone(), face).unwrap();
        let encoded = serde_json::to_string(&reference).unwrap();
        let restored: TopologyReference = serde_json::from_str(&encoded).unwrap();
        let cloned = solid.clone();
        let resolved = resolve_face_reference(&source, &cloned, &restored).unwrap();
        assert_eq!(resolved.id(), face.id());

        assert!(matches!(
            resolve_face_reference(&FeatureId::new("other-feature"), &solid, &reference),
            Err(TopologyResolutionError::InvalidReference(_))
        ));
        let moved = Solid::cube(DVec3::new(100.0, 0.0, 0.0), DVec3::new(120.0, 30.0, 40.0));
        assert!(matches!(
            resolve_face_reference(&source, &moved, &reference),
            Err(TopologyResolutionError::StaleReference(_))
        ));
    }

    #[test]
    fn face_reference_sets_resolve_atomically_and_reject_duplicates() {
        let solid = Solid::cube(DVec3::ZERO, DVec3::splat(20.0));
        let source = FeatureId::new("extrude-main");
        let faces = solid.iter_face().take(2)
            .map(|face| capture_face_reference(source.clone(), face).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(resolve_face_references(&source, &solid, &faces).unwrap().len(), 2);
        assert!(matches!(
            resolve_face_references(&source, &solid, &[faces[0].clone(), faces[0].clone()]),
            Err(TopologyResolutionError::InvalidReference(_))
        ));
        let moved = Solid::cube(DVec3::new(100.0, 0.0, 0.0), DVec3::splat(120.0));
        assert!(matches!(
            resolve_face_references(&source, &moved, &faces),
            Err(TopologyResolutionError::StaleReference(_))
        ));
    }

    #[test]
    fn face_history_selection_is_all_or_nothing() {
        let source = Solid::cube(DVec3::ZERO, DVec3::splat(20.0));
        let feature = FeatureId::new("extrude-main");
        let result = source.fillet_edges(1.0, std::iter::once(source.iter_edge().next().unwrap())).unwrap();
        let history = result.iter_history().collect::<Vec<_>>();
        let preserved = source.iter_face()
            .filter(|face| history.iter().any(|[_, source_id]| *source_id == face.id()))
            .take(2)
            .map(|face| capture_face_reference(feature.clone(), face).unwrap())
            .collect::<Vec<_>>();
        if preserved.len() == 2 {
            assert_eq!(
                resolve_face_references_through_history(&feature, &source, &result, &preserved).unwrap().len(),
                2
            );
        }
        let stale = capture_face_reference(feature.clone(),
            source.iter_face().find(|face| !history.iter().any(|[_, source_id]| *source_id == face.id())).unwrap()
        ).unwrap();
        let mut selection = preserved;
        selection.push(stale);
        assert!(matches!(
            resolve_face_references_through_history(&feature, &source, &result, &selection),
            Err(TopologyResolutionError::StaleReference(_))
        ));
    }

    #[test]
    fn face_reference_transfers_through_occt_fillet_history() {
        let source = Solid::cube(DVec3::ZERO, DVec3::splat(20.0));
        let source_feature = FeatureId::new("extrude-main");
        let edge = source.iter_edge().next().unwrap();
        let result = source.fillet_edges(1.0, std::iter::once(edge)).unwrap();
        let history = result.iter_history().collect::<Vec<_>>();
        assert!(!history.is_empty());
        // Select a source face OCCT explicitly reports as surviving/modified.
        let source_face = source.iter_face()
            .find(|face| history.iter().any(|[_, source_id]| *source_id == face.id()))
            .expect("fillet history should retain at least one source face");
        let reference = capture_face_reference(source_feature.clone(), source_face).unwrap();
        let resolved = resolve_face_reference_through_history(
            &source_feature, &source, &result, &reference,
        ).unwrap();
        assert!(result.iter_face().any(|face| face.id() == resolved.id()));
    }

    #[test]
    fn edge_reference_transfers_through_occt_fillet_builder_history() {
        let source = Solid::cube(DVec3::ZERO, DVec3::splat(20.0));
        let source_feature = FeatureId::new("extrude-edge-source");
        let selected = source.iter_edge().next().unwrap();
        let selected_id = selected.id();
        let result = source.fillet_edges(1.0, std::iter::once(selected)).unwrap();
        let history = result.iter_history().collect::<Vec<_>>();
        let source_edge = source.iter_edge()
            .find(|edge| edge.id() != selected_id && history.iter().any(|[_, source_id]| *source_id == edge.id()))
            .expect("fillet builder history should retain or modify at least one source edge");
        let reference = capture_edge_reference(source_feature.clone(), source_edge).unwrap();
        let transferred = transfer_edge_reference_through_history(
            &source_feature, FeatureId::new("fillet-edge-result"), &source, &result, &reference,
        ).unwrap();
        let resolved = resolve_edge_reference(
            &transferred.source_feature, &result, &transferred,
        ).unwrap();
        assert!(result.iter_edge().any(|edge| edge.id() == resolved.id()));
    }

    #[test]
    fn vertex_reference_transfers_through_occt_fillet_builder_history() {
        let source = Solid::cube(DVec3::ZERO, DVec3::splat(20.0));
        let source_feature = FeatureId::new("extrude-vertex-source");
        let result = source.fillet_edges(1.0, std::iter::once(source.iter_edge().next().unwrap())).unwrap();
        let history = result.iter_history().collect::<Vec<_>>();
        let source_vertex = source.iter_vertex()
            .find(|vertex| history.iter().filter(|[_, source_id]| *source_id == vertex.id()).count() == 1)
            .expect("fillet builder history should retain or modify at least one source vertex");
        let reference = capture_vertex_reference(source_feature.clone(), source_vertex).unwrap();
        let encoded = serde_json::to_string(&reference).unwrap();
        let restored: TopologyReference = serde_json::from_str(&encoded).unwrap();
        assert_eq!(resolve_vertex_reference(&source_feature, &source, &restored).unwrap().id(), source_vertex.id());
        let transferred = transfer_vertex_reference_through_history(
            &source_feature, FeatureId::new("fillet-vertex-result"), &source, &result, &restored,
        ).unwrap();
        assert_eq!(transferred.kind, TopologyReferenceKind::Vertex);
        let resolved = resolve_vertex_reference(&transferred.source_feature, &result, &transferred).unwrap();
        assert!(result.iter_vertex().any(|vertex| vertex.id() == resolved.id()));
    }

    #[test]
    fn edited_modifier_rebinds_mixed_face_edge_vertex_outputs_by_composed_history() {
        let source = Solid::cube(DVec3::ZERO, DVec3::splat(20.0));
        let source_feature = FeatureId::new("extrude-rebuild-source");
        let selected = source.iter_edge().next().unwrap();
        let old_output = source.fillet_edges(1.0, std::iter::once(selected)).unwrap();
        let new_output = source.fillet_edges(1.5, std::iter::once(selected)).unwrap();
        let old_history = old_output.iter_history().collect::<Vec<_>>();
        let new_history = new_output.iter_history().collect::<Vec<_>>();
        let source_edge_ids: std::collections::BTreeSet<_> = source.iter_edge().map(|edge| edge.id()).collect();

        let edge_reference = old_output.iter_edge().find_map(|edge| {
            let ancestors: std::collections::BTreeSet<_> = old_history.iter()
                .filter_map(|[post, source]| (*post == edge.id()).then_some(*source)).collect();
            if ancestors.len() != 1 { return None; }
            let source_id = *ancestors.iter().next().unwrap();
            let descendants: std::collections::BTreeSet<_> = new_history.iter()
                .filter_map(|[post, source]| (*source == source_id && new_output.iter_edge().any(|item| item.id() == *post)).then_some(*post)).collect();
            (descendants.len() == 1).then(|| capture_edge_reference(source_feature.clone(), edge).unwrap())
        }).expect("at least one edge must have unique common builder ancestry");
        let face_reference = old_output.iter_face().find_map(|face| {
            let ancestors: std::collections::BTreeSet<_> = old_history.iter()
                .filter_map(|[post, source]| (*post == face.id()).then_some(*source)).collect();
            if ancestors.len() != 1 { return None; }
            let source_id = *ancestors.iter().next().unwrap();
            // The edited Fillet face is generated from a source edge, not a source face.
            if !source_edge_ids.contains(&source_id) { return None; }
            let descendants: std::collections::BTreeSet<_> = new_history.iter()
                .filter_map(|[post, source]| (*source == source_id && new_output.iter_face().any(|item| item.id() == *post)).then_some(*post)).collect();
            (descendants.len() == 1).then(|| capture_face_reference(source_feature.clone(), face).unwrap())
        }).expect("at least one face must have unique common builder ancestry");
        let vertex_reference = old_output.iter_vertex().find_map(|vertex| {
            let ancestors: std::collections::BTreeSet<_> = old_history.iter()
                .filter_map(|[post, source]| (*post == vertex.id()).then_some(*source)).collect();
            if ancestors.len() != 1 { return None; }
            let source_id = *ancestors.iter().next().unwrap();
            let descendants: std::collections::BTreeSet<_> = new_history.iter()
                .filter_map(|[post, source]| (*source == source_id && new_output.iter_vertex().any(|item| item.id() == *post)).then_some(*post)).collect();
            (descendants.len() == 1).then(|| capture_vertex_reference(source_feature.clone(), vertex).unwrap())
        }).expect("at least one vertex must have unique common builder ancestry");

        let replacements = transfer_topology_references_between_outputs(
            &source_feature, &old_output, &new_output,
            &[edge_reference.clone(), face_reference.clone(), vertex_reference.clone()],
        ).unwrap();
        assert_eq!(replacements.len(), 3);
        for original in [&edge_reference, &face_reference, &vertex_reference] {
            let replacement = &replacements[&original.persistent_name];
            assert_eq!(replacement.source_feature, source_feature);
            match replacement.kind {
                TopologyReferenceKind::Edge => { resolve_edge_reference(&source_feature, &new_output, replacement).unwrap(); }
                TopologyReferenceKind::Face => { resolve_face_reference(&source_feature, &new_output, replacement).unwrap(); }
                TopologyReferenceKind::Vertex => { resolve_vertex_reference(&source_feature, &new_output, replacement).unwrap(); }
            }
        }
    }

    #[test]
    fn suppress_restore_rebinds_mixed_topology_through_exact_builder_history() {
        let predecessor = Solid::cube(DVec3::ZERO, DVec3::splat(20.0));
        let feature_id = FeatureId::new("fillet-suppress-source");
        let selected = predecessor.iter_edge().next().unwrap();
        let active_output = predecessor.fillet_edges(1.0, std::iter::once(selected)).unwrap();
        let history: Vec<[u64; 2]> = active_output.iter_history().collect();
        let unique_ancestor = |id: u64| {
            let ancestors: std::collections::BTreeSet<_> = history.iter()
                .filter_map(|[post, source]| (*post == id).then_some(*source)).collect();
            (ancestors.len() == 1).then(|| *ancestors.iter().next().unwrap())
        };
        let edge = active_output.iter_edge().find(|edge| unique_ancestor(edge.id())
            .is_some_and(|id| predecessor.iter_edge().any(|item| item.id() == id)))
            .expect("Fillet should preserve an edge with one predecessor");
        let face = active_output.iter_face().find(|face| unique_ancestor(face.id())
            .is_some_and(|id| predecessor.iter_face().any(|item| item.id() == id)))
            .expect("Fillet should preserve a face with one predecessor");
        let vertex = active_output.iter_vertex().find(|vertex| unique_ancestor(vertex.id())
            .is_some_and(|id| predecessor.iter_vertex().any(|item| item.id() == id)))
            .expect("Fillet should preserve a vertex with one predecessor");
        let references = vec![
            capture_edge_reference(feature_id.clone(), edge).unwrap(),
            capture_face_reference(feature_id.clone(), face).unwrap(),
            capture_vertex_reference(feature_id.clone(), vertex).unwrap(),
        ];

        let suppressed = transfer_topology_references_to_predecessor(
            &feature_id, &active_output, &predecessor, &references,
        ).unwrap();
        assert_eq!(suppressed.len(), 3);
        let predecessor_references: Vec<_> = suppressed.into_values().collect();
        for reference in &predecessor_references {
            match reference.kind {
                TopologyReferenceKind::Edge => { resolve_edge_reference(&feature_id, &predecessor, reference).unwrap(); }
                TopologyReferenceKind::Face => { resolve_face_reference(&feature_id, &predecessor, reference).unwrap(); }
                TopologyReferenceKind::Vertex => { resolve_vertex_reference(&feature_id, &predecessor, reference).unwrap(); }
            }
        }

        let restored = transfer_topology_references_from_predecessor(
            &feature_id, &predecessor, &active_output, &predecessor_references,
        ).unwrap();
        assert_eq!(restored.len(), 3);
        for reference in restored.values() {
            match reference.kind {
                TopologyReferenceKind::Edge => { resolve_edge_reference(&feature_id, &active_output, reference).unwrap(); }
                TopologyReferenceKind::Face => { resolve_face_reference(&feature_id, &active_output, reference).unwrap(); }
                TopologyReferenceKind::Vertex => { resolve_vertex_reference(&feature_id, &active_output, reference).unwrap(); }
            }
        }
    }

    #[test]
    fn mixed_edge_face_vertex_selection_transfers_through_boolean_history() {
        let source = Solid::cube(DVec3::ZERO, DVec3::splat(10.0));
        let tool = Solid::cube(DVec3::new(5.0, 0.0, 0.0), DVec3::splat(10.0));
        let result = (&source + &tool).build().expect("overlapping solids should fuse");
        let history: Vec<[u64; 2]> = result.iter_history().collect();
        let has_unique_descendant = |source_id: u64| {
            let mut matches = history.iter().filter(|[_, ancestor]| *ancestor == source_id);
            let Some([result_id, _]) = matches.next() else { return false; };
            matches.next().is_none()
                && history.iter().all(|[candidate, ancestor]| *candidate != *result_id || *ancestor == source_id)
        };
        let source_feature = FeatureId::new("boolean-source");
        let result_feature = FeatureId::new("boolean-result");
        let edge = source.iter_edge().find(|edge| has_unique_descendant(edge.id()))
            .expect("Boolean history should retain at least one uniquely mapped source edge");
        let face = source.iter_face().find(|face| has_unique_descendant(face.id()))
            .expect("Boolean history should retain at least one uniquely mapped source face");
        let vertex = source.iter_vertex().find(|vertex| has_unique_descendant(vertex.id()))
            .expect("Boolean history should retain at least one uniquely mapped source vertex");
        let references = vec![
            capture_edge_reference(source_feature.clone(), edge).unwrap(),
            capture_face_reference(source_feature.clone(), face).unwrap(),
            capture_vertex_reference(source_feature.clone(), vertex).unwrap(),
        ];
        let transferred = transfer_topology_references_through_history(
            &source_feature, result_feature.clone(), &source, &result, &references,
        ).unwrap();
        assert_eq!(transferred.len(), 3);
        assert!(transferred.values().all(|reference| reference.source_feature == result_feature));
        for reference in transferred.values() {
            match reference.kind {
                TopologyReferenceKind::Edge => { resolve_edge_reference(&result_feature, &result, reference).unwrap(); }
                TopologyReferenceKind::Face => { resolve_face_reference(&result_feature, &result, reference).unwrap(); }
                TopologyReferenceKind::Vertex => { resolve_vertex_reference(&result_feature, &result, reference).unwrap(); }
            }
        }
    }

    #[test]
    fn topology_selection_transfer_is_atomic_and_rejects_duplicate_names() {
        let source = Solid::cube(DVec3::ZERO, DVec3::splat(20.0));
        let result = source.fillet_edges(1.0, std::iter::once(source.iter_edge().next().unwrap())).unwrap();
        let history = result.iter_history().collect::<Vec<_>>();
        let source_id = FeatureId::new("extrude-base");
        let result_id = FeatureId::new("fillet-1");
        let references = source.iter_face()
            .filter(|face| history.iter().any(|[_, source_id]| *source_id == face.id()))
            .take(2)
            .map(|face| capture_face_reference(source_id.clone(), face).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(references.len(), 2, "fixture must expose two history-preserved faces");
        let transferred = transfer_face_references_through_history(
            &source_id, result_id.clone(), &source, &result, &references,
        ).unwrap();
        assert_eq!(transferred.len(), 2);
        assert!(transferred.iter().all(|reference| reference.source_feature == result_id));
        assert!(matches!(
            transfer_face_references_through_history(
                &source_id, result_id, &source, &result,
                &[references[0].clone(), references[0].clone()],
            ),
            Err(TopologyResolutionError::InvalidReference(_))
        ));
    }

    #[test]
    fn face_reference_can_be_rebound_to_next_feature_after_fillet() {
        let source = Solid::cube(DVec3::ZERO, DVec3::splat(20.0));
        let result = source.fillet_edges(1.0, std::iter::once(source.iter_edge().next().unwrap())).unwrap();
        let history = result.iter_history().collect::<Vec<_>>();
        let source_face = source.iter_face()
            .find(|face| history.iter().any(|[_, source_id]| *source_id == face.id()))
            .expect("fillet should preserve at least one face");
        let source_id = FeatureId::new("extrude-base");
        let result_id = FeatureId::new("fillet-1");
        let reference = capture_face_reference(source_id.clone(), source_face).unwrap();
        let transferred = transfer_face_reference_through_history(
            &source_id, result_id.clone(), &source, &result, &reference,
        ).unwrap();
        assert_eq!(transferred.source_feature, result_id);
        assert_eq!(transferred.kind, TopologyReferenceKind::Face);
        assert!(resolve_face_reference(&transferred.source_feature, &result, &transferred).is_ok());
    }

    #[test]
    fn edge_selection_transfer_rebinds_every_history_descendant() {
        let source = Solid::cube(DVec3::ZERO, DVec3::splat(20.0));
        let result = source.fillet_edges(1.0, std::iter::once(source.iter_edge().next().unwrap())).unwrap();
        let history = result.iter_history().collect::<Vec<_>>();
        let source_id = FeatureId::new("extrude-base");
        let result_id = FeatureId::new("fillet-1");
        let references = source.iter_edge()
            .filter(|edge| history.iter().any(|[_, source_id]| *source_id == edge.id()))
            .take(2)
            .map(|edge| capture_edge_reference(source_id.clone(), edge).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(references.len(), 2, "fixture must expose two history-preserved edges");
        let transferred = transfer_edge_references_through_history(
            &source_id, result_id.clone(), &source, &result, &references,
        ).unwrap();
        assert_eq!(transferred.len(), 2);
        assert!(transferred.iter().all(|reference| {
            reference.source_feature == result_id && reference.kind == TopologyReferenceKind::Edge
        }));
    }

    #[test]
    fn edge_reference_can_be_rebound_to_next_feature_after_fillet() {
        let source = Solid::cube(DVec3::ZERO, DVec3::splat(20.0));
        let result = source.fillet_edges(1.0, std::iter::once(source.iter_edge().next().unwrap())).unwrap();
        let history = result.iter_history().collect::<Vec<_>>();
        let source_edge = source.iter_edge()
            .find(|edge| history.iter().any(|[_, source_id]| *source_id == edge.id()))
            .expect("fillet should preserve at least one edge");
        let source_id = FeatureId::new("extrude-base");
        let result_id = FeatureId::new("fillet-1");
        let reference = capture_edge_reference(source_id.clone(), source_edge).unwrap();
        let transferred = transfer_edge_reference_through_history(
            &source_id, result_id.clone(), &source, &result, &reference,
        ).unwrap();
        assert_eq!(transferred.source_feature, result_id);
        assert_eq!(transferred.kind, TopologyReferenceKind::Edge);
        assert!(resolve_edge_reference(&transferred.source_feature, &result, &transferred).is_ok());
    }

    #[test]
    fn face_history_transfer_rejects_operations_without_occt_lineage() {
        let source = Solid::cube(DVec3::ZERO, DVec3::splat(10.0));
        let feature = FeatureId::new("extrude-main");
        let reference = capture_face_reference(feature.clone(), source.iter_face().next().unwrap()).unwrap();
        let cloned = source.clone();
        assert!(cloned.iter_history().next().is_none());
        assert!(matches!(
            resolve_face_reference_through_history(&feature, &source, &cloned, &reference),
            Err(TopologyResolutionError::StaleReference(_))
        ));
    }

    #[test]
    fn edge_reference_resolves_after_shape_clone_and_document_roundtrip() {
        let solid = Solid::cube(DVec3::ZERO, DVec3::new(20.0, 30.0, 40.0));
        let edge = solid.iter_edge().next().unwrap();
        let source = FeatureId::new("extrude-main");
        let reference = capture_edge_reference(source.clone(), edge).unwrap();
        let encoded = serde_json::to_string(&reference).unwrap();
        let restored: TopologyReference = serde_json::from_str(&encoded).unwrap();

        // Solid::clone deep-copies the OCCT topology and changes TShape IDs.
        let cloned = solid.clone();
        let resolved = resolve_edge_reference(&source, &cloned, &restored).unwrap();
        assert_eq!(fingerprint(edge).unwrap(), fingerprint(&resolved).unwrap());
        assert_ne!(edge.id(), resolved.id());
    }

    #[test]
    fn edge_reference_v2_adds_length_discriminator_and_reads_legacy_v1() {
        let solid = Solid::cube(DVec3::ZERO, DVec3::new(20.0, 30.0, 40.0));
        let edge = solid.iter_edge().next().unwrap();
        let source = FeatureId::new("extrude-main");
        let current = capture_edge_reference(source.clone(), edge).unwrap();
        assert!(current.persistent_name.starts_with(PREFIX_V2));

        // Existing .rai documents with v1 names remain readable.
        let encoded = current.persistent_name.strip_prefix(PREFIX_V2).unwrap();
        let mut legacy: serde_json::Value = serde_json::from_str(encoded).unwrap();
        legacy.as_object_mut().unwrap().remove("length_quanta");
        let legacy_reference = TopologyReference {
            source_feature: source.clone(),
            kind: TopologyReferenceKind::Edge,
            persistent_name: format!("{PREFIX_V1}{}", serde_json::to_string(&legacy).unwrap()),
        };
        assert!(resolve_edge_reference(&source, &solid, &legacy_reference).is_ok());

        // A v2 reference is rejected when the candidate edge length changes,
        // even if its sampled coordinates are close enough to pass point tolerance.
        let mut wrong_length = current;
        let mut fingerprint: serde_json::Value = serde_json::from_str(
            wrong_length.persistent_name.strip_prefix(PREFIX_V2).unwrap()
        ).unwrap();
        fingerprint["length_quanta"] = serde_json::Value::from(1_i64);
        wrong_length.persistent_name = format!("{PREFIX_V2}{}", serde_json::to_string(&fingerprint).unwrap());
        assert!(matches!(
            resolve_edge_reference(&source, &solid, &wrong_length),
            Err(TopologyResolutionError::StaleReference(_))
        ));
    }

    #[test]
    fn resolving_edge_reference_set_rejects_duplicates_atomically() {
        let solid = Solid::cube(DVec3::ZERO, DVec3::splat(10.0));
        let source = FeatureId::new("extrude-main");
        let reference = capture_edge_reference(source.clone(), solid.iter_edge().next().unwrap()).unwrap();

        assert!(matches!(
            resolve_edge_references(&source, &solid, &[reference.clone(), reference]),
            Err(TopologyResolutionError::InvalidReference(_))
        ));
    }

    #[test]
    fn edge_reference_survives_small_approximation_drift_but_not_real_geometry_change() {
        let original = Solid::cube(DVec3::ZERO, DVec3::splat(10.0));
        let edge = original.iter_edge().next().unwrap();
        let source = FeatureId::new("extrude-main");
        let reference = capture_edge_reference(source.clone(), edge).unwrap();

        // A tiny translation stays inside the explicit geometric matching tolerance.
        let slightly_shifted = Solid::cube(
            DVec3::splat(1.0e-5),
            DVec3::splat(10.0 + 1.0e-5),
        );
        assert!(resolve_edge_reference(&source, &slightly_shifted, &reference).is_ok());

        // A materially changed location must not be silently rebound.
        let changed = Solid::cube(
            DVec3::splat(1.0e-3),
            DVec3::splat(10.0 + 1.0e-3),
        );
        assert!(matches!(
            resolve_edge_reference(&source, &changed, &reference),
            Err(TopologyResolutionError::StaleReference(_))
        ));
    }

    #[test]
    fn edge_reference_rejects_wrong_source_and_unknown_version() {
        let solid = Solid::cube(DVec3::ZERO, DVec3::splat(10.0));
        let edge = solid.iter_edge().next().unwrap();
        let source = FeatureId::new("extrude-main");
        let reference = capture_edge_reference(source.clone(), edge).unwrap();

        assert!(matches!(
            resolve_edge_reference(&FeatureId::new("other-feature"), &solid, &reference),
            Err(TopologyResolutionError::InvalidReference(_))
        ));

        let mut malformed = reference;
        malformed.persistent_name = "edge-index:3".into();
        assert!(matches!(
            resolve_edge_reference(&source, &solid, &malformed),
            Err(TopologyResolutionError::InvalidReference(_))
        ));
    }

    #[test]
    fn edge_reference_reports_stale_geometry_instead_of_using_an_index() {
        let first = Solid::cube(DVec3::ZERO, DVec3::splat(10.0));
        let edge = first.iter_edge().next().unwrap();
        let source = FeatureId::new("extrude-main");
        let reference = capture_edge_reference(source.clone(), edge).unwrap();

        let changed = Solid::cube(DVec3::new(100.0, 0.0, 0.0), DVec3::splat(110.0));
        assert!(matches!(
            resolve_edge_reference(&source, &changed, &reference),
            Err(TopologyResolutionError::StaleReference(_))
        ));
    }

    #[test]
    fn edge_history_transfer_rejects_missing_lineage_and_invalid_batches() {
        let source_solid = Solid::cube(DVec3::ZERO, DVec3::splat(10.0));
        let result_solid = Solid::cube(DVec3::ZERO, DVec3::splat(10.0));
        let source = FeatureId::new("extrude-main");
        let reference = capture_edge_reference(
            source.clone(), source_solid.iter_edge().next().unwrap(),
        ).unwrap();

        assert!(matches!(
            resolve_edge_reference_through_history(
                &source, &source_solid, &result_solid, &reference,
            ),
            Err(TopologyResolutionError::StaleReference(_))
        ));
        assert!(matches!(
            resolve_edge_references_through_history(
                &source, &source_solid, &result_solid, &[],
            ),
            Err(TopologyResolutionError::InvalidReference(_))
        ));
        assert!(matches!(
            resolve_edge_references_through_history(
                &source, &source_solid, &result_solid,
                &[reference.clone(), reference],
            ),
            Err(TopologyResolutionError::InvalidReference(_))
        ));
    }

}
