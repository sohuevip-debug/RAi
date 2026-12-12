//! Deterministic sheet layout from exact OCCT projection results.
//!
//! This stage places already-computed views; it never approximates or regenerates
//! model geometry. NURBS control hulls provide conservative extents.
use super::{
    DrawingPlan, DrawingProblem, DrawingProblemCode, DrawingSpec, PlannedSheet,
    PlannedView, ProblemSeverity, SheetOrientation, SheetSize,
};
use super::projection::{Curve2, ProjectionResult};
use std::collections::BTreeMap;

const MARGIN_MM: f64 = 10.0;
const FRAME_INSET_MM: f64 = 10.0;
const GAP_MM: f64 = 12.0;
const TITLE_BLOCK_RESERVE_MM: f64 = 32.0;
const VIEWS_PER_SHEET: usize = 6;

#[derive(Clone, Copy)]
struct Bounds { min_x: f64, min_y: f64, max_x: f64, max_y: f64 }

impl Bounds {
    fn width(self) -> f64 { (self.max_x - self.min_x).max(1.0e-9) }
    fn height(self) -> f64 { (self.max_y - self.min_y).max(1.0e-9) }
    fn center(self) -> [f64; 2] { [(self.min_x + self.max_x) * 0.5, (self.min_y + self.max_y) * 0.5] }
}

fn sheet_dimensions(size: SheetSize) -> (f64, f64) {
    match size {
        SheetSize::A4 => (297.0, 210.0),
        SheetSize::A3 => (420.0, 297.0),
        SheetSize::A2 => (594.0, 420.0),
        SheetSize::A1 => (841.0, 594.0),
        SheetSize::A0 => (1189.0, 841.0),
    }
}

fn projection_bounds(projection: &ProjectionResult) -> Option<Bounds> {
    let mut bounds = Bounds {
        min_x: f64::INFINITY, min_y: f64::INFINITY,
        max_x: f64::NEG_INFINITY, max_y: f64::NEG_INFINITY,
    };
    let mut include = |x: f64, y: f64| {
        bounds.min_x = bounds.min_x.min(x);
        bounds.min_y = bounds.min_y.min(y);
        bounds.max_x = bounds.max_x.max(x);
        bounds.max_y = bounds.max_y.max(y);
    };
    for curve in &projection.curves {
        match &curve.geometry {
            Curve2::Line { start, end } => {
                include(start.x, start.y); include(end.x, end.y);
            }
            Curve2::Circle { center, radius } | Curve2::CircularArc { center, radius, .. } => {
                include(center.x - radius, center.y - radius);
                include(center.x + radius, center.y + radius);
            }
            Curve2::Ellipse { center, major_axis, major_radius, minor_radius } => {
                let ux = major_axis.x * major_radius;
                let uy = major_axis.y * major_radius;
                let vx = -major_axis.y * minor_radius;
                let vy = major_axis.x * minor_radius;
                let rx = (ux * ux + vx * vx).sqrt();
                let ry = (uy * uy + vy * vy).sqrt();
                include(center.x - rx, center.y - ry);
                include(center.x + rx, center.y + ry);
            }
            Curve2::Nurbs { poles, .. } => {
                // Positive rational weights keep the curve inside its control hull.
                for pole in poles { include(pole.x, pole.y); }
            }
        }
    }
    if bounds.min_x.is_finite() && bounds.min_y.is_finite()
        && bounds.max_x.is_finite() && bounds.max_y.is_finite() {
        Some(bounds)
    } else { None }
}

fn problem(code: DrawingProblemCode, item: Option<&str>, message: String) -> DrawingProblem {
    DrawingProblem { code, severity: ProblemSeverity::Error, item_id: item.map(str::to_owned), message }
}

