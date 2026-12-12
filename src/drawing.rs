//! Native engineering-drawing intent and planning contracts.
//!
//! This module deliberately stores drawing intent separately from OCCT handles.
//! A drawing spec is stable, serializable author intent; a drawing plan is a
//! revision-bound result of geometric analysis and layout. Renderers must consume
//! a plan rather than inventing dimensions or silently dropping annotations.
//!
//! The document contract, exact OCCT projection/section producers, and native DXF
//! writer are separate stages. Geometric computation must use OCCT through cadrum;
//! production drawing geometry must not substitute tessellated meshes.

pub mod projection;
pub mod occt;
pub mod dxf;
pub mod layout;
pub mod dimensions;
pub mod svg;
pub mod svg_sheet;
pub mod validation;
pub mod pdf;
pub mod release;
pub mod gdt;
pub mod gdt_layout;
pub mod annotations;
pub use annotations::{audit_drawing_annotations, plan_drawing_annotations, DrawingAnnotationPlan, PlannedDrawingNote};
pub use gdt_layout::{audit_gdt_annotations, plan_gdt_annotations, write_drawing_svg_sheets_with_gdt, write_sheet_svg_with_gdt, GdtAttachment, PlannedGdtAnnotations};

pub use layout::plan_projection_layout;
pub use dimensions::{plan_projection_layout_with_cache, plan_projection_layout_with_solids};
pub use svg::{write_projection_svg, SvgExportOptions};
pub use svg_sheet::{write_drawing_svg_sheets, write_sheet_svg};
pub use validation::audit_drawing_plan;
pub use pdf::{write_drawing_pdf, write_drawing_pdf_with_gdt, PdfExportOptions};
pub use dxf::{write_drawing_dxf_sheets_with_gdt, write_sheet_dxf_with_gdt};

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

use crate::cad::TopologyReference;

pub const DRAWING_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DrawingStandard { Iso, Asme }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DrawingUnits { Millimeter, Inch }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SheetSize { A4, A3, A2, A1, A0 }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SheetOrientation { Landscape, Portrait }

/// A positive rational scale. 1:2 is numerator=1, denominator=2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrawingScale {
    pub numerator: u32,
    pub denominator: u32,
}

impl DrawingScale {
    pub const FULL_SIZE: Self = Self { numerator: 1, denominator: 1 };

    pub fn validate(self) -> Result<(), String> {
        if self.numerator == 0 || self.denominator == 0 {
            return Err("Drawing scale numerator and denominator must be positive.".into());
        }
        Ok(())
    }

