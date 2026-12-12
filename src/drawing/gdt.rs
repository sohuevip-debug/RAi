//! Structured geometric-dimensioning-and-tolerancing intent.
//!
//! GD&T is authored as semantic, topology-bound data. This module deliberately
//! does not claim to render symbols or certify ISO 1101 / ASME Y14.5 output.
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use crate::cad::{TopologyReference, TopologyReferenceKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all="snake_case")]
pub enum DatumModifier { RegardlessOfMaterial, MaximumMaterial, LeastMaterial }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatumFeatureIntent {
    pub id: String,
    /// Unique datum letter A-Z.
    pub label: String,
    pub view_id: String,
    /// Persistent OCCT Face/Edge reference, never a screen-space pick.
    pub reference: TopologyReference,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all="snake_case")]
pub enum GdtCharacteristic {
    Straightness, Flatness, Circularity, Cylindricity, ProfileOfLine, ProfileOfSurface,
    Parallelism, Perpendicularity, Angularity, Position, Concentricity, Symmetry,
    CircularRunout, TotalRunout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all="snake_case")]
pub enum ToleranceZone { None, Diameter, SphericalDiameter, Projected }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatumReferenceIntent {
    pub datum_label: String,
    #[serde(default, skip_serializing_if="Option::is_none")]
    pub modifier: Option<DatumModifier>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeatureControlFrameIntent {
    pub id: String,
    pub view_id: String,
    pub characteristic: GdtCharacteristic,
    /// Tolerance in the drawing's declared units.
    pub tolerance: f64,
    pub zone: ToleranceZone,
    #[serde(default, skip_serializing_if="Option::is_none")]
    pub material_condition: Option<DatumModifier>,
    /// Ordered primary, secondary, and tertiary datum references.
    #[serde(default)]
    pub datums: Vec<DatumReferenceIntent>,
    pub controlled_feature: TopologyReference,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GdtIntent {
    #[serde(default)]
    pub datums: Vec<DatumFeatureIntent>,
    #[serde(default)]
    pub frames: Vec<FeatureControlFrameIntent>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GdtProblem { pub item_id: String, pub message: String }

fn valid_reference(r:&TopologyReference)->bool {
    !r.source_feature.0.trim().is_empty() && !r.persistent_name.trim().is_empty()
        && matches!(r.kind,TopologyReferenceKind::Face|TopologyReferenceKind::Edge)
}

impl GdtIntent {
    /// Validate semantic references and frame structure. Datum geometry
    /// suitability (e.g. planarity) remains an OCCT resolution responsibility.
    pub fn validate(&self, known_views:&BTreeSet<String>)->Vec<GdtProblem> {
        let mut out=Vec::new(); let mut ids=BTreeSet::new(); let mut labels=BTreeSet::new();
        for d in &self.datums {
            if d.id.trim().is_empty() || !ids.insert(d.id.clone()) {
                out.push(GdtProblem{item_id:d.id.clone(),message:"Datum symbol ID is empty or duplicated.".into()});
            }
            if d.label.len()!=1 || !d.label.as_bytes()[0].is_ascii_uppercase() || !labels.insert(d.label.clone()) {
                out.push(GdtProblem{item_id:d.id.clone(),message:"Datum labels must be unique single uppercase letters A-Z.".into()});
            }
            if !known_views.contains(&d.view_id) {
                out.push(GdtProblem{item_id:d.id.clone(),message:format!("Datum symbol references unknown view '{}'.",d.view_id)});
            }
            if !valid_reference(&d.reference) {
                out.push(GdtProblem{item_id:d.id.clone(),message:"Datum feature requires a persistent OCCT Face or Edge reference.".into()});
            }
        }
        for f in &self.frames {
            if f.id.trim().is_empty() || !ids.insert(f.id.clone()) {
                out.push(GdtProblem{item_id:f.id.clone(),message:"Feature-control-frame ID is empty or duplicated.".into()});
            }
            if !known_views.contains(&f.view_id) {
                out.push(GdtProblem{item_id:f.id.clone(),message:format!("Feature control frame references unknown view '{}'.",f.view_id)});
            }
            if !f.tolerance.is_finite() || f.tolerance<=0.0 {
                out.push(GdtProblem{item_id:f.id.clone(),message:"Geometric tolerance must be finite and greater than zero.".into()});
            }
            if !valid_reference(&f.controlled_feature) {
                out.push(GdtProblem{item_id:f.id.clone(),message:"Controlled feature requires a persistent OCCT Face or Edge reference.".into()});
            }
            if f.datums.len()>3 {
                out.push(GdtProblem{item_id:f.id.clone(),message:"A feature control frame may reference at most three ordered datums.".into()});
            }
            let mut used=BTreeSet::new();
            for d in &f.datums {
                if !labels.contains(&d.datum_label) {
                    out.push(GdtProblem{item_id:f.id.clone(),message:format!("Referenced datum '{}' has no datum feature symbol.",d.datum_label)});
                }
                if !used.insert(d.datum_label.clone()) {
                    out.push(GdtProblem{item_id:f.id.clone(),message:format!("Datum '{}' is repeated in one feature control frame.",d.datum_label)});
                }
            }
            if matches!(f.zone,ToleranceZone::Diameter|ToleranceZone::SphericalDiameter)
                && !matches!(f.characteristic,GdtCharacteristic::Position|GdtCharacteristic::ProfileOfLine|GdtCharacteristic::ProfileOfSurface) {
                out.push(GdtProblem{item_id:f.id.clone(),message:"Diameter tolerance-zone modifier is not supported for this characteristic.".into()});
            }
            if f.zone==ToleranceZone::Projected
                && !matches!(f.characteristic,GdtCharacteristic::Position|GdtCharacteristic::Perpendicularity|GdtCharacteristic::Parallelism) {
                out.push(GdtProblem{item_id:f.id.clone(),message:"Projected tolerance zone is not supported for this characteristic.".into()});
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cad::{FeatureId,TopologyReferenceKind};
    fn face(name:&str)->TopologyReference {
        TopologyReference{source_feature:FeatureId::new("pad"),kind:TopologyReferenceKind::Face,persistent_name:name.into()}
    }
    #[test]
    fn accepts_topology_bound_datum_and_position_frame() {
        let value=GdtIntent{
            datums:vec![DatumFeatureIntent{id:"datum-a".into(),label:"A".into(),view_id:"front".into(),reference:face("face-1")}],
            frames:vec![FeatureControlFrameIntent{id:"position-1".into(),view_id:"front".into(),characteristic:GdtCharacteristic::Position,tolerance:0.1,zone:ToleranceZone::Diameter,material_condition:Some(DatumModifier::MaximumMaterial),datums:vec![DatumReferenceIntent{datum_label:"A".into(),modifier:None}],controlled_feature:face("face-2")}],
        };
        assert!(value.validate(&BTreeSet::from(["front".into()])).is_empty());
        assert_eq!(serde_json::from_str::<GdtIntent>(&serde_json::to_string(&value).unwrap()).unwrap(),value);
    }
    #[test]
    fn rejects_unresolved_datum_nonfinite_tolerance_and_invalid_zone() {
        let value=GdtIntent{
            datums:vec![DatumFeatureIntent{id:"datum-a".into(),label:"A".into(),view_id:"front".into(),reference:face("face-1")}],
            frames:vec![FeatureControlFrameIntent{id:"flatness-1".into(),view_id:"front".into(),characteristic:GdtCharacteristic::Flatness,tolerance:f64::NAN,zone:ToleranceZone::Diameter,material_condition:None,datums:vec![DatumReferenceIntent{datum_label:"Z".into(),modifier:None}],controlled_feature:face("face-2")}],
        };
        let errors=value.validate(&BTreeSet::from(["front".into()]));
        assert!(errors.iter().any(|p|p.message.contains("greater than zero")));
        assert!(errors.iter().any(|p|p.message.contains("no datum feature symbol")));
        assert!(errors.iter().any(|p|p.message.contains("not supported")));
    }
}
