//! Revision-bound integration of cadrum's native OCCT HLR producer.
//!
//! This deliberately retains exact TopoDS_Edge handles. Converting those
//! handles into serializable Curve2 records is a separate extraction step;
//! no tessellated fallback is used here.
use super::projection::ProjectionFrame;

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
}