    pub fn factor(self) -> f64 {
        self.numerator as f64 / self.denominator as f64
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SheetPolicy {
    pub preferred_size: SheetSize,
    pub orientation: SheetOrientation,
    pub max_sheets: u8,
    pub preferred_scale: DrawingScale,
    pub minimum_scale: DrawingScale,
}

impl Default for SheetPolicy {
    fn default() -> Self {
        Self {
            preferred_size: SheetSize::A3,
            orientation: SheetOrientation::Landscape,
            max_sheets: 3,
            preferred_scale: DrawingScale::FULL_SIZE,
            minimum_scale: DrawingScale { numerator: 1, denominator: 10 },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ViewKind {
    Front,
    Top,
    Right,
    Left,
    Bottom,
    Isometric,
    Section {
        parent_view_id: String,
        origin_mm: [f64; 3],
        normal: [f64; 3],
        label: String,
    },
    Detail {
        parent_view_id: String,
        boundary_reference: TopologyReference,
        label: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViewIntent {
    pub id: String,
    pub kind: ViewKind,
    /// None lets the planner choose a scale that satisfies sheet and readability rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<DrawingScale>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DimensionKind { Linear, Diameter, Radius, Angle, Coordinate, HoleCallout }

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PlacementPreference { #[default] Automatic, OutsideView, InsideView }

/// A dimension stores what the author wants measured, never a copied measured value
/// or sheet coordinate. The plan resolves values from the referenced OCCT model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DimensionIntent {
    pub id: String,
    pub view_id: String,
    pub kind: DimensionKind,
    pub references: Vec<TopologyReference>,
    #[serde(default)]
    pub placement: PlacementPreference,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suffix: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoteKind { General, Feature, Manufacturing, Inspection }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrawingNote {
    pub id: String,
    pub text: String,
    pub kind: NoteKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TitleBlock {
    #[serde(default)]
    pub drawing_number: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub revision: String,
    #[serde(default)]
    pub material: String,
    #[serde(default)]
    pub drawn_by: String,
    #[serde(default)]
    pub checked_by: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DrawingSpec {
    pub schema_version: u32,
    pub id: String,
    pub model_document_id: String,
    /// Drawing specs are bound to a model revision; stale specs must be re-planned.
    pub model_revision: u64,
    pub standard: DrawingStandard,
    pub units: DrawingUnits,
    #[serde(default)]
    pub sheet: SheetPolicy,
    pub title_block: TitleBlock,
    pub views: Vec<ViewIntent>,
    #[serde(default)]
    pub dimensions: Vec<DimensionIntent>,
    #[serde(default)]
    pub notes: Vec<DrawingNote>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProblemSeverity { Info, Warning, Error }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DrawingProblemCode {
    UnsupportedSchema,
    EmptyIdentifier,
    DuplicateIdentifier,
    StaleModelRevision,
    WrongModel,
    InvalidSheetPolicy,
    InvalidScale,
    MissingView,
    InvalidSectionPlane,
    InvalidReferenceCount,
    MissingNoteText,
    LayoutOverflow,
    AnnotationCollision,
    UnresolvedTopologyReference,
    UnsupportedProjection,
    InvalidGdtIntent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrawingProblem {
    pub code: DrawingProblemCode,
    pub severity: ProblemSeverity,
    pub item_id: Option<String>,
    pub message: String,
}

impl DrawingProblem {
    pub(crate) fn error(code: DrawingProblemCode, item_id: Option<&str>, message: impl Into<String>) -> Self {
        Self { code, severity: ProblemSeverity::Error, item_id: item_id.map(str::to_owned), message: message.into() }
    }
}

impl DrawingSpec {
    /// Validate author intent against the exact native document revision.
    /// This does not claim that topology references have been geometrically resolved.
    pub fn validate_for_model(&self, model_id: &str, model_revision: u64) -> Vec<DrawingProblem> {
        let mut problems = Vec::new();
        if self.schema_version != DRAWING_SCHEMA_VERSION {
            problems.push(DrawingProblem::error(DrawingProblemCode::UnsupportedSchema, Some(&self.id),
                format!("Drawing schema {} is unsupported; expected {}.", self.schema_version, DRAWING_SCHEMA_VERSION)));
        }
        if self.id.trim().is_empty() || self.model_document_id.trim().is_empty() {
            problems.push(DrawingProblem::error(DrawingProblemCode::EmptyIdentifier, Some(&self.id),
                "Drawing and source model identifiers must not be empty."));
        }
        if self.model_document_id != model_id {
            problems.push(DrawingProblem::error(DrawingProblemCode::WrongModel, Some(&self.id),
                format!("Drawing belongs to model '{}', not '{}'.", self.model_document_id, model_id)));
        }
        if self.model_revision != model_revision {
            problems.push(DrawingProblem::error(DrawingProblemCode::StaleModelRevision, Some(&self.id),
                format!("Drawing targets model revision {}, current revision is {}.", self.model_revision, model_revision)));
        }
        if self.sheet.max_sheets == 0 {
            problems.push(DrawingProblem::error(DrawingProblemCode::InvalidSheetPolicy, Some(&self.id),
                "Maximum sheet count must be at least one."));
        }
        for scale in [self.sheet.preferred_scale, self.sheet.minimum_scale] {
            if scale.validate().is_err() {
                problems.push(DrawingProblem::error(DrawingProblemCode::InvalidScale, Some(&self.id),
                    "Sheet scales must have positive numerator and denominator."));
            }
        }
        if self.sheet.preferred_scale.factor() < self.sheet.minimum_scale.factor() {
            problems.push(DrawingProblem::error(DrawingProblemCode::InvalidSheetPolicy, Some(&self.id),
                "Preferred scale must not be smaller than the minimum permitted scale."));
        }

        let mut ids = BTreeSet::new();
        let mut view_ids = BTreeSet::new();
        for view in &self.views {
            if view.id.trim().is_empty() {
                problems.push(DrawingProblem::error(DrawingProblemCode::EmptyIdentifier, Some(&view.id),
                    "View identifier must not be empty."));
            } else if !ids.insert(view.id.clone()) {
                problems.push(DrawingProblem::error(DrawingProblemCode::DuplicateIdentifier, Some(&view.id),
                    "Drawing item identifiers must be unique."));
            }
            view_ids.insert(view.id.clone());
            if let Some(scale) = view.scale {
                if scale.validate().is_err() {
                    problems.push(DrawingProblem::error(DrawingProblemCode::InvalidScale, Some(&view.id),
                        "View scale numerator and denominator must be positive."));
                }
            }
            match &view.kind {
                ViewKind::Section { origin_mm, normal, label, .. } => {
                    let norm = normal.iter().map(|v| v * v).sum::<f64>().sqrt();
                    if origin_mm.iter().chain(normal.iter()).any(|v| !v.is_finite()) || !norm.is_finite() || norm <= 1.0e-12 || label.trim().is_empty() {
                        problems.push(DrawingProblem::error(DrawingProblemCode::InvalidSectionPlane, Some(&view.id),
                            "Section plane requires finite coordinates, a non-zero normal, and a label."));
                    }
                }
                ViewKind::Detail { label, .. } if label.trim().is_empty() => {
                    problems.push(DrawingProblem::error(DrawingProblemCode::MissingNoteText, Some(&view.id),
                        "Detail view requires a label."));
                }
                _ => {}
            }
        }
        for view in &self.views {
            let parent = match &view.kind {
                ViewKind::Section { parent_view_id, .. } | ViewKind::Detail { parent_view_id, .. } => Some(parent_view_id),
                _ => None,
            };
            if let Some(parent) = parent {
                if !view_ids.contains(parent) || parent == &view.id {
                    problems.push(DrawingProblem::error(DrawingProblemCode::MissingView, Some(&view.id),
                        format!("Parent view '{}' is missing or self-referential.", parent)));
                }
            }
        }
        for dimension in &self.dimensions {
            if dimension.id.trim().is_empty() {
                problems.push(DrawingProblem::error(DrawingProblemCode::EmptyIdentifier, Some(&dimension.id),
                    "Dimension identifier must not be empty."));
            } else if !ids.insert(dimension.id.clone()) {
                problems.push(DrawingProblem::error(DrawingProblemCode::DuplicateIdentifier, Some(&dimension.id),
                    "Drawing item identifiers must be unique."));
            }
            if !view_ids.contains(&dimension.view_id) {
                problems.push(DrawingProblem::error(DrawingProblemCode::MissingView, Some(&dimension.id),
                    format!("Dimension references missing view '{}'.", dimension.view_id)));
            }
            let required = match dimension.kind {
                DimensionKind::Linear | DimensionKind::Angle => 2,
                DimensionKind::Diameter | DimensionKind::Radius | DimensionKind::Coordinate | DimensionKind::HoleCallout => 1,
            };
            if dimension.references.len() < required {
                problems.push(DrawingProblem::error(DrawingProblemCode::InvalidReferenceCount, Some(&dimension.id),
                    format!("{:?} dimension requires at least {} topology reference(s).", dimension.kind, required)));
            }
            if matches!(dimension.kind, DimensionKind::Radius | DimensionKind::Diameter | DimensionKind::HoleCallout)
                && (dimension.references.len() != 1
                    || dimension.references.first().map_or(true, |reference| reference.kind != crate::cad::TopologyReferenceKind::Face)) {
                let label=if dimension.kind==DimensionKind::HoleCallout{"Hole callouts"}else{"Radius/diameter dimensions"};
                problems.push(DrawingProblem::error(DrawingProblemCode::InvalidReferenceCount, Some(&dimension.id),
                    format!("{label} require exactly one persistent OCCT face reference.")));
            }
            if dimension.kind == DimensionKind::Angle {
                let valid_edges = dimension.references.len() == 2
                    && dimension.references.iter().all(|reference|
                        reference.kind == crate::cad::TopologyReferenceKind::Edge)
                    && dimension.references[0] != dimension.references[1]
                    && dimension.references[0].source_feature == dimension.references[1].source_feature;
                if !valid_edges {
                    problems.push(DrawingProblem::error(DrawingProblemCode::InvalidReferenceCount, Some(&dimension.id),
                        "Angle dimensions require exactly two distinct persistent OCCT Edge references; vertex pairs are not angle evidence."));
                }
            }
        }
        for note in &self.notes {
            if note.id.trim().is_empty() {
                problems.push(DrawingProblem::error(DrawingProblemCode::EmptyIdentifier, Some(&note.id),
                    "Note identifier must not be empty."));
            } else if !ids.insert(note.id.clone()) {
                problems.push(DrawingProblem::error(DrawingProblemCode::DuplicateIdentifier, Some(&note.id),
                    "Drawing item identifiers must be unique."));
            }
            if note.text.trim().is_empty() {
                problems.push(DrawingProblem::error(DrawingProblemCode::MissingNoteText, Some(&note.id),
                    "Drawing note text must not be empty."));
            }
            if let Some(view_id) = &note.view_id {
                if !view_ids.contains(view_id) {
                    problems.push(DrawingProblem::error(DrawingProblemCode::MissingView, Some(&note.id),
                        format!("Note references missing view '{}'.", view_id)));
                }
            }
        }
        problems
    }

    /// Validate GD&T intent against this drawing's declared views and the
    /// same revision-bound model identity used for ordinary drawing intent.
    /// This is semantic validation; OCCT must still resolve geometric datum suitability.
    pub fn validate_for_model_with_gdt(
        &self,
        model_id: &str,
        model_revision: u64,
        gdt: &GdtIntent,
    ) -> Vec<DrawingProblem> {
        let mut problems = self.validate_for_model(model_id, model_revision);
        let known_views = self.views.iter().map(|view| view.id.clone()).collect::<BTreeSet<_>>();
        problems.extend(gdt.validate(&known_views).into_iter().map(|problem| {
            DrawingProblem::error(
                DrawingProblemCode::InvalidGdtIntent,
                Some(&problem.item_id),
                problem.message,
            )
        }));
        let mut existing_ids = self.views.iter().map(|item| item.id.as_str())
            .chain(self.dimensions.iter().map(|item| item.id.as_str()))
            .chain(self.notes.iter().map(|item| item.id.as_str()))
            .collect::<BTreeSet<_>>();
        for item_id in gdt.datums.iter().map(|item| item.id.as_str())
            .chain(gdt.frames.iter().map(|item| item.id.as_str())) {
            if !existing_ids.insert(item_id) {
                problems.push(DrawingProblem::error(
                    DrawingProblemCode::DuplicateIdentifier,
                    Some(item_id),
                    "GD&T item identifier conflicts with another drawing item.",
                ));
            }
        }
        problems
    }
}

/// A plan is derived output, never authoring input. Coordinates and resolved values
/// belong here rather than in DrawingSpec.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DrawingPlan {
    pub drawing_id: String,
    pub model_document_id: String,
    pub model_revision: u64,
    pub sheets: Vec<PlannedSheet>,
    pub views: Vec<PlannedView>,
    pub dimensions: Vec<PlannedDimension>,
    pub problems: Vec<DrawingProblem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedSheet {
    pub number: u8,
    pub size: SheetSize,
    pub orientation: SheetOrientation,
    pub width_mm: f64,
    pub height_mm: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedView {
    pub view_id: String,
    pub sheet_number: u8,
    pub center_mm: [f64; 2],
    pub bounds_mm: [f64; 4],
    pub scale: DrawingScale,
    pub basis: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedAngleGeometry {
    /// Arc center in sheet millimeters.
    pub center_mm: [f64; 2],
    /// Counter-clockwise start angle and positive sweep, in radians.
    pub start_angle_rad: f64,
    pub sweep_rad: f64,
    pub radius_mm: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedDimension {
    pub dimension_id: String,
    pub view_id: String,
    pub sheet_number: u8,
    /// Linear/ordinate/radial values are millimeters; Angle values are degrees.
    pub value_mm: f64,
    pub formatted_text: String,
    pub anchor_mm: [f64; 2],
    /// Exact projected witness points in sheet millimeters.
    #[serde(default)]
    pub witness_points_mm: [[f64; 2]; 2],
    /// Present only for Angle dimensions; renderers must use this arc geometry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub angle_geometry: Option<PlannedAngleGeometry>,
    pub kind: DimensionKind,
    pub basis: String,
}

impl DrawingPlan {
    pub fn is_complete(&self) -> bool {
        !self.sheets.is_empty()
            && !self.views.is_empty()
            && self.problems.iter().all(|problem| problem.severity != ProblemSeverity::Error)
            && self.views.iter().all(|view| {
                view.sheet_number > 0
                    && view.center_mm.iter().chain(view.bounds_mm.iter()).all(|v| v.is_finite())
                    && view.bounds_mm[0] <= view.bounds_mm[2]
                    && view.bounds_mm[1] <= view.bounds_mm[3]
                    && view.scale.validate().is_ok()
            })
            && self.dimensions.iter().all(|dimension| {
                dimension.sheet_number > 0
                    && dimension.value_mm.is_finite()
                    && dimension.anchor_mm.iter().chain(dimension.witness_points_mm.iter().flatten()).all(|v| v.is_finite())
                    && !dimension.formatted_text.trim().is_empty()
                    && !dimension.basis.trim().is_empty()
                    && dimension.angle_geometry.as_ref().map_or(
                        dimension.kind != DimensionKind::Angle,
                        |arc| arc.center_mm.iter().all(|v| v.is_finite())
                            && arc.start_angle_rad.is_finite()
                            && arc.sweep_rad.is_finite() && arc.sweep_rad > 0.0
                            && arc.radius_mm.is_finite() && arc.radius_mm > 0.0
                    )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cad::{FeatureId, TopologyReference, TopologyReferenceKind};

    fn valid_spec() -> DrawingSpec {
        DrawingSpec {
            schema_version: DRAWING_SCHEMA_VERSION,
            id: "drawing-001".into(),
            model_document_id: "part-001".into(),
            model_revision: 7,
            standard: DrawingStandard::Iso,
            units: DrawingUnits::Millimeter,
            sheet: SheetPolicy::default(),
            title_block: TitleBlock { drawing_number: "P-001".into(), title: "Mounting plate".into(), ..TitleBlock::default() },
            views: vec![
                ViewIntent { id: "front".into(), kind: ViewKind::Front, scale: None },
                ViewIntent { id: "section-a".into(), kind: ViewKind::Section {
                    parent_view_id: "front".into(), origin_mm: [0.0, 0.0, 0.0], normal: [1.0, 0.0, 0.0], label: "A-A".into()
                }, scale: None },
            ],
            dimensions: vec![DimensionIntent {
                id: "overall-width".into(), view_id: "front".into(), kind: DimensionKind::Linear,
                references: vec![
                    TopologyReference { source_feature: FeatureId::new("pad"), kind: TopologyReferenceKind::Vertex, persistent_name: "v1".into() },
                    TopologyReference { source_feature: FeatureId::new("pad"), kind: TopologyReferenceKind::Vertex, persistent_name: "v2".into() },
                ],
                placement: PlacementPreference::Automatic, prefix: None, suffix: None,
            }],
            notes: vec![DrawingNote { id: "general-note-1".into(), text: "Deburr all edges.".into(), kind: NoteKind::Manufacturing, view_id: None }],
        }
    }

    #[test]
    fn gdt_validation_is_bound_to_declared_drawing_views() {
        let spec = valid_spec();
        let gdt = GdtIntent {
            datums: vec![crate::drawing::gdt::DatumFeatureIntent {
                id: "datum-a".into(),
                label: "A".into(),
                view_id: "front".into(),
                reference: TopologyReference {
                    source_feature: FeatureId::new("pad"),
                    kind: TopologyReferenceKind::Face,
                    persistent_name: "face-1".into(),
                },
            }],
            frames: vec![crate::drawing::gdt::FeatureControlFrameIntent {
                id: "position-1".into(),
                view_id: "missing-view".into(),
                characteristic: crate::drawing::gdt::GdtCharacteristic::Position,
                tolerance: 0.1,
                zone: crate::drawing::gdt::ToleranceZone::Diameter,
                material_condition: None,
                datums: vec![crate::drawing::gdt::DatumReferenceIntent {
                    datum_label: "A".into(),
                    modifier: None,
                }],
                controlled_feature: TopologyReference {
                    source_feature: FeatureId::new("pad"),
                    kind: TopologyReferenceKind::Face,
                    persistent_name: "face-2".into(),
                },
            }],
        };
        let problems = spec.validate_for_model_with_gdt("part-001", 7, &gdt);
        assert!(problems.iter().any(|problem|
            problem.code == DrawingProblemCode::InvalidGdtIntent
                && problem.message.contains("unknown view")
        ));
        let mut conflicting = gdt.clone();
        conflicting.datums[0].id = "front".into();
        assert!(spec.validate_for_model_with_gdt("part-001", 7, &conflicting).iter()
            .any(|problem| problem.code == DrawingProblemCode::DuplicateIdentifier));
        assert!(!spec.validate_for_model("part-001", 7).iter()
            .any(|problem| problem.code == DrawingProblemCode::InvalidGdtIntent));
    }

    #[test]
    fn accepts_revision_bound_native_drawing_intent() {
        let spec = valid_spec();
        assert!(spec.validate_for_model("part-001", 7).is_empty());
        let encoded = serde_json::to_string(&spec).unwrap();
        let decoded: DrawingSpec = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, spec);
    }

    #[test]
    fn rejects_stale_model_revision_and_wrong_model() {
        let problems = valid_spec().validate_for_model("other-part", 8);
        assert!(problems.iter().any(|p| p.code == DrawingProblemCode::WrongModel));
        assert!(problems.iter().any(|p| p.code == DrawingProblemCode::StaleModelRevision));
    }

    #[test]
    fn angle_intent_requires_two_distinct_persistent_edge_references() {
        let mut spec = valid_spec();
        spec.dimensions[0].kind = DimensionKind::Angle;
        spec.dimensions[0].references = vec![
            TopologyReference { source_feature: FeatureId::new("pad"), kind: TopologyReferenceKind::Edge, persistent_name: "edge-a".into() },
            TopologyReference { source_feature: FeatureId::new("pad"), kind: TopologyReferenceKind::Edge, persistent_name: "edge-b".into() },
        ];
        assert!(!spec.validate_for_model("part-001", 7).iter()
            .any(|problem| problem.code == DrawingProblemCode::InvalidReferenceCount));

        spec.dimensions[0].references[1] = spec.dimensions[0].references[0].clone();
        assert!(spec.validate_for_model("part-001", 7).iter()
            .any(|problem| problem.code == DrawingProblemCode::InvalidReferenceCount));

        spec.dimensions[0].references[1] = TopologyReference {
            source_feature: FeatureId::new("other-feature"),
            kind: TopologyReferenceKind::Edge,
            persistent_name: "edge-c".into(),
        };
        assert!(spec.validate_for_model("part-001", 7).iter()
            .any(|problem| problem.code == DrawingProblemCode::InvalidReferenceCount));

        spec.dimensions[0].references[1].persistent_name = "vertex-b".into();
        spec.dimensions[0].references[1].kind = TopologyReferenceKind::Vertex;
        assert!(spec.validate_for_model("part-001", 7).iter()
            .any(|problem| problem.code == DrawingProblemCode::InvalidReferenceCount));
    }

    #[test]
    fn rejects_duplicate_ids_missing_views_and_bad_dimension_references() {
        let mut spec = valid_spec();
        spec.dimensions[0].id = "front".into();
        spec.dimensions[0].view_id = "missing".into();
        spec.dimensions[0].references.truncate(1);
        let problems = spec.validate_for_model("part-001", 7);
        assert!(problems.iter().any(|p| p.code == DrawingProblemCode::DuplicateIdentifier));
        assert!(problems.iter().any(|p| p.code == DrawingProblemCode::MissingView));
        assert!(problems.iter().any(|p| p.code == DrawingProblemCode::InvalidReferenceCount));
    }

    #[test]
    fn rejects_invalid_section_plane_and_sheet_policy() {
        let mut spec = valid_spec();
        spec.sheet.max_sheets = 0;
        if let ViewKind::Section { normal, .. } = &mut spec.views[1].kind { *normal = [0.0; 3]; }
        let problems = spec.validate_for_model("part-001", 7);
        assert!(problems.iter().any(|p| p.code == DrawingProblemCode::InvalidSheetPolicy));
        assert!(problems.iter().any(|p| p.code == DrawingProblemCode::InvalidSectionPlane));
    }
}
