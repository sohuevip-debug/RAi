//! Revision-bound integration of cadrum's native OCCT HLR producer.
//!
//! This deliberately retains exact TopoDS_Edge handles. Converting those
//! handles into serializable Curve2 records is a separate extraction step;
//! no tessellated fallback is used here.
use super::projection::{
    Curve2, CurveRole, CurveVisibility, Point2, Point3, ProjectedCurve,
    ProjectionFrame, ProjectionResult,
};

/// One exact OCCT HLR computation bound to a model revision and drawing view.
pub struct OcctHlrView {
    pub model_document_id: String,
    pub model_revision: u64,
    pub view_id: String,
    pub frame: ProjectionFrame,
    pub tolerance: f64,
    pub result: cadrum::occt::hlr::HlrResult,
}

impl OcctHlrView {
    pub fn compute(
        solid: &cadrum::Solid,
        model_document_id: impl Into<String>,
        model_revision: u64,
        view_id: impl Into<String>,
        frame: ProjectionFrame,
        tolerance: f64,
    ) -> Result<Self, String> {
        frame.validate().map_err(str::to_owned)?;
        if !tolerance.is_finite() || tolerance <= 0.0 {
            return Err("HLR tolerance must be finite and positive".into());
        }
        let result = solid.hidden_line_removal(
            cadrum::DVec3::new(frame.origin.x, frame.origin.y, frame.origin.z),
            cadrum::DVec3::new(frame.direction.x, frame.direction.y, frame.direction.z),
            cadrum::DVec3::new(frame.right.x, frame.right.y, frame.right.z),
            tolerance,
        ).map_err(|e| e.to_string())?;
        Ok(Self {
            model_document_id: model_document_id.into(),
            model_revision,
            view_id: view_id.into(),
            frame,
            tolerance,
            result,
        })
    }

    pub fn is_current(&self, model_document_id: &str, model_revision: u64, view_id: &str) -> bool {
        self.model_document_id == model_document_id
            && self.model_revision == model_revision
            && self.view_id == view_id
    }

    pub fn edge_counts(&self) -> (usize, usize, usize) {
        (
            self.result.visible_edges.len(),
            self.result.hidden_edges.len(),
            self.result.outline_edges.len(),
        )
    }

    /// Convert OCCT's exact HLR edges into the serializable drawing contract.
    ///
    /// Analytic OCCT curves are converted by cadrum to exact B-spline bases;
    /// no point sampling or tessellation is involved. HLR-generated edges do
    /// not currently expose reliable source-topology lineage, so source_edges
    /// remains empty rather than inventing references.
    pub fn to_projection_result(&self) -> Result<ProjectionResult, String> {
        fn append(
            output: &mut Vec<ProjectedCurve>,
            edges: &[cadrum::occt::edge::Edge],
            visibility: CurveVisibility,
            role: CurveRole,
            prefix: &str,
            frame: &ProjectionFrame,
        ) -> Result<(), String> {
            for (index, edge) in edges.iter().enumerate() {
                let basis = edge.nurbs_data().ok_or_else(|| {
                    format!("{prefix} HLR edge {index} has an unsupported OCCT curve type")
                })?;
                if basis.control_points.len() < 2 || basis.knots.len() < 2
                    || basis.knots.len() != basis.multiplicities.len()
                {
                    return Err(format!("{prefix} HLR edge {index} returned an incomplete exact curve basis"));
                }

                let mut poles = basis.control_points.iter().map(|point| {
                    frame.project(Point3 { x: point.x, y: point.y, z: point.z })
                        .map_err(str::to_owned)
                }).collect::<Result<Vec<Point2>, String>>()?;
                let mut weights = basis.weights;
                let mut knots = basis.knots;
                let mut multiplicities = basis.multiplicities;
                let (mut first, mut last) = (basis.first, basis.last);

                // Preserve the topological edge orientation in the serialized
                // basis by reversing its control net and parameter domain.
                if basis.reversed {
                    let domain_sum = knots[0] + knots[knots.len() - 1];
                    poles.reverse();
                    weights.reverse();
                    knots = knots.into_iter().rev().map(|knot| domain_sum - knot).collect();
                    multiplicities.reverse();
                    (first, last) = (domain_sum - last, domain_sum - first);
                }

                let multiplicities = multiplicities.into_iter().map(|value| {
                    u32::try_from(value).map_err(|_| format!("{prefix} HLR edge {index} has invalid knot multiplicity"))
                }).collect::<Result<Vec<_>, _>>()?;

                let geometry = Curve2::Nurbs {
                    degree: basis.degree,
                    rational: !weights.is_empty(),
                    periodic: basis.periodic,
                    first,
                    last,
                    poles,
                    weights,
                    knots,
                    multiplicities,
                };
                geometry.validate().map_err(|error| {
                    format!("{prefix} HLR edge {index} produced invalid exact curve: {error}")
                })?;
                output.push(ProjectedCurve {
                    id: format!("{prefix}-{index:06}"),
                    visibility,
                    role,
                    geometry,
                    source_edges: Vec::new(),
                });
            }
            Ok(())
        }

        let mut curves = Vec::new();
        append(&mut curves, &self.result.visible_edges, CurveVisibility::Visible,
            CurveRole::Unknown, "visible", &self.frame)?;
        append(&mut curves, &self.result.hidden_edges, CurveVisibility::Hidden,
            CurveRole::Unknown, "hidden", &self.frame)?;
        append(&mut curves, &self.result.outline_edges, CurveVisibility::Visible,
            CurveRole::Silhouette, "outline", &self.frame)?;

        let projection = ProjectionResult {
            schema_version: 1,
            model_document_id: self.model_document_id.clone(),
            model_revision: self.model_revision,
            view_id: self.view_id.clone(),
            frame: self.frame,
            tolerance: self.tolerance,
            curves,
        };
        let errors = projection.validate_for_model(
            &self.model_document_id, self.model_revision, &self.view_id,
        );
        if !errors.is_empty() {
            return Err(format!("invalid OCCT projection result: {}", errors.join("; ")));
        }
        Ok(projection)
    }
}
