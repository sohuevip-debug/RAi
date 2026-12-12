//! Stable native CAD command boundary shared by UI, AI planning, and automation.
//!
//! Plans are data-only: no OCCT handles, closures, or viewport state are stored.
//! A plan preview runs against a cloned session; applying it replays the exact
//! reviewed command list on another clone and swaps the session only on success.
use super::{
    feature::{AxisReference, BooleanOperation, FeatureDefinition, FeatureId, TopologyReference},
    modeling::{NativeModelingSession, RectExtrudeParameters},
    sketch::SketchDefinition,
};
use cadrum::Solid;

#[derive(Debug, Clone, PartialEq)]
pub enum CadCommand {
    CreateRectangularExtrusion { parameters: RectExtrudeParameters },
    CreateSketchExtrusion { sketch: SketchDefinition, depth_mm: f64 },
    CreateRevolve { sketch: SketchDefinition, axis: AxisReference, angle_degrees: f64 },
    CreateRevolveOnSketchAxis { sketch: SketchDefinition, axis_origin_local: [f64; 2], axis_direction_local: [f64; 2], angle_degrees: f64 },
    CreatePocket { sketch: SketchDefinition, depth_mm: f64 },
    CreateThroughAllPocket { sketch: SketchDefinition },
    CreatePocketUpToFace { sketch: SketchDefinition, face: TopologyReference },
    CreateLinearPocketPattern { sketch: SketchDefinition, depth_mm: f64, count: u32, spacing_mm: f64, direction: [f64; 2] },
    CreateCircularPocketPattern { sketch: SketchDefinition, depth_mm: f64, count: u32, center: [f64; 2] },
    CreateFillet { edges: Vec<TopologyReference>, radius_mm: f64 },
    CreateChamfer { edges: Vec<TopologyReference>, distance_mm: f64 },
    CreateShell { faces: Vec<TopologyReference>, thickness_mm: f64 },
    EditShellThickness { feature_id: FeatureId, thickness_mm: f64 },
    EditPocket { feature_id: FeatureId, sketch: SketchDefinition, depth_mm: f64, extent: super::feature::PocketExtent },
    EditPocketUpToFace { feature_id: FeatureId, sketch: SketchDefinition, face: TopologyReference },
    CreateBooleanFromSketch { tool_sketch: SketchDefinition, tool_depth_mm: f64, operation: BooleanOperation },
    CreateSweep { profile: SketchDefinition, path: SketchDefinition },
    CreateLoft { sections: Vec<SketchDefinition>, offsets: Vec<[f64; 3]>, ruled: bool },
    EditFeatureDefinition { feature_id: FeatureId, definition: FeatureDefinition },
    EditFeatureDefinitions { changes: Vec<(FeatureId, FeatureDefinition)> },
    RenameFeature { feature_id: FeatureId, name: String },
}

