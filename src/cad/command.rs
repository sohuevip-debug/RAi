//! Stable native CAD command boundary shared by UI, AI planning, and future automation.
use super::modeling::{NativeModelingSession, RectExtrudeParameters};
use cadrum::Solid;

/// Serializable-intent-level command payloads; kernel handles never cross this boundary.
#[derive(Debug, Clone, PartialEq)]
pub enum CadCommand {
    CreateRectangularExtrusion { parameters: RectExtrudeParameters },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CommandPreview {
    pub source_revision: u64,
    pub result_revision: u64,
    pub volume_mm3: f64,
    pub bounds: [[f64; 3]; 2],
}

impl CadCommand {
    /// Execute through the native modeling session's existing validation and transaction.
    pub fn execute(&self, session: &mut NativeModelingSession) -> Result<Solid, String> {
        match self {
            Self::CreateRectangularExtrusion { parameters } =>
                session.create_rectangle_extrusion(*parameters),
        }
    }

    /// Execute against an isolated session clone. The live document and undo stack are untouched.
    pub fn preview(&self, session: &NativeModelingSession) -> Result<CommandPreview, String> {
        let source_revision = session.document.revision;
        let mut isolated = session.clone();
        let solid = self.execute(&mut isolated)?;
        if !solid.is_valid() {
            return Err("预览结果不是有效的 OCCT B-Rep 实体。".into());
        }
        let bounds = solid.bounding_box();
        let volume_mm3 = solid.volume();
        if !volume_mm3.is_finite() || volume_mm3 <= 0.0 {
            return Err("预览结果体积无效。".into());
        }
        Ok(CommandPreview {
            source_revision,
            result_revision: isolated.document.revision,
            volume_mm3,
            bounds: [bounds[0].to_array(), bounds[1].to_array()],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_builds_valid_brep_without_mutating_live_document() {
        let mut session = NativeModelingSession::new();
        let before = session.document.clone();
        let command = CadCommand::CreateRectangularExtrusion {
            parameters: RectExtrudeParameters { width: 80.0, height: 55.0, depth: 35.0 },
        };
        let preview = command.preview(&session).unwrap();
        assert_eq!(session.document, before);
        assert_eq!(preview.source_revision, before.revision);
        assert!(preview.result_revision > preview.source_revision);
        assert!((preview.volume_mm3 - 154_000.0).abs() < 1.0e-6);
    }

    #[test]
    fn execute_commits_through_native_transaction_and_can_undo() {
        let mut session = NativeModelingSession::new();
        let command = CadCommand::CreateRectangularExtrusion {
            parameters: RectExtrudeParameters { width: 80.0, height: 55.0, depth: 35.0 },
        };
        let solid = command.execute(&mut session).unwrap();
        assert!(solid.is_valid());
        assert_eq!(session.document.features.len(), 2);
        assert!(session.can_undo());
        assert!(session.undo().unwrap().is_none());
        assert!(session.document.features.is_empty());
    }

    #[test]
    fn preview_rejects_a_document_that_cannot_accept_a_new_body() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        let command = CadCommand::CreateRectangularExtrusion {
            parameters: RectExtrudeParameters { width: 10.0, height: 10.0, depth: 10.0 },
        };
        assert!(command.preview(&session).is_err());
    }
}