/// Build a revision-bound, multi-sheet layout from exact projection results.
///
/// Each sheet accommodates up to six views in a 3×2 arrangement. The planner
/// computes conservative curve bounds, chooses a rational drawing scale, and
/// reports any view that cannot fit without violating the configured minimum.
pub fn plan_projection_layout(
    spec: &DrawingSpec,
    projections: &[ProjectionResult],
) -> DrawingPlan {
    let mut problems = spec.validate_for_model(&spec.model_document_id, spec.model_revision);
    for dimension in &spec.dimensions {
        problems.push(problem(DrawingProblemCode::UnresolvedTopologyReference, Some(&dimension.id),
            "Dimension intent requires persistent topology resolution against the live OCCT model; no value was guessed.".into()));
    }
    let mut by_view = BTreeMap::new();
    for projection in projections {
        if projection.model_document_id != spec.model_document_id
            || projection.model_revision != spec.model_revision {
            problems.push(problem(DrawingProblemCode::StaleModelRevision, Some(&projection.view_id),
                "Projection does not belong to the drawing's source model revision.".into()));
            continue;
        }
        if !spec.views.iter().any(|view| view.id == projection.view_id) {
            problems.push(problem(DrawingProblemCode::MissingView, Some(&projection.view_id),
                "Projection has no matching view intent in the drawing specification.".into()));
            continue;
        }
        let errors = projection.validate_for_model(
            &spec.model_document_id, spec.model_revision, &projection.view_id,
        );
        if !errors.is_empty() {
            problems.push(problem(DrawingProblemCode::UnsupportedProjection, Some(&projection.view_id), errors.join("; ")));
            continue;
        }
        if by_view.insert(projection.view_id.as_str(), projection).is_some() {
            problems.push(problem(DrawingProblemCode::DuplicateIdentifier, Some(&projection.view_id),
                "More than one projection was supplied for this view.".into()));
        }
    }

    let (mut sheet_width, mut sheet_height) = sheet_dimensions(spec.sheet.preferred_size);
    if spec.sheet.orientation == SheetOrientation::Portrait {
        std::mem::swap(&mut sheet_width, &mut sheet_height);
    }
    let usable_width = sheet_width - 2.0 * (MARGIN_MM + FRAME_INSET_MM);
    let usable_height = sheet_height - 2.0 * (MARGIN_MM + FRAME_INSET_MM) - TITLE_BLOCK_RESERVE_MM;
    let cell_width = (usable_width - 2.0 * GAP_MM) / 3.0;
    let cell_height = (usable_height - GAP_MM) / 2.0;
    let mut sheets = Vec::new();
    let mut planned_views = Vec::new();
    let capacity = spec.sheet.max_sheets as usize * VIEWS_PER_SHEET;
    if spec.views.len() > capacity {
        problems.push(problem(DrawingProblemCode::LayoutOverflow, Some(&spec.id),
            format!("{} requested views exceed the configured capacity of {} sheets ({} views).",
                spec.views.len(), spec.sheet.max_sheets, capacity)));
    }

    for (index, intent) in spec.views.iter().enumerate() {
        let Some(projection) = by_view.get(intent.id.as_str()) else {
            problems.push(problem(DrawingProblemCode::MissingView, Some(&intent.id),
                "No exact projection result was supplied for this drawing view.".into()));
            continue;
        };
        let Some(bounds) = projection_bounds(projection) else {
            problems.push(problem(DrawingProblemCode::UnsupportedProjection, Some(&intent.id),
                "Projection contains no finite drawable geometry; automatic placement is unavailable.".into()));
            continue;
        };

        let sheet_index = index / VIEWS_PER_SHEET;
        let slot = index % VIEWS_PER_SHEET;
        if sheet_index >= spec.sheet.max_sheets as usize {
            problems.push(problem(DrawingProblemCode::LayoutOverflow, Some(&intent.id),
                format!("View exceeds configured maximum of {} sheets.", spec.sheet.max_sheets)));
            continue;
        }
        let sheet_number = (sheet_index + 1) as u8;
        if sheets.len() <= sheet_index {
            sheets.push(PlannedSheet {
                number: sheet_number,
                size: spec.sheet.preferred_size,
                orientation: spec.sheet.orientation,
                width_mm: sheet_width,
                height_mm: sheet_height,
            });
        }

        let col = slot % 3;
        let row = slot / 3;
        let available_scale = (cell_width / bounds.width()).min(cell_height / bounds.height());
        let requested = intent.scale.map(|scale| scale.factor()).unwrap_or(spec.sheet.preferred_scale.factor());
        let scale = requested.min(available_scale);
        if !scale.is_finite() || scale <= 0.0 || scale + 1.0e-9 < spec.sheet.minimum_scale.factor() {
            problems.push(problem(DrawingProblemCode::LayoutOverflow, Some(&intent.id),
                format!("View cannot fit on the selected sheet at or above the minimum scale 1:{:.0}.",
                    1.0 / spec.sheet.minimum_scale.factor())));
            continue;
        }
        // Store a standards-friendly rational scale, rounding down so it never overflows.
        let rational = if scale >= 1.0 {
            let numerator = scale.floor().max(1.0) as u32;
            super::DrawingScale { numerator, denominator: 1 }
        } else {
            let denominator = (1.0 / scale).ceil().max(1.0) as u32;
            super::DrawingScale { numerator: 1, denominator }
        };
        let factor = rational.factor();
        let width = bounds.width() * factor;
        let height = bounds.height() * factor;
        let cell_x = MARGIN_MM + FRAME_INSET_MM + col as f64 * (cell_width + GAP_MM);
        let cell_y = MARGIN_MM + FRAME_INSET_MM + TITLE_BLOCK_RESERVE_MM
            + (1 - row) as f64 * (cell_height + GAP_MM);
        let center = [cell_x + cell_width * 0.5, cell_y + cell_height * 0.5];
        let placed = [center[0] - width * 0.5, center[1] - height * 0.5,
            center[0] + width * 0.5, center[1] + height * 0.5];
        planned_views.push(PlannedView {
            view_id: intent.id.clone(),
            sheet_number,
            center_mm: center,
            bounds_mm: placed,
            scale: rational,
            basis: format!("OCCT exact projection; conservative control-hull bounds; source revision {}",
                spec.model_revision),
        });
    }

    if sheets.is_empty() && !spec.views.is_empty() {
        problems.push(problem(DrawingProblemCode::LayoutOverflow, Some(&spec.id),
            "No drawing views could be placed on any sheet.".into()));
    }
    DrawingPlan {
        drawing_id: spec.id.clone(),
        model_document_id: spec.model_document_id.clone(),
        model_revision: spec.model_revision,
        sheets,
        views: planned_views,
        dimensions: Vec::new(),
        problems,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{DrawingScale, DrawingStandard, DrawingUnits, SheetPolicy, TitleBlock, ViewIntent, ViewKind};
    use super::super::projection::{CurveRole, CurveVisibility, Point2, Point3, ProjectedCurve, ProjectionFrame};

    fn fixture() -> (DrawingSpec, Vec<ProjectionResult>) {
        let spec = DrawingSpec {
            schema_version: 1, id: "drawing-1".into(), model_document_id: "part-1".into(),
            model_revision: 4, standard: DrawingStandard::Iso, units: DrawingUnits::Millimeter,
            sheet: SheetPolicy::default(), title_block: TitleBlock::default(),
            views: ["front", "top", "right", "left", "bottom", "isometric"].iter().map(|id|
                ViewIntent { id: (*id).into(), kind: ViewKind::Front, scale: None }).collect(),
            dimensions: Vec::new(), notes: Vec::new(),
        };
        let projections = spec.views.iter().map(|view| ProjectionResult {
            schema_version: 1, model_document_id: "part-1".into(), model_revision: 4,
            view_id: view.id.clone(),
            frame: ProjectionFrame {
                origin: Point3 { x: 0.0, y: 0.0, z: 0.0 },
                right: Point3 { x: 1.0, y: 0.0, z: 0.0 },
                up: Point3 { x: 0.0, y: 1.0, z: 0.0 },
                direction: Point3 { x: 0.0, y: 0.0, z: 1.0 },
            },
            tolerance: 1.0e-6,
            curves: vec![ProjectedCurve {
                id: format!("{}-edge", view.id), visibility: CurveVisibility::Visible,
                role: CurveRole::SharpEdge,
                geometry: Curve2::Line {
                    start: Point2 { x: -50.0, y: -25.0 },
                    end: Point2 { x: 50.0, y: 25.0 },
                },
                source_edges: Vec::new(),
            }],
        }).collect();
        (spec, projections)
    }

    #[test]
    fn lays_out_six_exact_views_on_one_sheet() {
        let (spec, projections) = fixture();
        let plan = plan_projection_layout(&spec, &projections);
        assert!(plan.is_complete(), "{:?}", plan.problems);
        assert_eq!(plan.sheets.len(), 1);
        assert_eq!(plan.views.len(), 6);
        assert!(plan.views.iter().all(|view| view.sheet_number == 1 && view.scale.validate().is_ok()));
        assert!(plan.views.iter().all(|view|
            view.bounds_mm[0] >= 20.0 && view.bounds_mm[1] >= 52.0
                && view.bounds_mm[2] <= 400.0 && view.bounds_mm[3] <= 277.0));
        for (i, a) in plan.views.iter().enumerate() {
            for b in plan.views.iter().skip(i + 1) {
                assert!(a.bounds_mm[2] <= b.bounds_mm[0] || b.bounds_mm[2] <= a.bounds_mm[0]
                    || a.bounds_mm[3] <= b.bounds_mm[1] || b.bounds_mm[3] <= a.bounds_mm[1]);
            }
        }
    }

    #[test]
    fn rejects_stale_and_missing_projection_results() {
        let (spec, mut projections) = fixture();
        projections[0].model_revision = 3;
        projections.pop();
        let plan = plan_projection_layout(&spec, &projections);
        assert!(!plan.is_complete());
        assert!(plan.problems.iter().any(|p| p.code == DrawingProblemCode::StaleModelRevision));
        assert!(plan.problems.iter().any(|p| p.code == DrawingProblemCode::MissingView));
    }

    #[test]
    fn respects_maximum_sheet_count() {
        let (mut spec, projections) = fixture();
        spec.views.extend((0..7).map(|i| ViewIntent {
            id: format!("extra-{i}"), kind: ViewKind::Front, scale: Some(DrawingScale { numerator: 1, denominator: 1 }),
        }));
        spec.sheet.max_sheets = 1;
        let plan = plan_projection_layout(&spec, &projections);
        assert!(plan.problems.iter().any(|p| p.code == DrawingProblemCode::LayoutOverflow));
    }
}