impl CadCommand {
    pub fn label(&self) -> &'static str {
        match self {
            Self::CreateRectangularExtrusion { .. } => "矩形拉伸",
            Self::CreateSketchExtrusion { .. } => "轮廓拉伸",
            Self::CreateRevolve { .. } | Self::CreateRevolveOnSketchAxis { .. } => "旋转",
            Self::CreatePocket { .. } => "Pocket 切除",
            Self::CreateThroughAllPocket { .. } => "贯穿 Pocket",
            Self::CreatePocketUpToFace { .. } => "面终止 Pocket",
            Self::CreateLinearPocketPattern { .. } => "线性 Pocket 阵列",
            Self::CreateCircularPocketPattern { .. } => "圆周 Pocket 阵列",
            Self::CreateFillet { .. } => "圆角",
            Self::CreateChamfer { .. } => "倒角",
            Self::CreateShell { .. } => "抽壳",
            Self::EditShellThickness { .. } => "编辑抽壳壁厚",
            Self::EditPocket { .. } => "编辑 Pocket",
            Self::EditPocketUpToFace { .. } => "编辑 Pocket 终止面",
            Self::CreateBooleanFromSketch { .. } => "布尔运算",
            Self::CreateSweep { .. } => "扫掠",
            Self::CreateLoft { .. } => "放样",
            Self::EditFeatureDefinition { .. } | Self::EditFeatureDefinitions { .. } => "编辑原生特征",
            Self::RenameFeature { .. } => "重命名特征",
        }
    }

    /// Execute through the native modeling session's existing validation and transaction.
    pub fn execute(&self, session: &mut NativeModelingSession) -> Result<Solid, String> {
        match self {
            Self::CreateRectangularExtrusion { parameters } =>
                session.create_rectangle_extrusion(*parameters),
            Self::CreateSketchExtrusion { sketch, depth_mm } =>
                session.create_sketch_extrusion(sketch.clone(), *depth_mm),
            Self::CreateRevolve { sketch, axis, angle_degrees } =>
                session.create_revolve(sketch.clone(), axis.clone(), *angle_degrees),
            Self::CreateRevolveOnSketchAxis { sketch, axis_origin_local, axis_direction_local, angle_degrees } =>
                session.create_revolve_on_sketch_axis(sketch.clone(), *axis_origin_local, *axis_direction_local, *angle_degrees),
            Self::CreatePocket { sketch, depth_mm } =>
                session.create_pocket(sketch.clone(), *depth_mm),
            Self::CreateThroughAllPocket { sketch } =>
                session.create_through_all_pocket(sketch.clone()),
            Self::CreatePocketUpToFace { sketch, face } =>
                session.create_pocket_with_termination_face(sketch.clone(), face.clone()),
            Self::CreateLinearPocketPattern { sketch, depth_mm, count, spacing_mm, direction } =>
                session.create_linear_pocket_pattern(sketch.clone(), *depth_mm, *count, *spacing_mm, *direction),
            Self::CreateCircularPocketPattern { sketch, depth_mm, count, center } =>
                session.create_circular_pocket_pattern(sketch.clone(), *depth_mm, *count, *center),
            Self::CreateFillet { edges, radius_mm } =>
                session.create_fillet_from_references(edges, *radius_mm),
            Self::CreateChamfer { edges, distance_mm } =>
                session.create_chamfer_from_references(edges, *distance_mm),
            Self::CreateShell { faces, thickness_mm } => session.create_shell_from_references(faces, *thickness_mm),
            Self::EditShellThickness { feature_id, thickness_mm } => session.edit_shell_thickness(feature_id, *thickness_mm),
            Self::EditPocket { feature_id, sketch, depth_mm, extent } => session.edit_pocket_feature_with_extent(feature_id, sketch.clone(), *depth_mm, *extent),
            Self::EditPocketUpToFace { feature_id, sketch, face } => session.edit_pocket_termination_face(feature_id, sketch.clone(), face.clone()),
            Self::CreateBooleanFromSketch { tool_sketch, tool_depth_mm, operation } =>
                session.create_boolean_from_sketch(tool_sketch.clone(), *tool_depth_mm, *operation),
            Self::CreateSweep { profile, path } =>
                session.create_sweep(profile.clone(), path.clone()),
            Self::CreateLoft { sections, offsets, ruled } =>
                session.create_loft(sections.clone(), offsets.clone(), *ruled),
            Self::EditFeatureDefinition { feature_id, definition } =>
                session.edit_feature_definition(feature_id, definition.clone()),
            Self::EditFeatureDefinitions { changes } =>
                session.edit_feature_definitions(changes.clone()),
            Self::RenameFeature { feature_id, name } => {
                session.rename_feature(feature_id, name)?;
                session.current_solid()
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CommandPreview {
    pub source_revision: u64,
    pub result_revision: u64,
    pub volume_mm3: f64,
    pub bounds: [[f64; 3]; 2],
}

impl CommandPreview {
    fn capture(source_revision: u64, result_revision: u64, solid: &Solid) -> Result<Self, String> {
        if !solid.is_valid() {
            return Err("预览结果不是有效的 OCCT B-Rep 实体。".into());
        }
        let bounds = solid.bounding_box();
        let volume_mm3 = solid.volume();
        if !volume_mm3.is_finite() || volume_mm3 <= 0.0 {
            return Err("预览结果体积无效。".into());
        }
        Ok(Self {
            source_revision,
            result_revision,
            volume_mm3,
            bounds: [bounds[0].to_array(), bounds[1].to_array()],
        })
    }
}

impl CadCommand {
    /// Execute against an isolated session clone. The live document and undo stack are untouched.
    pub fn preview(&self, session: &NativeModelingSession) -> Result<CommandPreview, String> {
        let source_revision = session.document.revision;
        let mut isolated = session.clone();
        let solid = self.execute(&mut isolated)?;
        CommandPreview::capture(source_revision, isolated.document.revision, &solid)
    }
}

/// Ordered, deterministic sequence of native modeling commands.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CadPlan {
    pub commands: Vec<CadCommand>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CommandStepPreview {
    pub index: usize,
    pub label: &'static str,
    pub revision: u64,
    pub volume_mm3: f64,
    pub bounds: [[f64; 3]; 2],
}

#[derive(Debug, Clone, PartialEq)]
pub struct CadPlanPreview {
    pub source_revision: u64,
    pub result_revision: u64,
    pub commands: Vec<CadCommand>,
    pub steps: Vec<CommandStepPreview>,
}

impl CadPlan {
    pub fn new(commands: Vec<CadCommand>) -> Result<Self, String> {
        if commands.is_empty() {
            return Err("建模计划不能为空。".into());
        }
        Ok(Self { commands })
    }

    /// Run every step on an isolated clone and retain per-step geometry metrics.
    /// The first failed step aborts the preview; the caller's session is untouched.
    pub fn preview(&self, session: &NativeModelingSession) -> Result<CadPlanPreview, String> {
        if self.commands.is_empty() {
            return Err("建模计划不能为空。".into());
        }
        let source_revision = session.document.revision;
        let mut isolated = session.clone();
        let mut steps = Vec::with_capacity(self.commands.len());
        for (index, command) in self.commands.iter().enumerate() {
            let solid = command.execute(&mut isolated)
                .map_err(|error| format!("第 {} 步（{}）预览失败：{}", index + 1, command.label(), error))?;
            let snapshot = CommandPreview::capture(
                source_revision,
                isolated.document.revision,
                &solid,
            ).map_err(|error| format!("第 {} 步（{}）：{}", index + 1, command.label(), error))?;
            steps.push(CommandStepPreview {
                index: index + 1,
                label: command.label(),
                revision: snapshot.result_revision,
                volume_mm3: snapshot.volume_mm3,
                bounds: snapshot.bounds,
            });
        }
        Ok(CadPlanPreview {
            source_revision,
            result_revision: isolated.document.revision,
            commands: self.commands.clone(),
            steps,
        })
    }

    /// Apply only the exact plan that was previewed, and only to the same source revision.
    ///
    /// Commands execute on a private clone first. If any step fails, the original
    /// document and its undo/redo history remain unchanged. Successful steps retain
    /// the native session's ordinary per-feature undo entries.
    pub fn apply_preview(
        &self,
        session: &mut NativeModelingSession,
        preview: &CadPlanPreview,
    ) -> Result<Solid, String> {
        if preview.commands != self.commands {
            return Err("预览计划与当前计划不一致，请重新预览。".into());
        }
        if preview.source_revision != session.document.revision {
            return Err("文档在预览后已发生变化，请重新生成预览。".into());
        }
        if self.commands.is_empty() {
            return Err("建模计划不能为空。".into());
        }
        if preview.steps.len() != self.commands.len() {
            return Err("预览步骤数量与当前建模计划不一致，请重新预览。".into());
        }
        let mut isolated = session.clone();
        let mut final_solid = None;
        for (index, command) in self.commands.iter().enumerate() {
            let solid = command.execute(&mut isolated)
                .map_err(|error| format!("第 {} 步（{}）执行失败，未提交任何步骤：{}", index + 1, command.label(), error))?;
            let actual = CommandPreview::capture(
                preview.source_revision, isolated.document.revision, &solid,
            ).map_err(|error| format!("第 {} 步（{}）结果无效，未提交任何步骤：{}", index + 1, command.label(), error))?;
            let expected = &preview.steps[index];
            let volume_tolerance = actual.volume_mm3.abs().max(expected.volume_mm3.abs()).max(1.0) * 1.0e-9;
            let bounds_match = actual.bounds.iter().flatten().zip(expected.bounds.iter().flatten())
                .all(|(a, b)| (a - b).abs() <= 1.0e-8);
            if expected.index != index + 1
                || expected.label != command.label()
                || expected.revision != actual.result_revision
                || !expected.volume_mm3.is_finite()
                || (actual.volume_mm3 - expected.volume_mm3).abs() > volume_tolerance
                || !bounds_match
            {
                return Err(format!(
                    "第 {} 步的预览结果与重新执行结果不一致，未提交任何步骤，请重新预览。",
                    index + 1
                ));
            }
            final_solid = Some(solid);
        }
        if preview.result_revision != isolated.document.revision {
            return Err("预览最终版本与重新执行结果不一致，未提交任何步骤，请重新预览。".into());
        }
        let solid = final_solid.ok_or("建模计划没有可执行步骤")?;
        *session = isolated;
        Ok(solid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn box_command() -> CadCommand {
        CadCommand::CreateRectangularExtrusion {
            parameters: RectExtrudeParameters { width: 80.0, height: 55.0, depth: 35.0 },
        }
    }

    #[test]
    fn sweep_command_previews_applies_and_undoes_native_occt_solid() {
        use crate::cad::sketch::{SketchEntity, SketchEntityGeometry, SketchPlane};
        let profile = SketchDefinition {
            plane: SketchPlane::GlobalXy,
            entities: vec![
                SketchEntity { id: "p0".into(), geometry: SketchEntityGeometry::Line { start: [-1.0, -1.0], end: [1.0, -1.0] } },
                SketchEntity { id: "p1".into(), geometry: SketchEntityGeometry::Line { start: [1.0, -1.0], end: [1.0, 1.0] } },
                SketchEntity { id: "p2".into(), geometry: SketchEntityGeometry::Line { start: [1.0, 1.0], end: [-1.0, 1.0] } },
                SketchEntity { id: "p3".into(), geometry: SketchEntityGeometry::Line { start: [-1.0, 1.0], end: [-1.0, -1.0] } },
            ],
            constraints: Vec::new(),
        };
        let path = SketchDefinition {
            plane: SketchPlane::GlobalXy,
            entities: vec![
                SketchEntity { id: "s0".into(), geometry: SketchEntityGeometry::Line { start: [0.0, 0.0], end: [0.0, 5.0] } },
                SketchEntity { id: "s1".into(), geometry: SketchEntityGeometry::Line { start: [0.0, 5.0], end: [5.0, 5.0] } },
            ],
            constraints: Vec::new(),
        };
        let command = CadCommand::CreateSweep { profile, path };
        let mut session = NativeModelingSession::new();
        let before = session.document.clone();
        let preview = command.preview(&session).unwrap();
        assert_eq!(session.document, before);
        assert!(preview.volume_mm3 > 0.0);
        let solid = command.execute(&mut session).unwrap();
        assert!(solid.is_valid());
        assert_eq!(session.document.features.len(), 3);
        assert_eq!(session.document.bodies[&crate::cad::BodyId::new("body-main")].tip, Some(FeatureId::new("sweep-main")));
        assert!(session.undo().unwrap().is_none());
        assert!(session.document.features.is_empty());
    }

    #[test]
    fn loft_command_previews_applies_and_undoes_positioned_sections() {
        use crate::cad::sketch::{SketchEntity, SketchEntityGeometry, SketchPlane};
        let square = |half: f64| SketchDefinition {
            plane: SketchPlane::GlobalXy,
            entities: vec![
                SketchEntity { id: "p0".into(), geometry: SketchEntityGeometry::Line { start: [-half, -half], end: [half, -half] } },
                SketchEntity { id: "p1".into(), geometry: SketchEntityGeometry::Line { start: [half, -half], end: [half, half] } },
                SketchEntity { id: "p2".into(), geometry: SketchEntityGeometry::Line { start: [half, half], end: [-half, half] } },
                SketchEntity { id: "p3".into(), geometry: SketchEntityGeometry::Line { start: [-half, half], end: [-half, -half] } },
            ],
            constraints: Vec::new(),
        };
        let command = CadCommand::CreateLoft {
            sections: vec![square(5.0), square(3.0), square(1.5)],
            offsets: vec![[0.0, 0.0, 0.0], [0.0, 0.0, 5.0], [0.0, 0.0, 10.0]],
            ruled: false,
        };
        let mut session = NativeModelingSession::new();
        let before = session.document.clone();
        let preview = command.preview(&session).unwrap();
        assert_eq!(session.document, before);
        assert!(preview.volume_mm3 > 0.0);
        let solid = command.execute(&mut session).unwrap();
        assert!(solid.is_valid());
        assert_eq!(session.document.features.len(), 4);
        assert_eq!(session.document.bodies[&crate::cad::BodyId::new("body-main")].tip, Some(FeatureId::new("loft-main")));
        assert!(session.undo().unwrap().is_none());
        assert!(session.document.features.is_empty());
    }

    #[test]
    fn preview_builds_valid_brep_without_mutating_live_document() {
        let session = NativeModelingSession::new();
        let before = session.document.clone();
        let preview = box_command().preview(&session).unwrap();
        assert_eq!(session.document, before);
        assert_eq!(preview.source_revision, before.revision);
        assert!(preview.result_revision > preview.source_revision);
        assert!((preview.volume_mm3 - 154_000.0).abs() < 1.0e-6);
    }

    #[test]
    fn execute_commits_through_native_transaction_and_can_undo() {
        let mut session = NativeModelingSession::new();
        let solid = box_command().execute(&mut session).unwrap();
        assert!(solid.is_valid());
        assert_eq!(session.document.features.len(), 2);
        assert!(session.can_undo());
        assert!(session.undo().unwrap().is_none());
        assert!(session.document.features.is_empty());
    }

    #[test]
    fn plan_preview_records_steps_and_apply_is_one_reviewed_batch() {
        let mut session = NativeModelingSession::new();
        let plan = CadPlan::new(vec![box_command()]).unwrap();
        let before = session.document.clone();
        let preview = plan.preview(&session).unwrap();
        assert_eq!(preview.steps.len(), 1);
        assert_eq!(preview.steps[0].label, "矩形拉伸");
        assert_eq!(session.document, before);
        let solid = plan.apply_preview(&mut session, &preview).unwrap();
        assert!(solid.is_valid());
        assert_eq!(session.document.revision, preview.result_revision);
    }

    #[test]
    fn rename_feature_command_previews_and_applies_without_changing_geometry() {
        let mut session = NativeModelingSession::new();
        let original = box_command().execute(&mut session).unwrap();
        let original_name = session.document.features[&FeatureId::new("sketch-profile")].name.clone();
        let command = CadCommand::RenameFeature {
            feature_id: FeatureId::new("sketch-profile"),
            name: "主轮廓".into(),
        };
        let preview = command.preview(&session).unwrap();
        assert_eq!(preview.source_revision, session.document.revision);
        assert_eq!(session.document.features[&FeatureId::new("sketch-profile")].name, original_name);
        let result = command.execute(&mut session).unwrap();
        assert!((result.volume() - original.volume()).abs() < 1.0e-6);
        assert_eq!(session.document.features[&FeatureId::new("sketch-profile")].name, "主轮廓");
        assert!(session.undo().unwrap().unwrap().is_valid());
        assert_eq!(session.document.features[&FeatureId::new("sketch-profile")].name, original_name);
    }

    #[test]
    fn generic_sketch_extrusion_command_previews_and_applies_exact_circle_profile() {
        use crate::cad::{feature::{ParameterUnit, ParameterValue}, sketch::{SketchEntity, SketchPlane}};
        let sketch = SketchDefinition {
            plane: SketchPlane::GlobalXy,
            entities: vec![SketchEntity {
                id: "circle-profile".into(),
                geometry: crate::cad::sketch::SketchEntityGeometry::Circle {
                    center: [0.0, 0.0],
                    radius: ParameterValue::Scalar {
                        value: 12.0,
                        unit: ParameterUnit::Millimeter,
                    },
                },
            }],
            constraints: Vec::new(),
        };
        let command = CadCommand::CreateSketchExtrusion { sketch, depth_mm: 30.0 };
        let mut session = NativeModelingSession::new();
        let preview = command.preview(&session).unwrap();
        let expected = std::f64::consts::PI * 12.0_f64.powi(2) * 30.0;
        assert!((preview.volume_mm3 - expected).abs() < expected * 1.0e-7);
        let solid = command.execute(&mut session).unwrap();
        assert!(solid.is_valid());
        assert_eq!(session.document.features.len(), 2);
        assert!(session.undo().unwrap().is_none());
    }

    #[test]
    fn feature_edit_command_previews_without_mutation_and_applies_transactionally() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 20.0, height: 15.0, depth: 10.0,
        }).unwrap();
        let before = session.document.clone();
        let feature_id = FeatureId::new("extrude-main");
        let mut definition = session.document.features[&feature_id].definition.clone();
        let FeatureDefinition::Extrude { distance, .. } = &mut definition else {
            panic!("base feature must be an extrusion");
        };
        *distance = super::super::feature::ParameterValue::Scalar {
            value: 20.0,
            unit: super::super::feature::ParameterUnit::Millimeter,
        };
        let plan = CadPlan::new(vec![CadCommand::EditFeatureDefinition {
            feature_id,
            definition,
        }]).unwrap();
        let preview = plan.preview(&session).unwrap();
        assert_eq!(session.document, before);
        assert!((preview.steps[0].volume_mm3 - 20.0 * 15.0 * 20.0).abs() < 1.0e-6);

        let solid = plan.apply_preview(&mut session, &preview).unwrap();
        assert!(solid.is_valid());
        assert!((solid.volume() - 6_000.0).abs() < 1.0e-6);
        assert!((session.undo().unwrap().unwrap().volume() - 3_000.0).abs() < 1.0e-6);
    }

    fn rectangle_sketch(width: f64, height: f64) -> SketchDefinition {
        use super::super::sketch::{SketchEntity, SketchEntityGeometry, SketchPlane};
        SketchDefinition {
            plane: SketchPlane::GlobalXy,
            entities: vec![
                SketchEntity { id: "bottom".into(), geometry: SketchEntityGeometry::Line { start: [0.0, 0.0], end: [width, 0.0] } },
                SketchEntity { id: "right".into(), geometry: SketchEntityGeometry::Line { start: [width, 0.0], end: [width, height] } },
                SketchEntity { id: "top".into(), geometry: SketchEntityGeometry::Line { start: [width, height], end: [0.0, height] } },
                SketchEntity { id: "left".into(), geometry: SketchEntityGeometry::Line { start: [0.0, height], end: [0.0, 0.0] } },
            ],
            constraints: Vec::new(),
        }
    }

    #[test]
    fn compound_feature_edit_command_is_one_previewed_native_transaction() {
        let mut session = NativeModelingSession::new();
        session.create_rectangle_extrusion(RectExtrudeParameters {
            width: 20.0, height: 15.0, depth: 10.0,
        }).unwrap();
        let mut extrusion = session.document.features[&FeatureId::new("extrude-main")]
            .definition.clone();
        let FeatureDefinition::Extrude { distance, .. } = &mut extrusion else {
            panic!("base feature must be an extrusion");
        };
        *distance = super::super::feature::ParameterValue::Scalar {
            value: 25.0,
            unit: super::super::feature::ParameterUnit::Millimeter,
        };
        let plan = CadPlan::new(vec![CadCommand::EditFeatureDefinitions {
            changes: vec![
                (
                    FeatureId::new("sketch-profile"),
                    FeatureDefinition::Sketch { sketch: rectangle_sketch(30.0, 15.0) },
                ),
                (FeatureId::new("extrude-main"), extrusion),
            ],
        }]).unwrap();
        let preview = plan.preview(&session).unwrap();
        assert!((preview.steps[0].volume_mm3 - 11_250.0).abs() < 1.0e-6);
        let result = plan.apply_preview(&mut session, &preview).unwrap();
        assert!((result.volume() - 11_250.0).abs() < 1.0e-6);
        assert!((session.undo().unwrap().unwrap().volume() - 3_000.0).abs() < 1.0e-6);
    }

    #[test]
    fn failed_later_step_rolls_back_the_entire_plan() {
        let mut session = NativeModelingSession::new();
        let before = session.clone();
        let plan = CadPlan::new(vec![box_command(), box_command()]).unwrap();
        assert!(plan.preview(&session).is_err());
        assert!(plan.apply_preview(&mut session, &CadPlanPreview {
            source_revision: 0,
            result_revision: 0,
            commands: plan.commands.clone(),
            steps: Vec::new(),
        }).is_err());
        assert_eq!(session.document, before.document);
        assert_eq!(session.can_undo(), before.can_undo());
    }

    #[test]
    fn tampered_plan_preview_metadata_and_metrics_are_rejected_atomically() {
        // Every preview field that participates in the apply contract must be
        // checked independently; no rejected variant may mutate the session.
        for mutation in 0..6 {
            let mut session = NativeModelingSession::new();
            let plan = CadPlan::new(vec![box_command()]).unwrap();
            let mut preview = plan.preview(&session).unwrap();
            match mutation {
                0 => preview.steps[0].index += 1,
                1 => preview.steps[0].label = "tampered",
                2 => preview.steps[0].revision += 1,
                3 => preview.steps[0].volume_mm3 += 1.0,
                4 => preview.steps[0].bounds[0][0] += 1.0,
                5 => preview.result_revision += 1,
                _ => unreachable!(),
            }
            let before = session.document.clone();
            assert!(plan.apply_preview(&mut session, &preview).is_err());
            assert_eq!(session.document, before);
            assert!(!session.can_undo());
        }
    }

    #[test]
    fn stale_or_modified_preview_is_rejected() {
        let mut session = NativeModelingSession::new();
        let plan = CadPlan::new(vec![box_command()]).unwrap();
        let preview = plan.preview(&session).unwrap();
        let other = CadPlan::new(vec![CadCommand::CreateRectangularExtrusion {
            parameters: RectExtrudeParameters { width: 10.0, height: 10.0, depth: 10.0 },
        }]).unwrap();
        assert!(other.apply_preview(&mut session, &preview).is_err());
        session.create_rectangle_extrusion(RectExtrudeParameters::default()).unwrap();
        assert!(plan.apply_preview(&mut session, &preview).is_err());
    }
    #[test]
    fn sequential_boolean_commands_append_to_one_native_body_history() {
        use crate::cad::sketch::{SketchDefinition, SketchEntity, SketchEntityGeometry, SketchPlane};
        let rectangle = |x0: f64, y0: f64, x1: f64, y1: f64| SketchDefinition {
            plane: SketchPlane::GlobalXy,
            entities: vec![
                SketchEntity { id: "e0".into(), geometry: SketchEntityGeometry::Line { start: [x0, y0], end: [x1, y0] } },
                SketchEntity { id: "e1".into(), geometry: SketchEntityGeometry::Line { start: [x1, y0], end: [x1, y1] } },
                SketchEntity { id: "e2".into(), geometry: SketchEntityGeometry::Line { start: [x1, y1], end: [x0, y1] } },
                SketchEntity { id: "e3".into(), geometry: SketchEntityGeometry::Line { start: [x0, y1], end: [x0, y0] } },
            ],
            constraints: Vec::new(),
        };
        let plan = CadPlan::new(vec![
            CadCommand::CreateRectangularExtrusion {
                parameters: RectExtrudeParameters { width: 80.0, height: 55.0, depth: 35.0 },
            },
            CadCommand::CreateBooleanFromSketch {
                tool_sketch: rectangle(10.0, 10.0, 20.0, 20.0),
                tool_depth_mm: 12.0,
                operation: super::super::feature::BooleanOperation::Cut,
            },
            CadCommand::CreateBooleanFromSketch {
                tool_sketch: rectangle(40.0, 10.0, 50.0, 20.0),
                tool_depth_mm: 12.0,
                operation: super::super::feature::BooleanOperation::Cut,
            },
        ]).unwrap();
        let mut session = NativeModelingSession::new();
        let preview = plan.preview(&session).unwrap();
        assert_eq!(preview.steps.len(), 3);
        assert!(preview.steps[2].volume_mm3 < preview.steps[1].volume_mm3);
        let result = plan.apply_preview(&mut session, &preview).unwrap();
        assert!(result.is_valid());
        assert_eq!(session.document.bodies.len(), 3);
        assert_eq!(session.document.features.values().filter(|node| matches!(
            &node.definition, super::super::feature::FeatureDefinition::Boolean { .. }
        )).count(), 2);
        assert!(session.undo().unwrap().unwrap().is_valid());
        assert_eq!(session.document.bodies.len(), 2);
    }

    #[test]
    fn pocket_and_boolean_operations_share_one_ordered_body_history() {
        use crate::cad::sketch::{SketchDefinition, SketchEntity, SketchEntityGeometry, SketchPlane};
        let rectangle = |id: &str, x0: f64, y0: f64, x1: f64, y1: f64| SketchDefinition {
            plane: SketchPlane::GlobalXy,
            entities: vec![
                SketchEntity { id: format!("{id}-0"), geometry: SketchEntityGeometry::Line { start: [x0, y0], end: [x1, y0] } },
                SketchEntity { id: format!("{id}-1"), geometry: SketchEntityGeometry::Line { start: [x1, y0], end: [x1, y1] } },
                SketchEntity { id: format!("{id}-2"), geometry: SketchEntityGeometry::Line { start: [x1, y1], end: [x0, y1] } },
                SketchEntity { id: format!("{id}-3"), geometry: SketchEntityGeometry::Line { start: [x0, y1], end: [x0, y0] } },
            ],
            constraints: Vec::new(),
        };
        let plan = CadPlan::new(vec![
            CadCommand::CreateRectangularExtrusion {
                parameters: RectExtrudeParameters { width: 80.0, height: 55.0, depth: 35.0 },
            },
            CadCommand::CreateBooleanFromSketch {
                tool_sketch: rectangle("cut-a", 10.0, 10.0, 20.0, 20.0),
                tool_depth_mm: 12.0,
                operation: super::super::feature::BooleanOperation::Cut,
            },
            CadCommand::CreatePocket { sketch: rectangle("pocket-b", 30.0, 15.0, 40.0, 25.0), depth_mm: 8.0 },
            CadCommand::CreateBooleanFromSketch {
                tool_sketch: rectangle("cut-c", 50.0, 10.0, 60.0, 20.0),
                tool_depth_mm: 12.0,
                operation: super::super::feature::BooleanOperation::Cut,
            },
        ]).unwrap();
        let mut session = NativeModelingSession::new();
        let preview = plan.preview(&session).unwrap();
        assert_eq!(preview.steps.len(), 4);
        assert!(preview.steps[1].volume_mm3 < preview.steps[0].volume_mm3);
        assert!(preview.steps[2].volume_mm3 < preview.steps[1].volume_mm3);
        assert!(preview.steps[3].volume_mm3 < preview.steps[2].volume_mm3);
        let result = plan.apply_preview(&mut session, &preview).unwrap();
        assert!(result.is_valid());
        assert_eq!(session.document.bodies.len(), 3);
        assert_eq!(session.document.bodies[&crate::cad::BodyId::new("body-main")].tip, Some(crate::cad::FeatureId::new("boolean-main-2")));
    }
    #[test]
    fn sketch_local_revolve_command_tracks_attached_datum_plane() {
        use crate::cad::{DatumPlane, SketchPlane};
        let mut session = NativeModelingSession::new();
        session.create_datum_plane(DatumPlane {
            id: "cmd-revolve-parent".into(), name: "Parent".into(),
            origin: [0.0; 3], u_axis: [1.0, 0.0, 0.0], v_axis: [0.0, 1.0, 0.0],
        }).unwrap();
        session.create_offset_datum_plane("cmd-revolve-child", "Child", "cmd-revolve-parent", 0.0).unwrap();
        let mut sketch = crate::cad::parse_profile_text(
            "L,10,0,30,0\nL,30,0,30,20\nL,30,20,10,20\nL,10,20,10,0"
        ).unwrap();
        sketch.plane = SketchPlane::Datum("cmd-revolve-child".into());
        let command = CadCommand::CreateRevolveOnSketchAxis {
            sketch, axis_origin_local: [0.0, 0.0],
            axis_direction_local: [0.0, 1.0], angle_degrees: 360.0,
        };
        assert_eq!(command.label(), "旋转");
        assert!(command.execute(&mut session).unwrap().is_valid());
        session.update_offset_datum_plane("cmd-revolve-child", 12.0).unwrap();
        assert!(session.current_solid().unwrap().is_valid());
    }


}
