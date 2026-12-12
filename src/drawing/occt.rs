//! Revision-bound integration of cadrum's native OCCT HLR producer.
//!
//! Exact TopoDS_Edge handles are converted into serializable Curve2 records
//! through cadrum's exact OCCT curve-basis extraction; no tessellated fallback
//! is used here.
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

    /// Compute an exact section view with OCCT BRepAlgoAPI_Section.
    /// The section plane normal is the projection direction; resulting edges are
    /// serialized as section-boundary NURBS without tessellating the intersection.
    pub fn compute_section_view(
        solid: &cadrum::Solid,
        model_document_id: impl Into<String>,
        model_revision: u64,
        view_id: impl Into<String>,
        frame: ProjectionFrame,
        tolerance: f64,
    ) -> Result<ProjectionResult, String> {
        frame.validate().map_err(str::to_owned)?;
        if !tolerance.is_finite() || tolerance <= 0.0 {
            return Err("section tolerance must be finite and positive".into());
        }
        let edges = solid.section_by_plane(
            cadrum::DVec3::new(frame.origin.x, frame.origin.y, frame.origin.z),
            cadrum::DVec3::new(frame.direction.x, frame.direction.y, frame.direction.z),
            tolerance,
        ).map_err(|error| error.to_string())?;

        let mut curves = Vec::with_capacity(edges.len());
        for (index, edge) in edges.iter().enumerate() {
            let basis = edge.nurbs_data().ok_or_else(|| {
                format!("section edge {index} has an unsupported OCCT curve type")
            })?;
            let poles = basis.control_points.iter().map(|point| {
                frame.project(Point3 { x: point.x, y: point.y, z: point.z })
                    .map_err(str::to_owned)
            }).collect::<Result<Vec<Point2>, String>>()?;
            let multiplicities = basis.multiplicities.into_iter().map(|value| {
                u32::try_from(value).map_err(|_| format!("section edge {index} has invalid knot multiplicity"))
            }).collect::<Result<Vec<_>, _>>()?;
            let geometry = Curve2::Nurbs {
                degree: basis.degree,
                rational: !basis.weights.is_empty(),
                periodic: basis.periodic,
                reversed: basis.reversed,
                first: basis.first,
                last: basis.last,
                poles,
                weights: basis.weights,
                knots: basis.knots,
                multiplicities,
            };
            geometry.validate().map_err(|error| {
                format!("section edge {index} produced invalid exact curve: {error}")
            })?;
            curves.push(ProjectedCurve {
                id: format!("section-{index:06}"),
                visibility: CurveVisibility::Section,
                role: CurveRole::SectionBoundary,
                geometry,
                source_edges: Vec::new(),
            });
        }
        let projection = ProjectionResult {
            schema_version: 1,
            model_document_id: model_document_id.into(),
            model_revision,
            view_id: view_id.into(),
            frame,
            tolerance,
            curves,
        };
        let errors = projection.validate_for_model(
            &projection.model_document_id, projection.model_revision, &projection.view_id,
        );
        if !errors.is_empty() {
            return Err(format!("invalid OCCT section projection: {}", errors.join("; ")));
        }
        Ok(projection)
    }

    /// Generate the six standard orthographic/isometric drawing views in one call.
    /// Each view is computed by OCCT HLR independently and returned as an exact,
    /// revision-bound ProjectionResult. The origin is shared by all view frames.
    pub fn compute_standard_views(
        solid: &cadrum::Solid,
        model_document_id: impl Into<String>,
        model_revision: u64,
        origin: Point3,
        tolerance: f64,
    ) -> Result<Vec<ProjectionResult>, String> {
        let model_document_id = model_document_id.into();
        let root_three = 3.0_f64.sqrt();
        let inv_sqrt_two = std::f64::consts::FRAC_1_SQRT_2;
        let direction = Point3 { x: 1.0 / root_three, y: 1.0 / root_three, z: 1.0 / root_three };
        let right = Point3 { x: inv_sqrt_two, y: -inv_sqrt_two, z: 0.0 };
        let up = Point3 {
            x: direction.y * right.z - direction.z * right.y,
            y: direction.z * right.x - direction.x * right.z,
            z: direction.x * right.y - direction.y * right.x,
        };
        let views = [
            ("front", Point3 { x: 1.0, y: 0.0, z: 0.0 }, Point3 { x: 0.0, y: 1.0, z: 0.0 }, Point3 { x: 0.0, y: 0.0, z: 1.0 }),
            ("top", Point3 { x: 1.0, y: 0.0, z: 0.0 }, Point3 { x: 0.0, y: 0.0, z: -1.0 }, Point3 { x: 0.0, y: 1.0, z: 0.0 }),
            ("right", Point3 { x: 0.0, y: 1.0, z: 0.0 }, Point3 { x: 0.0, y: 0.0, z: 1.0 }, Point3 { x: 1.0, y: 0.0, z: 0.0 }),
            ("left", Point3 { x: 0.0, y: -1.0, z: 0.0 }, Point3 { x: 0.0, y: 0.0, z: 1.0 }, Point3 { x: -1.0, y: 0.0, z: 0.0 }),
            ("bottom", Point3 { x: 1.0, y: 0.0, z: 0.0 }, Point3 { x: 0.0, y: -1.0, z: 0.0 }, Point3 { x: 0.0, y: 0.0, z: -1.0 }),
            ("isometric", right, up, direction),
        ];

        let mut output = Vec::with_capacity(views.len());
        for (view_id, right, up, direction) in views {
            let frame = ProjectionFrame { origin, right, up, direction };
            let view = Self::compute(
                solid, model_document_id.clone(), model_revision, view_id, frame, tolerance,
            )?;
            output.push(view.to_projection_result()?);
        }
        Ok(output)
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

                let poles = basis.control_points.iter().map(|point| {
                    frame.project(Point3 { x: point.x, y: point.y, z: point.z })
                        .map_err(str::to_owned)
                }).collect::<Result<Vec<Point2>, String>>()?;
                let weights = basis.weights;
                let knots = basis.knots;
                let multiplicities = basis.multiplicities;
                let (first, last) = (basis.first, basis.last);
                let reversed = basis.reversed;

                let multiplicities = multiplicities.into_iter().map(|value| {
                    u32::try_from(value).map_err(|_| format!("{prefix} HLR edge {index} has invalid knot multiplicity"))
                }).collect::<Result<Vec<_>, _>>()?;

                let geometry = Curve2::Nurbs {
                    degree: basis.degree,
                    rational: !weights.is_empty(),
                    periodic: basis.periodic,
                    reversed,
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


#[cfg(test)]
mod tests {
    use super::*;
    use super::super::projection::{Curve2, Point3};

    #[test]
    fn standard_view_batch_produces_six_revision_bound_views() {
        let solid = cadrum::Solid::cube(cadrum::DVec3::ZERO, cadrum::DVec3::splat(10.0));
        let views = OcctHlrView::compute_standard_views(
            &solid, "model-a", 9,
            Point3 { x: 0.0, y: 0.0, z: 0.0 }, 1.0e-6,
        ).expect("all six standard OCCT views should compute");
        assert_eq!(views.len(), 6);
        let ids = views.iter().map(|view| view.view_id.as_str()).collect::<Vec<_>>();
        assert_eq!(ids, vec!["front", "top", "right", "left", "bottom", "isometric"]);
        assert!(views.iter().all(|view| {
            view.model_document_id == "model-a"
                && view.model_revision == 9
                && view.validate_for_model("model-a", 9, &view.view_id).is_empty()
        }));
    }

    #[test]
    fn exact_occt_section_transfers_to_section_projection() {
        let solid = cadrum::Solid::cube(cadrum::DVec3::ZERO, cadrum::DVec3::splat(10.0));
        let frame = ProjectionFrame {
            origin: Point3 { x: 0.0, y: 0.0, z: 5.0 },
            right: Point3 { x: 1.0, y: 0.0, z: 0.0 },
            up: Point3 { x: 0.0, y: 1.0, z: 0.0 },
            direction: Point3 { x: 0.0, y: 0.0, z: 1.0 },
        };
        let projection = OcctHlrView::compute_section_view(
            &solid, "model-a", 8, "section-a", frame, 1.0e-7,
        ).expect("exact section should serialize");
        assert_eq!(projection.curves.len(), 4);
        assert!(projection.curves.iter().all(|curve| {
            curve.visibility == CurveVisibility::Section
                && curve.role == CurveRole::SectionBoundary
                && matches!(&curve.geometry, Curve2::Nurbs { .. })
        }));
        assert!(projection.validate_for_model("model-a", 8, "section-a").is_empty());
    }

    #[test]
    fn exact_hlr_edges_transfer_to_revision_bound_projection() {
        let solid = cadrum::Solid::cube(cadrum::DVec3::ZERO, cadrum::DVec3::splat(10.0));
        let frame = ProjectionFrame {
            origin: Point3 { x: 0.0, y: 0.0, z: 0.0 },
            right: Point3 { x: 1.0, y: 0.0, z: 0.0 },
            up: Point3 { x: 0.0, y: 1.0, z: 0.0 },
            direction: Point3 { x: 0.0, y: 0.0, z: 1.0 },
        };
        let view = OcctHlrView::compute(
            &solid, "model-a", 7, "front", frame, 1.0e-6,
        ).expect("OCCT HLR should succeed");
        let projection = view.to_projection_result()
            .expect("exact HLR edges should serialize without tessellation");

        assert!(!projection.curves.is_empty());
        assert!(projection.curves.iter().all(|curve| {
            matches!(&curve.geometry, Curve2::Nurbs { .. })
        }));
        assert!(projection.validate_for_model("model-a", 7, "front").is_empty());
        assert!(!projection.validate_for_model("model-a", 8, "front").is_empty());
    }
}
