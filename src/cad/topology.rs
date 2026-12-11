//! RAi-owned persistent references for B-Rep edges.
//!
//! OCCT TShape IDs and explorer order are runtime identities, not persistent
//! names. This module stores a quantized geometric fingerprint instead and
//! resolves it against the recomputed source feature. Symmetric/duplicate
//! geometry is reported as ambiguous rather than guessed.

use cadrum::{Edge, Solid, Tessellation};
use serde::{Deserialize, Serialize};

use super::feature::{FeatureId, TopologyReference, TopologyReferenceKind};

const PREFIX_V1: &str = "rai-edge-v1:";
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
}
