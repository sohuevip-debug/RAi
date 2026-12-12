//! RAi-owned typed feature evaluator registry and kernel boundary.
//!
//! Feature definitions and persisted documents remain kernel-independent.
//! Kernel-specific OCCT/cadrum objects exist only in this transient recompute layer.

use std::{
    collections::{BTreeMap, HashMap},
    hash::{Hash, Hasher},
};

use cadrum::{DVec3, Edge, Face, Frame, Solid, SurfaceKind};

use super::{
    document::CadDocument,
    feature::{BodyId, BooleanOperation, FeatureDefinition, FeatureId, FeatureNode, ParameterUnit, ParameterValue, PocketExtent},
    profile::{build_profile_edges, build_profile_edges_on_plane, evaluate_profile},
    sketch::{SketchConstraintKind, SketchDefinition, SketchEntity, SketchEntityGeometry, SketchPlane},
    topology::{resolve_edge_references, resolve_face_reference, resolve_face_references},
};

/// Transient output produced while evaluating a native feature.
pub enum FeatureOutput {
    Sketch(SketchDefinition),
    Solid(Solid),
}

impl Clone for FeatureOutput {
    fn clone(&self) -> Self {
        match self {
            Self::Sketch(sketch) => Self::Sketch(sketch.clone()),
            // Keep exact OCCT TShape identities and Builder History tokens.
            // A deep Solid clone rebuilds topology and intentionally drops lineage.
            Self::Solid(solid) => Self::Solid(solid.shallow_clone()),
        }
    }
}

/// Geometry operations required by native feature evaluators.
///
/// The interface is RAi-owned. A future kernel can implement it without
/// changing CadDocument, FeatureDefinition, or the .rai persistence schema.
pub trait CadKernel {
    fn extrude_sketch(&self, sketch: &SketchDefinition, depth_mm: f64) -> Result<Solid, String>;

    fn revolve_sketch(
        &self,
        sketch: &SketchDefinition,
        axis_origin: [f64; 3],
        axis_direction: [f64; 3],
        angle_radians: f64,
    ) -> Result<Solid, String>;

    fn pocket_sketch(
        &self,
        target: &Solid,
        sketch: &SketchDefinition,
        depth_mm: f64,
        extent: PocketExtent,
    ) -> Result<Solid, String> {
        if !target.is_valid() {
            return Err("Pocket 目标不是有效的 OCCT B-Rep 实体。".into());
        }
        if !depth_mm.is_finite() || depth_mm <= 0.0 || depth_mm > 1.0e6 {
            return Err("Pocket 深度必须是有效的正毫米数值（0 < depth ≤ 1,000,000）。".into());
        }
        let [minimum, maximum] = target.bounding_box();
        let diagonal = (maximum.x - minimum.x).hypot(maximum.y - minimum.y).hypot(maximum.z - minimum.z);
        let tolerance = diagonal.abs().max(1.0) * 1.0e-8;
        if !diagonal.is_finite() || diagonal <= tolerance {
            return Err("Pocket 目标实体包围盒无效。".into());
        }
        if extent == PocketExtent::Blind && depth_mm > diagonal + tolerance {
            return Err(format!("Pocket 深度 {:.6} mm 超出目标实体包围盒对角线 {:.6} mm。", depth_mm, diagonal));
        }
        // A through-all cutter extends beyond the complete target bounds so
        // the OCCT Boolean operation cannot leave a residual skin.
        let effective_depth = match extent {
            PocketExtent::Blind | PocketExtent::UpToFace => depth_mm,
            PocketExtent::ThroughAll => diagonal + diagonal.max(1.0) * 1.0e-6,
        };

        let profile = evaluate_profile(sketch)?;
        let edges = build_profile_edges_on_plane(&profile, &sketch.plane)?;
        let (_, _, _, normal) = sketch.plane.frame()?;
        let mut direction = -DVec3::from_array(normal);
        let legacy_xy = matches!(&sketch.plane, super::sketch::SketchPlane::GlobalXy);
        // Canonical YZ/ZX datum planes originate at the low-side face and cut
        // into the positive normal; an explicitly placed plane cuts inward
        // along its negative normal. GlobalXY retains the historic top-face cut.
        if matches!(&sketch.plane,
            super::sketch::SketchPlane::GlobalYz | super::sketch::SketchPlane::GlobalZx
        ) {
            direction = -direction;
        }
        let cutter = Solid::extrude(&edges, direction * effective_depth)
            .map_err(|error| format!("OCCT Pocket 切除体生成失败：{error:?}"))?;
        let tool = if legacy_xy {
            cutter.translate(DVec3::Z * maximum.z)
        } else {
            cutter
        };
        let original_volume = target.volume();
        let result = (target - &tool)
            .build()
            .map_err(|error| format!("OCCT Pocket 布尔差集失败：{error:?}"))?
            .color("#8aa9c9");
        if !result.is_valid() {
            return Err("OCCT Pocket 结果未通过 B-Rep 拓扑有效性检查。".into());
        }
        let result_volume = result.volume();
        if !result_volume.is_finite()
            || result_volume <= 0.0
            || result_volume >= original_volume - original_volume.max(1.0) * 1.0e-10
        {
            return Err("Pocket 轮廓未从目标实体中移除有效材料；请检查草图平面、切除方向和尺寸。".into());
        }
        Ok(result)
    }

    fn fillet_edges(&self, source: &Solid, edges: &[Edge], radius_mm: f64) -> Result<Solid, String>;

    fn chamfer_edges(&self, source: &Solid, edges: &[Edge], distance_mm: f64) -> Result<Solid, String>;
    fn shell_faces(&self, source: &Solid, faces: &[Face], thickness_mm: f64) -> Result<Solid, String>;

    fn boolean_solids(&self, target: &Solid, tool: &Solid, operation: BooleanOperation) -> Result<Solid, String>;

    fn sweep_sketches(&self, profile: &SketchDefinition, path: &SketchDefinition) -> Result<Solid, String>;

    fn loft_sketches(&self, profiles: &[SketchDefinition], offsets: &[[f64; 3]], ruled: bool) -> Result<Solid, String>;
}

/// Current local OCCT adapter, implemented through RAi's cadrum dependency.
#[derive(Debug, Default, Clone, Copy)]
pub struct CadrumKernel;

impl CadKernel for CadrumKernel {
    fn extrude_sketch(&self, sketch: &SketchDefinition, depth_mm: f64) -> Result<Solid, String> {
        if !depth_mm.is_finite() || depth_mm <= 0.0 || depth_mm > 1.0e6 {
            return Err("拉伸深度必须是有效的正毫米数值（0 < depth ≤ 1,000,000）".into());
        }
        let profile = evaluate_profile(sketch)?;
        let edges = build_profile_edges_on_plane(&profile, &sketch.plane)?;
        let (_, _, _, normal) = sketch.plane.frame()?;
        let direction = DVec3::new(normal[0], normal[1], normal[2]);
        let solid = Solid::extrude(&edges, direction * depth_mm)
            .map_err(|error| format!("OCCT 多环轮廓拉伸失败：{error:?}"))?
            .color("#8aa9c9");
        if !solid.is_valid() {
            return Err("OCCT 拉伸结果未通过 B-Rep 拓扑有效性检查".into());
        }
        let expected_volume = profile.net_area * depth_mm;
        let volume = solid.volume();
        if !volume.is_finite()
            || (volume - expected_volume).abs() > expected_volume.max(1.0) * 1.0e-7
        {
            return Err(format!(
                "OCCT 曲线轮廓拉伸体积校验失败：expected={expected_volume}, actual={volume}"
            ));
        }
        Ok(solid)
    }

    fn revolve_sketch(
        &self,
        sketch: &SketchDefinition,
        axis_origin: [f64; 3],
        axis_direction: [f64; 3],
        angle_radians: f64,
    ) -> Result<Solid, String> {
        if !angle_radians.is_finite() || angle_radians <= 0.0 || angle_radians > std::f64::consts::TAU + 1.0e-9 {
            return Err("旋转角度必须在 (0, 360°] 范围内。".into());
        }
        let origin = DVec3::from_array(axis_origin);
        let direction = DVec3::from_array(axis_direction);
        if !origin.is_finite() || !direction.is_finite() || direction.length_squared() <= 1.0e-20 {
            return Err("旋转轴必须具有有限原点和非零方向。".into());
        }
        let profile = evaluate_profile(sketch)?;
        let edges = build_profile_edges_on_plane(&profile, &sketch.plane)?;
        let solid = Solid::revolve(&edges, origin, direction.normalize(), angle_radians)
            .map_err(|error| format!("OCCT 旋转失败：{error:?}"))?
            .color("#8aa9c9");
        if !solid.is_valid() {
            return Err("OCCT 旋转结果未通过 B-Rep 拓扑有效性检查".into());
        }
        let volume = solid.volume();
        if !volume.is_finite() || volume <= 0.0 {
            return Err(format!("OCCT 旋转结果体积无效：{volume}"));
        }
        Ok(solid)
    }

    fn fillet_edges(&self, source: &Solid, edges: &[Edge], radius_mm: f64) -> Result<Solid, String> {
        if !source.is_valid() || !radius_mm.is_finite() || radius_mm <= 0.0 || radius_mm > 1.0e6 {
            return Err("Fillet 输入实体或圆角半径无效。".into());
        }
        if edges.is_empty() {
            return Err("Fillet 至少需要一条有效边。".into());
        }
        let result = source.fillet_edges(radius_mm, edges.iter())
            .map_err(|error| format!("OCCT Fillet 失败：{error:?}"))?;
        if !result.is_valid() || !result.volume().is_finite() || result.volume() <= 0.0 {
            return Err("OCCT Fillet 结果不是有效的正体积 B-Rep。".into());
        }
        Ok(result)
    }

    fn chamfer_edges(&self, source: &Solid, edges: &[Edge], distance_mm: f64) -> Result<Solid, String> {
        if !source.is_valid() || !distance_mm.is_finite() || distance_mm <= 0.0 || distance_mm > 1.0e6 {
            return Err("Chamfer 输入实体或倒角距离无效。".into());
        }
        if edges.is_empty() {
            return Err("Chamfer 至少需要一条有效边。".into());
        }
        let result = source.chamfer_edges(distance_mm, edges.iter())
            .map_err(|error| format!("OCCT Chamfer 失败：{error:?}"))?;
        if !result.is_valid() || !result.volume().is_finite() || result.volume() <= 0.0 {
            return Err("OCCT Chamfer 结果不是有效的正体积 B-Rep。".into());
        }
        Ok(result)
    }

    fn shell_faces(&self, source: &Solid, faces: &[Face], thickness_mm: f64) -> Result<Solid, String> {
        if !source.is_valid() || !thickness_mm.is_finite() || thickness_mm.abs() <= 1.0e-9 || thickness_mm.abs() > 1.0e6 { return Err("Shell 输入实体或壁厚无效。".into()); }
        if faces.is_empty() { return Err("Shell 至少需要一个开口面。".into()); }
        let result = source.shell(thickness_mm, faces.iter()).map_err(|error| format!("OCCT Shell 抽壳失败：{error:?}"))?;
        if !result.is_valid() || !result.volume().is_finite() || result.volume() <= 0.0 { return Err("OCCT Shell 未产生有效的正体积 B-Rep。".into()); }
        Ok(result)
    }

    fn boolean_solids(&self, target: &Solid, tool: &Solid, operation: BooleanOperation) -> Result<Solid, String> {
        if !target.is_valid() || !tool.is_valid() {
            return Err("Boolean 输入必须是有效的 OCCT B-Rep 实体。".into());
        }
        let result = match operation {
            BooleanOperation::Union => (target + tool).build(),
            BooleanOperation::Cut => (target - tool).build(),
            BooleanOperation::Common => (target * tool).build(),
        }.map_err(|error| format!("OCCT Boolean {operation:?} 失败：{error:?}"))?;
        if !result.is_valid() || !result.volume().is_finite() || result.volume() <= 0.0 {
            return Err(format!("OCCT Boolean {operation:?} 未产生有效的正体积实体。"));
        }
        Ok(result)
    }
    fn sweep_sketches(&self, profile: &SketchDefinition, path: &SketchDefinition) -> Result<Solid, String> {
        if !matches!(&profile.plane, super::sketch::SketchPlane::GlobalXy)
            || !matches!(&path.plane, super::sketch::SketchPlane::GlobalXy) {
            return Err("当前 Sweep 首版仅支持 GlobalXY 草图；请先建立明确的基准面变换。".into());
        }
        let profile_data = evaluate_profile(profile)?;
        let profile_edges = build_profile_edges(&profile_data)?;
        let mut path_edges = Vec::new();
        for entity in &path.entities {
            let SketchEntityGeometry::Line { start, end } = &entity.geometry else {
                return Err(format!("Sweep 路径暂只接受有序直线段；实体 '{}' 不是直线。", entity.id));
            };
            if start == end { return Err("Sweep 路径不能包含零长度线段。".into()); }
            path_edges.push(Edge::line(
                DVec3::new(start[0], start[1], 0.0),
                DVec3::new(end[0], end[1], 0.0),
            ).map_err(|error| format!("OCCT Sweep 路径边生成失败：{error:?}"))?);
        }
        if path_edges.is_empty() { return Err("Sweep 路径至少需要一条直线段。".into()); }
        for pair in path.entities.windows(2) {
            let (SketchEntityGeometry::Line { end: previous, .. }, SketchEntityGeometry::Line { start: next, .. }) =
                (&pair[0].geometry, &pair[1].geometry) else { unreachable!() };
            let tolerance = previous[0].hypot(previous[1]).max(next[0].hypot(next[1])).max(1.0) * 1.0e-8;
            if (previous[0] - next[0]).hypot(previous[1] - next[1]) > tolerance {
                return Err("Sweep 路径直线段必须按顺序首尾相接。".into());
            }
        }
        let (start, end) = match &path.entities[0].geometry {
            SketchEntityGeometry::Line { start, end } => (*start, *end),
            _ => unreachable!(),
        };
        let tangent = DVec3::new(end[0] - start[0], end[1] - start[1], 0.0).normalize();
        let start_point = DVec3::new(start[0], start[1], 0.0);
        let aligned_profile: Vec<Edge> = profile_edges.into_iter()
            .map(|edge| edge.align_z(tangent, start_point).translate(start_point))
            .collect();
        let result = Solid::sweep(&aligned_profile, &path_edges, Frame::Torsion)
            .map_err(|error| format!("OCCT Sweep 失败：{error:?}"))?
            .color("#8aa9c9");
        if !result.is_valid() || !result.volume().is_finite() || result.volume() <= 0.0 {
            return Err("OCCT Sweep 未产生有效的正体积 B-Rep。".into());
        }
        Ok(result)
    }
    fn loft_sketches(&self, profiles: &[SketchDefinition], offsets: &[[f64; 3]], ruled: bool) -> Result<Solid, String> {
        if profiles.len() < 2 || profiles.len() != offsets.len() {
            return Err("Loft 至少需要两个截面，并且每个截面必须有一个定位偏移。".into());
        }
        let mut sections: Vec<Vec<Edge>> = Vec::with_capacity(profiles.len());
        for (index, (sketch, offset)) in profiles.iter().zip(offsets).enumerate() {
            if !matches!(&sketch.plane, super::sketch::SketchPlane::GlobalXy) {
                return Err(format!("Loft 截面 {} 当前必须位于 GlobalXY 基准面。", index + 1));
            }
            let evaluated = evaluate_profile(sketch)
                .map_err(|error| format!("Loft 截面 {} 无效：{error}", index + 1))?;
            let translation = DVec3::from_array(*offset);
            if !translation.is_finite() {
                return Err(format!("Loft 截面 {} 的定位偏移不是有限数值。", index + 1));
            }
            let edges = build_profile_edges(&evaluated)?
                .into_iter()
                .map(|edge| edge.translate(translation))
                .collect();
            sections.push(edges);
        }
        if offsets.windows(2).any(|pair| {
            (pair[1][0] - pair[0][0]).hypot(pair[1][1] - pair[0][1]).hypot(pair[1][2] - pair[0][2]) <= 1.0e-9
        }) {
            return Err("相邻 Loft 截面不能位于相同位置。".into());
        }
        let solid = Solid::loft(sections.iter().map(|section| section.iter()), ruled)
            .map_err(|error| format!("OCCT Loft 失败：{error:?}"))?
            .color("#8aa9c9");
        if !solid.is_valid() || !solid.volume().is_finite() || solid.volume() <= 0.0 {
            return Err("OCCT Loft 未产生有效的正体积 B-Rep。".into());
        }
        Ok(solid)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum FeatureEvaluatorKind {
    Sketch,
    Extrude,
    Revolve,
    Pocket,
    Hole,
    Counterbore,
    Countersink,
    LinearPocketPattern,
    CircularPocketPattern,
    Fillet,
    Chamfer,
    Shell,
    Boolean,
    Sweep,
    Loft,
}

type Evaluator = fn(
    &FeatureNode,
    &HashMap<FeatureId, FeatureOutput>,
    &dyn CadKernel,
) -> Result<FeatureOutput, String>;

/// Registry of native feature evaluators.
///
/// New feature types are registered here; they do not add kernel handles or
/// implementation-specific fields to the serializable feature definitions.
pub struct FeatureEvaluatorRegistry<'k> {
    kernel: &'k dyn CadKernel,
    evaluators: HashMap<FeatureEvaluatorKind, Evaluator>,
}

impl<'k> FeatureEvaluatorRegistry<'k> {
    pub fn new(kernel: &'k dyn CadKernel) -> Self {
        let mut registry = Self {
            kernel,
            evaluators: HashMap::new(),
        };
        registry.register(FeatureEvaluatorKind::Sketch, evaluate_sketch);
        registry.register(FeatureEvaluatorKind::Extrude, evaluate_extrude);
        registry.register(FeatureEvaluatorKind::Revolve, evaluate_revolve);
        registry.register(FeatureEvaluatorKind::Pocket, evaluate_pocket);
        registry.register(FeatureEvaluatorKind::Hole, evaluate_hole);
        registry.register(FeatureEvaluatorKind::Counterbore, evaluate_counterbore);
        registry.register(FeatureEvaluatorKind::Countersink, evaluate_countersink);
        registry.register(FeatureEvaluatorKind::LinearPocketPattern, evaluate_linear_pocket_pattern);
        registry.register(FeatureEvaluatorKind::CircularPocketPattern, evaluate_circular_pocket_pattern);
        registry.register(FeatureEvaluatorKind::Fillet, evaluate_fillet);
        registry.register(FeatureEvaluatorKind::Chamfer, evaluate_chamfer);
        registry.register(FeatureEvaluatorKind::Shell, evaluate_shell);
        registry.register(FeatureEvaluatorKind::Boolean, evaluate_boolean);
        registry.register(FeatureEvaluatorKind::Sweep, evaluate_sweep);
        registry.register(FeatureEvaluatorKind::Loft, evaluate_loft);
        registry
    }

    fn register(&mut self, kind: FeatureEvaluatorKind, evaluator: Evaluator) {
        self.evaluators.insert(kind, evaluator);
    }

    fn evaluate_document_bodies(
        &self,
        document: &CadDocument,
        cache: &mut FeatureOutputCache,
        changed_features: Option<&[FeatureId]>,
        stop_after: Option<&FeatureId>,
    ) -> Result<BTreeMap<BodyId, Solid>, String> {
        let plan = document.recompute_plan().map_err(|error| error.to_string())?;
        // A changed-root scope identifies the only features that must be
        // evaluated eagerly. Unaffected outputs remain reusable only when
        // their full dependency fingerprint still matches.
        let affected: Option<std::collections::HashSet<FeatureId>> = changed_features
            .map(|roots| document.recompute_scope_from_many(roots)
                .map(|scope| scope.ordered_features.into_iter().collect())
                .map_err(|error| error.to_string()))
            .transpose()?;
        let prior_entries = cache.entries.clone();
        let mut stopped_early = false;
        let mut outputs = HashMap::with_capacity(plan.ordered_features.len());
        let mut dependency_fingerprints = HashMap::with_capacity(plan.ordered_features.len());
        let mut next_entries = HashMap::with_capacity(plan.ordered_features.len());
        let mut cache_hits = 0usize;
        let mut cache_misses = 0usize;

        for feature_id in plan.ordered_features {
            let feature = document.features.get(&feature_id)
                .ok_or_else(|| format!("Feature '{}' disappeared during recompute.", feature_id.0))?;
            let fingerprint = feature_fingerprint(document, feature, &dependency_fingerprints)?;
            let kind = match &feature.definition {
                FeatureDefinition::Sketch { .. } => FeatureEvaluatorKind::Sketch,
                FeatureDefinition::Extrude { .. } => FeatureEvaluatorKind::Extrude,
                FeatureDefinition::Revolve { .. } => FeatureEvaluatorKind::Revolve,
                FeatureDefinition::Pocket { .. } => FeatureEvaluatorKind::Pocket,
                FeatureDefinition::Hole { .. } => FeatureEvaluatorKind::Hole,
                FeatureDefinition::Counterbore { .. } => FeatureEvaluatorKind::Counterbore,
                FeatureDefinition::Countersink { .. } => FeatureEvaluatorKind::Countersink,
                FeatureDefinition::LinearPocketPattern { .. } => FeatureEvaluatorKind::LinearPocketPattern,
                FeatureDefinition::CircularPocketPattern { .. } => FeatureEvaluatorKind::CircularPocketPattern,
                FeatureDefinition::Fillet { .. } => FeatureEvaluatorKind::Fillet,
                FeatureDefinition::Chamfer { .. } => FeatureEvaluatorKind::Chamfer,
                FeatureDefinition::Shell { .. } => FeatureEvaluatorKind::Shell,
                FeatureDefinition::Boolean { .. } => FeatureEvaluatorKind::Boolean,
                FeatureDefinition::Sweep { .. } => FeatureEvaluatorKind::Sweep,
                FeatureDefinition::Loft { .. } => FeatureEvaluatorKind::Loft,
                _ => return Err(format!(
                    "Feature '{}' has no registered native evaluator yet.", feature.id.0
                )),
            };
            let mut output = if feature.suppressed {
                let predecessor = feature.definition.suppressed_solid_predecessor()
                    .ok_or_else(|| format!(
                        "Suppressed feature '{}' has no pass-through solid input.", feature.id.0
                    ))?;
                match outputs.get(predecessor) {
                    Some(FeatureOutput::Solid(solid)) => FeatureOutput::Solid(solid.shallow_clone()),
                    Some(FeatureOutput::Sketch(_)) => return Err(format!(
                        "Suppressed feature '{}' resolves to a sketch, not a solid.", feature.id.0
                    )),
                    None => return Err(format!(
                        "Suppressed feature '{}' has no evaluated predecessor '{}'.",
                        feature.id.0, predecessor.0
                    )),
                }
            } else {
                match cache.entries.get(&feature_id) {
                    Some(entry)
                        if entry.fingerprint == fingerprint
                            && affected.as_ref().map_or(true, |scope| !scope.contains(&feature_id)) =>
                    {
                        cache_hits += 1;
                        entry.output.clone()
                    }
                    _ => {
                        cache_misses += 1;
                        let evaluator = self.evaluators.get(&kind)
                            .ok_or_else(|| format!("No evaluator registered for feature '{}'.", feature.id.0))?;
                        // Resolve document-owned datum references at evaluation time while
                        // preserving the stable Datum ID in the persisted FeatureDefinition.
                        let mut resolved_feature = feature.clone();
                        let plane = match &mut resolved_feature.definition {
                            FeatureDefinition::Hole { plane, .. }
                            | FeatureDefinition::Counterbore { plane, .. }
                            | FeatureDefinition::Countersink { plane, .. } => Some(plane),
                            _ => None,
                        };
                        if let Some(plane_ref) = plane {
                            if let SketchPlane::Datum(datum_id) = plane_ref {
                                *plane_ref = document.resolved_datum_plane(datum_id)?.sketch_plane();
                            }
                        }
                        evaluator(&resolved_feature, &outputs, self.kernel)?
                    }
                }
            };
            if let FeatureOutput::Sketch(sketch) = &mut output {
                if let SketchPlane::Datum(datum_id) = &sketch.plane {
                    let datum = document.resolved_datum_plane(datum_id)?;
                    sketch.plane = datum.sketch_plane();
                }
            }
            dependency_fingerprints.insert(feature_id.clone(), fingerprint);
            if !feature.suppressed {
                next_entries.insert(feature_id.clone(), CachedFeatureOutput {
                    fingerprint,
                    output: output.clone(),
                });
            }
            outputs.insert(feature_id.clone(), output);
            if stop_after == Some(&feature_id) {
                stopped_early = true;
                break;
            }
        }

        if stopped_early {
            for (id, entry) in prior_entries {
                next_entries.entry(id).or_insert(entry);
            }
            cache.entries = next_entries;
            cache.last_hits = cache_hits;
            cache.last_misses = cache_misses;
            return Ok(BTreeMap::new());
        }

        let mut body_solids = BTreeMap::new();
        for body in document.bodies.values() {
            let Some(tip) = &body.tip else { continue };
            match outputs.get(tip) {
                Some(FeatureOutput::Solid(_)) => {}
                Some(FeatureOutput::Sketch(_)) => {
                    return Err(format!("Body '{}' tip '{}' is a sketch, not a solid.", body.id.0, tip.0));
                }
                None => return Err(format!("Body '{}' tip '{}' has no evaluated output.", body.id.0, tip.0)),
            }
            // Keep the feature output alive for downstream cross-Body consumers;
            // return a clone as the viewport/export projection for this Body.
            if let Some(FeatureOutput::Solid(solid)) = outputs.get(tip) {
                body_solids.insert(body.id.clone(), solid.shallow_clone());
            }
        }
        cache.entries = next_entries;
        cache.last_hits = cache_hits;
        cache.last_misses = cache_misses;
        Ok(body_solids)
    }
}

fn evaluate_sketch(
    feature: &FeatureNode,
    _inputs: &HashMap<FeatureId, FeatureOutput>,
    _kernel: &dyn CadKernel,
) -> Result<FeatureOutput, String> {
    match &feature.definition {
        FeatureDefinition::Sketch { sketch } => {
            sketch.validate()?;
            if sketch.constraints.is_empty() {
                return Ok(FeatureOutput::Sketch(sketch.clone()));
            }
            // Constraints must drive the geometry consumed by downstream OCCT
            // features. Keep the persisted definition untouched; the solved
            // sketch is a deterministic transient evaluator output.
            let (solved, report) = super::solver::solve_sketch(sketch)
                .map_err(|error| format!("Sketch '{}' constraint solve failed: {error}", feature.id.0))?;
            if report.conflicting_constraints > 0 {
                return Err(format!(
                    "Sketch '{}' has {} unsatisfied constraint(s) after {} iterations using {}. Resolve the conflicting constraints before creating downstream OCCT geometry.",
                    feature.id.0, report.conflicting_constraints, report.iterations, report.backend
                ));
            }
            solved.validate()?;
            Ok(FeatureOutput::Sketch(solved))
        }
        _ => Err(format!("Feature '{}' is not a Sketch.", feature.id.0)),
    }
}

fn evaluate_extrude(
    feature: &FeatureNode,
    inputs: &HashMap<FeatureId, FeatureOutput>,
    kernel: &dyn CadKernel,
) -> Result<FeatureOutput, String> {
    let FeatureDefinition::Extrude { profile, distance, symmetric } = &feature.definition else {
        return Err(format!("Feature '{}' is not an Extrude.", feature.id.0));
    };
    if *symmetric {
        return Err("当前拉伸 evaluator 暂不支持对称拉伸。".into());
    }
    let depth_mm = match distance {
        ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter }
            if value.is_finite() && *value > 0.0 => *value,
        ParameterValue::Scalar { .. } => {
            return Err("当前拉伸 evaluator 要求有效的毫米数值参数。".into());
        }
        ParameterValue::Expression(_) => {
            return Err("拉伸表达式必须先由参数表达式系统求值。".into());
        }
        _ => return Err("拉伸深度必须是数值参数。".into()),
    };
    let sketch = match inputs.get(profile) {
        Some(FeatureOutput::Sketch(sketch)) => sketch,
        Some(FeatureOutput::Solid(_)) => return Err("拉伸输入不能是实体输出。".into()),
        None => return Err(format!("拉伸引用的草图 '{}' 尚未求值。", profile.0)),
    };
    Ok(FeatureOutput::Solid(kernel.extrude_sketch(sketch, depth_mm)?))
}

/// A transient cache of evaluated native feature outputs. OCCT shapes and
/// sketch outputs are process-local only and are never serialized into .rai.
#[derive(Clone, Default)]
pub struct FeatureOutputCache {
    entries: HashMap<FeatureId, CachedFeatureOutput>,
    last_hits: usize,
    last_misses: usize,
}

#[derive(Clone)]
struct CachedFeatureOutput {
    fingerprint: u64,
    output: FeatureOutput,
}

impl std::fmt::Debug for FeatureOutputCache {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("FeatureOutputCache")
            .field("entries", &self.entries.len())
            .field("last_hits", &self.last_hits)
            .field("last_misses", &self.last_misses)
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FeatureOutputCacheStats {
    pub hits: usize,
    pub misses: usize,
    pub retained_outputs: usize,
}

impl FeatureOutputCache {
    pub fn stats(&self) -> FeatureOutputCacheStats {
        FeatureOutputCacheStats {
            hits: self.last_hits,
            misses: self.last_misses,
            retained_outputs: self.entries.len(),
        }
    }

    /// Borrow a retained output by native Feature ID without forcing recompute.
    pub fn get(&self, feature_id: &FeatureId) -> Option<&FeatureOutput> {
        self.entries.get(feature_id).map(|entry| &entry.output)
    }

    /// Borrow a cached OCCT solid output; sketch outputs intentionally return None.
    pub fn get_solid(&self, feature_id: &FeatureId) -> Option<&Solid> {
        match self.get(feature_id)? {
            FeatureOutput::Solid(solid) => Some(solid),
            FeatureOutput::Sketch(_) => None,
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.last_hits = 0;
        self.last_misses = 0;
    }
}

fn feature_fingerprint(
    document: &CadDocument,
    feature: &FeatureNode,
    dependency_fingerprints: &HashMap<FeatureId, u64>,
) -> Result<u64, String> {
    let datum_reference = match &feature.definition {
        FeatureDefinition::Sketch { sketch } => Some(&sketch.plane),
        FeatureDefinition::Hole { plane, .. }
        | FeatureDefinition::Counterbore { plane, .. }
        | FeatureDefinition::Countersink { plane, .. } => Some(plane),
        _ => None,
    };
    let datum_plane = match datum_reference {
        Some(SketchPlane::Datum(id)) => Some(document.resolved_datum_plane(id)?),
        _ => None,
    };
    let definition = serde_json::to_vec(&(
        document.schema_version,
        document.length_unit,
        &feature.body,
        &feature.definition,
        feature.suppressed,
        datum_plane,
    )).map_err(|error| format!("无法生成特征缓存指纹：{error}"))?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    // Bump this whenever evaluator semantics or the OCCT adapter contract changes.
    16u32.hash(&mut hasher);
    definition.hash(&mut hasher);
    for dependency in feature.definition.dependencies() {
        dependency.hash(&mut hasher);
        dependency_fingerprints.get(&dependency).copied()
            .ok_or_else(|| format!("特征 '{}' 的依赖 '{}' 缺少求值指纹。", feature.id.0, dependency.0))?
            .hash(&mut hasher);
    }
    Ok(hasher.finish())
}

/// Recompute a native document with reusable transient feature outputs.
/// Recompute every Body and return its final OCCT B-Rep keyed by persistent Body ID.
pub fn recompute_document_bodies_with_cache(
    document: &CadDocument,
    cache: &mut FeatureOutputCache,
) -> Result<BTreeMap<BodyId, Solid>, String> {
    document.validate().map_err(|error| error.to_string())?;
    let mut resolved = document.clone();
    let parameters = document.resolved_parameter_quantities()?;
    for feature in resolved.features.values_mut() {
        resolve_feature_parameters(&mut feature.definition, &parameters)?;
    }
    let kernel = CadrumKernel;
    FeatureEvaluatorRegistry::new(&kernel).evaluate_document_bodies(&resolved, cache, None, None)
}

/// Incrementally recompute the dependency closure of one or more changed
/// features. Unaffected cached outputs are reused after dependency-fingerprint
/// validation; missing or stale entries are conservatively evaluated.
/// Recompute using the document's Dirty feature states as change roots.
/// If no reliable dirty roots exist (for example after loading a document or
/// when callers mutate definitions without invalidating state), fall back to
/// the fingerprint-checked full traversal.
pub fn recompute_document_bodies_dirty_with_cache(
    document: &CadDocument,
    cache: &mut FeatureOutputCache,
) -> Result<BTreeMap<BodyId, Solid>, String> {
    let dirty: Vec<FeatureId> = document.features.values()
        .filter(|feature| !feature.suppressed && feature.state == super::document::FeatureState::Dirty)
        .map(|feature| feature.id.clone())
        .collect();
    if dirty.is_empty() || cache.entries.is_empty() {
        return recompute_document_bodies_with_cache(document, cache);
    }
    recompute_document_bodies_from_changes_with_cache(document, &dirty, cache)
}

pub fn recompute_document_bodies_from_changes_with_cache(
    document: &CadDocument,
    changed_features: &[FeatureId],
    cache: &mut FeatureOutputCache,
) -> Result<BTreeMap<BodyId, Solid>, String> {
    document.validate().map_err(|error| error.to_string())?;
    let scope = document.recompute_scope_from_many(changed_features)
        .map_err(|error| error.to_string())?;
    let mut resolved = document.clone();
    let parameters = document.resolved_parameter_quantities()?;
    for feature in resolved.features.values_mut() {
        resolve_feature_parameters(&mut feature.definition, &parameters)?;
    }
    let kernel = CadrumKernel;
    FeatureEvaluatorRegistry::new(&kernel)
        .evaluate_document_bodies(&resolved, cache, Some(&scope.changed_features), None)
}

/// Recompute prerequisites and one target feature only. Downstream cache entries
/// are retained with their old fingerprints so a subsequent full pass will
/// invalidate them against the target's new output. Used for OCCT history transfer.
pub fn recompute_feature_output_with_cache(
    document: &CadDocument,
    feature_id: &FeatureId,
    cache: &mut FeatureOutputCache,
) -> Result<(), String> {
    document.validate().map_err(|error| error.to_string())?;
    if !document.features.contains_key(feature_id) {
        return Err(format!("Feature '{}' does not exist.", feature_id.0));
    }
    let mut resolved = document.clone();
    let parameters = document.resolved_parameter_quantities()?;
    for feature in resolved.features.values_mut() {
        resolve_feature_parameters(&mut feature.definition, &parameters)?;
    }
    let kernel = CadrumKernel;
    FeatureEvaluatorRegistry::new(&kernel).evaluate_document_bodies(
        &resolved, cache, Some(std::slice::from_ref(feature_id)), Some(feature_id),
    )?;
    if cache.get(feature_id).is_none() {
        return Err(format!("Feature '{}' produced no cached output.", feature_id.0));
    }
    Ok(())
}

fn resolve_parameter(value: &mut ParameterValue, unit: ParameterUnit, expected: super::expression::Dimension, values: &BTreeMap<String, super::expression::ExpressionQuantity>, label: &str) -> Result<(), String> {
    if let ParameterValue::Expression(source) = value {
        let resolved = super::expression::evaluate_quantity(source, values)
            .map_err(|error| format!("{label}表达式求值失败：{error}"))?;
        if resolved.dimension != expected {
            return Err(format!("{label}要求{}量纲，表达式结果为{:?}。", if expected == super::expression::Dimension::Length { "长度" } else { "角度" }, resolved.dimension));
        }
        let value = if unit == ParameterUnit::Degree {
            resolved.value.to_degrees()
        } else {
            resolved.value
        };
        *value = ParameterValue::Scalar { value, unit };
    }
    Ok(())
}

fn resolve_feature_parameters(definition: &mut FeatureDefinition, values: &BTreeMap<String, super::expression::ExpressionQuantity>) -> Result<(), String> {
    use FeatureDefinition::*;
    match definition {
        Extrude { distance, .. } => resolve_parameter(distance, ParameterUnit::Millimeter, super::expression::Dimension::Length, values, "拉伸距离")?,
        Revolve { angle, .. } => resolve_parameter(angle, ParameterUnit::Radian, super::expression::Dimension::Angle, values, "旋转角度")?,
        Pocket { depth, .. } | CircularPocketPattern { depth, .. } =>
            resolve_parameter(depth, ParameterUnit::Millimeter, super::expression::Dimension::Length, values, "切除深度")?,
        Hole { diameter, depth, .. } => {
            resolve_parameter(diameter, ParameterUnit::Millimeter, super::expression::Dimension::Length, values, "孔径")?;
            resolve_parameter(depth, ParameterUnit::Millimeter, super::expression::Dimension::Length, values, "孔深")?;
        },
        Counterbore { diameter, depth, .. } => {
            resolve_parameter(diameter, ParameterUnit::Millimeter, super::expression::Dimension::Length, values, "沉孔直径")?;
            resolve_parameter(depth, ParameterUnit::Millimeter, super::expression::Dimension::Length, values, "沉孔深度")?;
        },
        Countersink { hole_diameter, hole_depth, outer_diameter, included_angle, .. } => {
            resolve_parameter(hole_diameter, ParameterUnit::Millimeter, super::expression::Dimension::Length, values, "沉头底孔直径")?;
            resolve_parameter(hole_depth, ParameterUnit::Millimeter, super::expression::Dimension::Length, values, "沉头底孔深度")?;
            resolve_parameter(outer_diameter, ParameterUnit::Millimeter, super::expression::Dimension::Length, values, "沉头大端直径")?;
            resolve_parameter(included_angle, ParameterUnit::Degree, super::expression::Dimension::Angle, values, "沉头全角")?;
        },
        LinearPocketPattern { depth, spacing, .. } => {
            resolve_parameter(depth, ParameterUnit::Millimeter, super::expression::Dimension::Length, values, "切除深度")?;
            resolve_parameter(spacing, ParameterUnit::Millimeter, super::expression::Dimension::Length, values, "阵列间距")?;
        },
        Fillet { radius, .. } => resolve_parameter(radius, ParameterUnit::Millimeter, super::expression::Dimension::Length, values, "圆角半径")?,
        Chamfer { distance, .. } => resolve_parameter(distance, ParameterUnit::Millimeter, super::expression::Dimension::Length, values, "倒角距离")?,
        Shell { thickness, .. } => resolve_parameter(thickness, ParameterUnit::Millimeter, super::expression::Dimension::Length, values, "抽壳壁厚")?,
        Sketch { sketch } => {
            for constraint in &mut sketch.constraints {
                if matches!(constraint.value.as_ref(), Some(ParameterValue::Expression(_))) {
                    let (unit, dimension, label) = match constraint.kind {
                        SketchConstraintKind::Angle => (ParameterUnit::Radian, super::expression::Dimension::Angle, "草图角度约束"),
                        SketchConstraintKind::Distance | SketchConstraintKind::Radius | SketchConstraintKind::Diameter =>
                            (ParameterUnit::Millimeter, super::expression::Dimension::Length, "草图尺寸约束"),
                        _ => return Err(format!("几何约束 '{}' 不允许驱动数值表达式。", constraint.id)),
                    };
                    resolve_parameter(constraint.value.as_mut().expect("checked Some"), unit, dimension, values, label)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Compatibility projection for legacy single-solid consumers.
pub fn recompute_document_with_cache(
    document: &CadDocument,
    cache: &mut FeatureOutputCache,
) -> Result<Solid, String> {
    let mut bodies = recompute_document_bodies_with_cache(document, cache)?;
    if bodies.len() != 1 {
        return Err(format!(
            "当前单实体接口要求恰好一个有末端实体的 Body，实际为 {}；请使用 recompute_document_bodies_with_cache。",
            bodies.len()
        ));
    }
    bodies.into_values().next().ok_or_else(|| "文档没有可输出的 Body 实体。".into())
}

/// Stateless compatibility entry point.
pub fn recompute_document(document: &CadDocument) -> Result<Solid, String> {
    recompute_document_with_cache(document, &mut FeatureOutputCache::default())
}


fn evaluate_revolve(
    feature: &FeatureNode,
    inputs: &HashMap<FeatureId, FeatureOutput>,
    kernel: &dyn CadKernel,
) -> Result<FeatureOutput, String> {
    let FeatureDefinition::Revolve { profile, axis, angle } = &feature.definition else {
        return Err(format!("Feature '{}' is not a Revolve.", feature.id.0));
    };
    let angle_radians = match angle {
        ParameterValue::Scalar { value, unit: ParameterUnit::Degree }
            if value.is_finite() && *value > 0.0 => value.to_radians(),
        ParameterValue::Scalar { value, unit: ParameterUnit::Radian }
            if value.is_finite() && *value > 0.0 => *value,
        ParameterValue::Expression(_) => {
            return Err("旋转角度表达式必须先由参数表达式系统求值。".into());
        }
        _ => return Err("旋转角度必须是有效的正角度参数。".into()),
    };
    let sketch = match inputs.get(profile) {
        Some(FeatureOutput::Sketch(sketch)) => sketch,
        Some(FeatureOutput::Solid(_)) => return Err("旋转输入必须是草图。".into()),
        None => return Err(format!("旋转引用的草图 '{}' 尚未求值。", profile.0)),
    };
    let (axis_origin, axis_direction) = if let Some(local) = &axis.sketch_local {
        local.validate()?;
        let (origin, u, v, _) = sketch.plane.frame()?;
        (
            [
                origin[0] + u[0] * local.origin[0] + v[0] * local.origin[1],
                origin[1] + u[1] * local.origin[0] + v[1] * local.origin[1],
                origin[2] + u[2] * local.origin[0] + v[2] * local.origin[1],
            ],
            [
                u[0] * local.direction[0] + v[0] * local.direction[1],
                u[1] * local.direction[0] + v[1] * local.direction[1],
                u[2] * local.direction[0] + v[2] * local.direction[1],
            ],
        )
    } else { (axis.origin, axis.direction) };
    Ok(FeatureOutput::Solid(kernel.revolve_sketch(sketch, axis_origin, axis_direction, angle_radians)?))
}



fn evaluate_hole(
    feature: &FeatureNode,
    inputs: &HashMap<FeatureId, FeatureOutput>,
    kernel: &dyn CadKernel,
) -> Result<FeatureOutput, String> {
    let FeatureDefinition::Hole { target, plane, center, diameter, depth, extent, termination_face } = &feature.definition else {
        return Err(format!("Feature '{}' is not a Hole.", feature.id.0));
    };
    if center.iter().any(|value| !value.is_finite()) {
        return Err("Hole center coordinates must be finite.".into());
    }
    let diameter_mm = match diameter {
        ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter }
            if value.is_finite() && *value > 0.0 => *value,
        _ => return Err("Hole diameter must be a positive millimeter value.".into()),
    };
    let depth_mm = match depth {
        ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter }
            if value.is_finite() && *value > 0.0 => *value,
        _ => return Err("Hole depth must be a positive millimeter value.".into()),
    };
    let target_solid = match inputs.get(target) {
        Some(FeatureOutput::Solid(solid)) => solid,
        Some(FeatureOutput::Sketch(_)) => return Err("Hole target must be a solid feature.".into()),
        None => return Err(format!("Hole target '{}' has not been evaluated.", target.0)),
    };
    let (effective_extent, effective_depth) = match extent {
        PocketExtent::UpToFace => {
            let reference = termination_face.as_ref().ok_or("Up To Face Hole 缺少终止面引用。")?;
            let face = resolve_face_reference(target, target_solid, reference)
                .map_err(|error| format!("Up To Face Hole 终止面无法解析：{error}"))?;
            (PocketExtent::Blind, pocket_distance_to_planar_face(target_solid, &SketchDefinition {
                plane: plane.clone(), entities: Vec::new(), constraints: Vec::new(),
            }, &face)?)
        }
        other => (*other, depth_mm),
    };
    let sketch = SketchDefinition {
        plane: plane.clone(),
        entities: vec![SketchEntity {
            id: "hole-profile".into(),
            geometry: SketchEntityGeometry::Circle {
                center: *center,
                radius: ParameterValue::Scalar {
                    value: diameter_mm * 0.5,
                    unit: ParameterUnit::Millimeter,
                },
            },
        }],
        constraints: Vec::new(),
    };
    sketch.validate()?;
    Ok(FeatureOutput::Solid(kernel.pocket_sketch(target_solid, &sketch, effective_depth, effective_extent)?))
}

fn evaluate_counterbore(
    feature: &FeatureNode,
    inputs: &HashMap<FeatureId, FeatureOutput>,
    kernel: &dyn CadKernel,
) -> Result<FeatureOutput, String> {
    let FeatureDefinition::Counterbore { target, plane, center, diameter, depth } = &feature.definition else {
        return Err(format!("Feature '{}' is not a Counterbore.", feature.id.0));
    };
    if center.iter().any(|value| !value.is_finite()) {
        return Err("Counterbore center coordinates must be finite.".into());
    }
    let diameter_mm = match diameter {
        ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter }
            if value.is_finite() && *value > 0.0 => *value,
        _ => return Err("Counterbore diameter must be a positive millimeter value.".into()),
    };
    let depth_mm = match depth {
        ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter }
            if value.is_finite() && *value > 0.0 => *value,
        _ => return Err("Counterbore depth must be a positive millimeter value.".into()),
    };
    let target_solid = match inputs.get(target) {
        Some(FeatureOutput::Solid(solid)) => solid,
        Some(FeatureOutput::Sketch(_)) => return Err("Counterbore target must be a solid feature.".into()),
        None => return Err(format!("Counterbore target '{}' has not been evaluated.", target.0)),
    };
    let sketch = SketchDefinition {
        plane: plane.clone(),
        entities: vec![SketchEntity {
            id: "counterbore-profile".into(),
            geometry: SketchEntityGeometry::Circle {
                center: *center,
                radius: ParameterValue::Scalar {
                    value: diameter_mm * 0.5,
                    unit: ParameterUnit::Millimeter,
                },
            },
        }],
        constraints: Vec::new(),
    };
    sketch.validate()?;
    let solid = kernel.pocket_sketch(target_solid, &sketch, depth_mm, PocketExtent::Blind)?;
    if !solid.is_valid() || !solid.volume().is_finite() || solid.volume() <= 0.0 {
        return Err("OCCT Counterbore did not produce a valid positive-volume B-Rep.".into());
    }
    Ok(FeatureOutput::Solid(solid))
}

/// Evaluate a true conical countersink cutter by revolving a trapezoidal
/// radial/axial section around the pilot-hole axis, then subtracting it with OCCT.
fn evaluate_countersink(
    feature: &FeatureNode,
    inputs: &HashMap<FeatureId, FeatureOutput>,
    kernel: &dyn CadKernel,
) -> Result<FeatureOutput, String> {
    let FeatureDefinition::Countersink {
        target, plane, center, hole_diameter, hole_depth, outer_diameter, included_angle,
    } = &feature.definition else {
        return Err(format!("Feature '{}' is not a Countersink.", feature.id.0));
    };
    if center.iter().any(|value| !value.is_finite()) {
        return Err("Countersink center coordinates must be finite.".into());
    }
    let scalar_mm = |value: &ParameterValue, label: &str| -> Result<f64, String> {
        match value {
            ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter }
                if value.is_finite() && *value > 0.0 => Ok(*value),
            _ => Err(format!("Countersink {label} must be a positive millimeter scalar.")),
        }
    };
    let hole_diameter_mm = scalar_mm(hole_diameter, "pilot-hole diameter")?;
    let hole_depth_mm = scalar_mm(hole_depth, "pilot-hole depth")?;
    let outer_diameter_mm = scalar_mm(outer_diameter, "outer diameter")?;
    let angle_degrees = match included_angle {
        ParameterValue::Scalar { value, unit: ParameterUnit::Degree }
            if value.is_finite() && (0.0 < *value && *value < 180.0) => *value,
        _ => return Err("Countersink included angle must be a degree scalar between 0° and 180°.".into()),
    };
    if outer_diameter_mm <= hole_diameter_mm + 1.0e-9 {
        return Err("Countersink outer diameter must exceed pilot-hole diameter.".into());
    }
    let target_solid = match inputs.get(target) {
        Some(FeatureOutput::Solid(solid)) => solid,
        Some(FeatureOutput::Sketch(_)) => return Err("Countersink target must be a solid Hole feature.".into()),
        None => return Err(format!("Countersink target '{}' has not been evaluated.", target.0)),
    };
    let (origin, u_axis, v_axis, normal) = plane.frame()?;
    let center_world = [
        origin[0] + u_axis[0] * center[0] + v_axis[0] * center[1],
        origin[1] + u_axis[1] * center[0] + v_axis[1] * center[1],
        origin[2] + u_axis[2] * center[0] + v_axis[2] * center[1],
    ];
    let axis_direction = [-normal[0], -normal[1], -normal[2]];
    let radial_frame = SketchPlane::Placed {
        origin: center_world,
        u_axis,
        v_axis: axis_direction,
    };
    let axial_depth = (outer_diameter_mm - hole_diameter_mm) * 0.5
        / (angle_degrees.to_radians() * 0.5).tan();
    if !axial_depth.is_finite() || axial_depth <= 0.0 || axial_depth >= hole_depth_mm - 1.0e-9 {
        return Err(format!(
            "Countersink cone depth {:.6} mm must be less than pilot-hole depth {:.6} mm.",
            axial_depth, hole_depth_mm
        ));
    }
    let outer_radius = outer_diameter_mm * 0.5;
    let hole_radius = hole_diameter_mm * 0.5;
    let points = [
        [0.0, 0.0],
        [outer_radius, 0.0],
        [hole_radius, axial_depth],
        [0.0, axial_depth],
    ];
    let mut entities = Vec::with_capacity(4);
    for index in 0..4 {
        entities.push(SketchEntity {
            id: format!("countersink-section-{index}"),
            geometry: SketchEntityGeometry::Line {
                start: points[index],
                end: points[(index + 1) % 4],
            },
        });
    }
    let section = SketchDefinition {
        plane: radial_frame,
        entities,
        constraints: Vec::new(),
    };
    section.validate()?;
    let cutter = kernel.revolve_sketch(
        &section, center_world, axis_direction, std::f64::consts::TAU,
    )?;
    if !cutter.is_valid() || !cutter.volume().is_finite() || cutter.volume() <= 0.0 {
        return Err("OCCT Countersink revolve did not produce a valid positive-volume cutter.".into());
    }
    let result = kernel.boolean_solids(target_solid, &cutter, BooleanOperation::Cut)?;
    if !result.is_valid() || !result.volume().is_finite() || result.volume() <= 0.0
        || result.volume() >= target_solid.volume() {
        return Err("OCCT Countersink Boolean cut did not produce a valid reduced B-Rep.".into());
    }
    Ok(FeatureOutput::Solid(result))
}

fn evaluate_pocket(
    feature: &FeatureNode,
    inputs: &HashMap<FeatureId, FeatureOutput>,
    kernel: &dyn CadKernel,
) -> Result<FeatureOutput, String> {
    let FeatureDefinition::Pocket { target, profile, depth, extent, termination_face } = &feature.definition else {
        return Err(format!("Feature '{}' is not a Pocket.", feature.id.0));
    };
    let depth_mm = match depth {
        ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter }
            if value.is_finite() && *value > 0.0 => *value,
        ParameterValue::Scalar { .. } => return Err("Pocket 深度必须是有效的毫米数值参数。".into()),
        ParameterValue::Expression(_) => return Err("Pocket 深度表达式必须先由参数表达式系统求值。".into()),
        _ => return Err("Pocket 深度必须是数值参数。".into()),
    };
    let target_solid = match inputs.get(target) {
        Some(FeatureOutput::Solid(solid)) => solid,
        Some(FeatureOutput::Sketch(_)) => return Err("Pocket 目标必须是实体输出。".into()),
        None => return Err(format!("Pocket 目标实体 '{}' 尚未求值。", target.0)),
    };
    let sketch = match inputs.get(profile) {
        Some(FeatureOutput::Sketch(sketch)) => sketch,
        Some(FeatureOutput::Solid(_)) => return Err("Pocket 轮廓输入必须是草图。".into()),
        None => return Err(format!("Pocket 草图 '{}' 尚未求值。", profile.0)),
    };
    let (effective_extent, effective_depth) = match extent {
        PocketExtent::UpToFace => {
            let reference = termination_face.as_ref().ok_or("Up To Face Pocket 缺少终止面引用。")?;
            let face = resolve_face_reference(target, target_solid, reference)
                .map_err(|error| format!("Up To Face 终止面无法解析：{error}"))?;
            (PocketExtent::Blind, pocket_distance_to_planar_face(target_solid, sketch, &face)?)
        }
        other => (*other, depth_mm),
    };
    Ok(FeatureOutput::Solid(kernel.pocket_sketch(target_solid, sketch, effective_depth, effective_extent)?))
}

fn pocket_distance_to_planar_face(target: &Solid, sketch: &SketchDefinition, face: &Face) -> Result<f64, String> {
    let surface = face.surface().ok_or("Up To Face 终止面无法读取 OCCT 曲面。")?;
    if surface.kind != SurfaceKind::Plane {
        return Err("Up To Face 当前仅支持平面终止面；不将曲面近似为平面。".into());
    }
    let (origin, _, _, normal) = sketch.plane.frame()?;
    let mut start = DVec3::from_array(origin);
    let [minimum, maximum] = target.bounding_box();
    let mut direction = -DVec3::from_array(normal).normalize();
    if matches!(&sketch.plane, SketchPlane::GlobalYz | SketchPlane::GlobalZx) {
        direction = -direction;
    }
    if matches!(&sketch.plane, SketchPlane::GlobalXy) {
        start.z = maximum.z;
    }
    let face_normal = surface.axis_z.normalize();
    if !face_normal.is_finite() || face_normal.length_squared() <= 1.0e-20
        || direction.dot(face_normal).abs() < 1.0 - 1.0e-7 {
        return Err("Up To Face 终止面必须与 Pocket 切除方向平行。".into());
    }
    let distance = (surface.origin - start).dot(direction);
    let tolerance = (maximum - minimum).length().max(1.0) * 1.0e-8;
    if !distance.is_finite() || distance <= tolerance || distance > 1.0e6 {
        return Err(format!("Up To Face 终止面不在切除方向前方或距离无效：{distance:.6} mm。"));
    }
    Ok(distance)
}


fn evaluate_linear_pocket_pattern(feature: &FeatureNode, inputs: &HashMap<FeatureId, FeatureOutput>, kernel: &dyn CadKernel) -> Result<FeatureOutput, String> {
    let FeatureDefinition::LinearPocketPattern { target, profile, depth, count, spacing, direction } = &feature.definition else {
        return Err(format!("Feature '{}' is not a Linear Pocket Pattern.", feature.id.0));
    };
    let depth_mm = match depth { ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter } if value.is_finite() && *value > 0.0 => *value, _ => return Err("线性阵列 Pocket 深度必须是正的毫米数值。".into()) };
    let spacing_mm = match spacing { ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter } if value.is_finite() && *value > 0.0 => *value, _ => return Err("线性阵列间距必须是正的毫米数值。".into()) };
    if !(2..=128).contains(count) || direction.iter().any(|v| !v.is_finite()) || (direction[0].hypot(direction[1]) - 1.0).abs() > 1.0e-6 {
        return Err("线性阵列参数无效：数量须为 2–128，方向必须是归一化 XY 向量。".into());
    }
    let mut solid = match inputs.get(target) { Some(FeatureOutput::Solid(s)) => s.clone(), Some(FeatureOutput::Sketch(_)) => return Err("线性阵列目标必须是实体。".into()), None => return Err(format!("线性阵列目标 '{}' 尚未求值。", target.0)) };
    let seed = match inputs.get(profile) { Some(FeatureOutput::Sketch(s)) => s, Some(FeatureOutput::Solid(_)) => return Err("线性阵列轮廓必须是草图。".into()), None => return Err(format!("线性阵列草图 '{}' 尚未求值。", profile.0)) };
    for index in 0..*count {
        let offset = [direction[0] * spacing_mm * index as f64, direction[1] * spacing_mm * index as f64];
        let sketch = translate_pattern_sketch(seed, offset);
        solid = kernel.pocket_sketch(&solid, &sketch, depth_mm, PocketExtent::Blind).map_err(|error| format!("线性阵列第 {} 个实例切除失败：{}", index + 1, error))?;
    }
    Ok(FeatureOutput::Solid(solid))
}

fn translate_pattern_sketch(source: &SketchDefinition, offset: [f64; 2]) -> SketchDefinition {
    let mut sketch = source.clone();
    for entity in &mut sketch.entities {
        match &mut entity.geometry {
            SketchEntityGeometry::Point { position } => { position[0] += offset[0]; position[1] += offset[1]; }
            SketchEntityGeometry::Line { start, end } => { start[0] += offset[0]; start[1] += offset[1]; end[0] += offset[0]; end[1] += offset[1]; }
            SketchEntityGeometry::Circle { center, .. } | SketchEntityGeometry::Arc { center, .. } => { center[0] += offset[0]; center[1] += offset[1]; }
        }
    }
    // Preserve entity and constraint IDs: constraints refer to the seed sketch's
    // stable local entity IDs, and a translated transient copy must keep them.
    sketch
}

fn evaluate_circular_pocket_pattern(feature: &FeatureNode, inputs: &HashMap<FeatureId, FeatureOutput>, kernel: &dyn CadKernel) -> Result<FeatureOutput, String> {
    let FeatureDefinition::CircularPocketPattern { target, profile, depth, count, center } = &feature.definition else {
        return Err(format!("Feature '{}' is not a Circular Pocket Pattern.", feature.id.0));
    };
    let depth_mm = match depth { ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter } if value.is_finite() && *value > 0.0 => *value, _ => return Err("圆周阵列 Pocket 深度必须是正的毫米数值。".into()) };
    if !(2..=128).contains(count) || center.iter().any(|value| !value.is_finite()) {
        return Err("圆周阵列参数无效：数量须为 2–128，中心坐标必须有限。".into());
    }
    let mut solid = match inputs.get(target) { Some(FeatureOutput::Solid(s)) => s.clone(), Some(FeatureOutput::Sketch(_)) => return Err("圆周阵列目标必须是实体。".into()), None => return Err(format!("圆周阵列目标 '{}' 尚未求值。", target.0)) };
    let seed = match inputs.get(profile) { Some(FeatureOutput::Sketch(s)) => s, Some(FeatureOutput::Solid(_)) => return Err("圆周阵列轮廓必须是草图。".into()), None => return Err(format!("圆周阵列草图 '{}' 尚未求值。", profile.0)) };
    for index in 0..*count {
        let angle = std::f64::consts::TAU * index as f64 / *count as f64;
        let sketch = rotate_pattern_sketch(seed, *center, angle);
        solid = kernel.pocket_sketch(&solid, &sketch, depth_mm, PocketExtent::Blind).map_err(|error| format!("圆周阵列第 {} 个实例切除失败：{}", index + 1, error))?;
    }
    Ok(FeatureOutput::Solid(solid))
}

fn rotate_pattern_sketch(source: &SketchDefinition, center: [f64; 2], angle: f64) -> SketchDefinition {
    let mut sketch = source.clone();
    let (sin, cos) = angle.sin_cos();
    let rotate = |point: &mut [f64; 2]| {
        let x = point[0] - center[0]; let y = point[1] - center[1];
        point[0] = center[0] + x * cos - y * sin;
        point[1] = center[1] + x * sin + y * cos;
    };
    for entity in &mut sketch.entities {
        match &mut entity.geometry {
            SketchEntityGeometry::Point { position } => rotate(position),
            SketchEntityGeometry::Line { start, end } => { rotate(start); rotate(end); }
            SketchEntityGeometry::Circle { center: point, .. } => rotate(point),
            SketchEntityGeometry::Arc { center: point, start_angle, end_angle, .. } => {
                rotate(point);
                *start_angle += angle;
                *end_angle += angle;
            }
        }
    }
    sketch
}

fn evaluate_loft(
    feature: &FeatureNode,
    inputs: &HashMap<FeatureId, FeatureOutput>,
    kernel: &dyn CadKernel,
) -> Result<FeatureOutput, String> {
    let FeatureDefinition::Loft { profiles, offsets, ruled } = &feature.definition else {
        return Err(format!("Feature '{}' is not a Loft.", feature.id.0));
    };
    let mut sketches = Vec::with_capacity(profiles.len());
    for profile in profiles {
        match inputs.get(profile) {
            Some(FeatureOutput::Sketch(sketch)) => sketches.push(sketch.clone()),
            Some(FeatureOutput::Solid(_)) => return Err(format!("Loft profile '{}' must be a Sketch.", profile.0)),
            None => return Err(format!("Loft profile '{}' has not been evaluated.", profile.0)),
        }
    }
    Ok(FeatureOutput::Solid(kernel.loft_sketches(&sketches, offsets, *ruled)?))
}

fn evaluate_sweep(
    feature: &FeatureNode,
    inputs: &HashMap<FeatureId, FeatureOutput>,
    kernel: &dyn CadKernel,
) -> Result<FeatureOutput, String> {
    let FeatureDefinition::Sweep { profile, path } = &feature.definition else {
        return Err(format!("Feature '{}' is not a Sweep.", feature.id.0));
    };
    let profile_sketch = match inputs.get(profile) {
        Some(FeatureOutput::Sketch(sketch)) => sketch,
        Some(FeatureOutput::Solid(_)) => return Err("Sweep 截面输入必须是草图。".into()),
        None => return Err(format!("Sweep 截面草图 '{}' 尚未求值。", profile.0)),
    };
    let path_sketch = match inputs.get(path) {
        Some(FeatureOutput::Sketch(sketch)) => sketch,
        Some(FeatureOutput::Solid(_)) => return Err("Sweep 路径输入必须是草图。".into()),
        None => return Err(format!("Sweep 路径草图 '{}' 尚未求值。", path.0)),
    };
    Ok(FeatureOutput::Solid(kernel.sweep_sketches(profile_sketch, path_sketch)?))
}

fn evaluate_boolean(
    feature: &FeatureNode,
    inputs: &HashMap<FeatureId, FeatureOutput>,
    kernel: &dyn CadKernel,
) -> Result<FeatureOutput, String> {
    let FeatureDefinition::Boolean { target, tool, operation } = &feature.definition else {
        return Err(format!("Feature '{}' is not a Boolean.", feature.id.0));
    };
    let target_solid = match inputs.get(target) {
        Some(FeatureOutput::Solid(solid)) => solid,
        Some(FeatureOutput::Sketch(_)) => return Err("Boolean target must be a solid.".into()),
        None => return Err(format!("Boolean target '{}' has not been evaluated.", target.0)),
    };
    let tool_solid = match inputs.get(tool) {
        Some(FeatureOutput::Solid(solid)) => solid,
        Some(FeatureOutput::Sketch(_)) => return Err("Boolean tool must be a solid.".into()),
        None => return Err(format!("Boolean tool '{}' has not been evaluated.", tool.0)),
    };
    Ok(FeatureOutput::Solid(kernel.boolean_solids(target_solid, tool_solid, *operation)?))
}

fn evaluate_fillet(
    feature: &FeatureNode,
    inputs: &HashMap<FeatureId, FeatureOutput>,
    kernel: &dyn CadKernel,
) -> Result<FeatureOutput, String> {
    let FeatureDefinition::Fillet { source, radius, edges } = &feature.definition else {
        return Err(format!("Feature '{}' is not a Fillet.", feature.id.0));
    };
    let radius_mm = match radius {
        ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter }
            if value.is_finite() && *value > 0.0 => *value,
        ParameterValue::Scalar { .. } => return Err("Fillet 半径必须是有效的毫米数值参数。".into()),
        ParameterValue::Expression(_) => return Err("Fillet 半径表达式必须先由参数表达式系统求值。".into()),
        _ => return Err("Fillet 半径必须是数值参数。".into()),
    };
    let source_solid = match inputs.get(source) {
        Some(FeatureOutput::Solid(solid)) => solid,
        Some(FeatureOutput::Sketch(_)) => return Err("Fillet 源必须是实体输出。".into()),
        None => return Err(format!("Fillet 源实体 '{}' 尚未求值。", source.0)),
    };
    let resolved = resolve_edge_references(source, source_solid, edges)
        .map_err(|error| format!(
            "Feature '{}' Fillet topology references are stale or ambiguous against source '{}'; no edge was guessed or partially selected: {error}",
            feature.id.0, source.0,
        ))?;
    Ok(FeatureOutput::Solid(kernel.fillet_edges(source_solid, &resolved, radius_mm)?))
}

fn evaluate_shell(feature: &FeatureNode, inputs: &HashMap<FeatureId, FeatureOutput>, kernel: &dyn CadKernel) -> Result<FeatureOutput, String> {
    let FeatureDefinition::Shell { source, thickness, faces } = &feature.definition else { return Err(format!("Feature '{}' is not a Shell.", feature.id.0)); };
    let thickness_mm = match thickness { ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter } if value.is_finite() && value.abs() > 1.0e-9 => *value, ParameterValue::Expression(_) => return Err("Shell 壁厚表达式尚未求值。".into()), _ => return Err("Shell 壁厚必须是非零毫米数值。".into()) };
    let source_solid = match inputs.get(source) { Some(FeatureOutput::Solid(solid)) => solid, Some(FeatureOutput::Sketch(_)) => return Err("Shell 源必须是实体输出。".into()), None => return Err(format!("Shell 源实体 '{}' 尚未求值。", source.0)) };
    let resolved = resolve_face_references(source, source_solid, faces)
        .map_err(|error| format!(
            "Feature '{}' Shell face references are stale or ambiguous against source '{}'; the complete opening-face selection was rejected: {error}",
            feature.id.0, source.0,
        ))?;
    Ok(FeatureOutput::Solid(kernel.shell_faces(source_solid, &resolved, thickness_mm)?))
}

fn evaluate_chamfer(
    feature: &FeatureNode,
    inputs: &HashMap<FeatureId, FeatureOutput>,
    kernel: &dyn CadKernel,
) -> Result<FeatureOutput, String> {
    let FeatureDefinition::Chamfer { source, distance, edges } = &feature.definition else {
        return Err(format!("Feature '{}' is not a Chamfer.", feature.id.0));
    };
    let distance_mm = match distance {
        ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter }
            if value.is_finite() && *value > 0.0 => *value,
        ParameterValue::Scalar { .. } => return Err("Chamfer 距离必须是有效的毫米数值参数。".into()),
        ParameterValue::Expression(_) => return Err("Chamfer 距离表达式必须先由参数表达式系统求值。".into()),
        _ => return Err("Chamfer 距离必须是数值参数。".into()),
    };
    let source_solid = match inputs.get(source) {
        Some(FeatureOutput::Solid(solid)) => solid,
        Some(FeatureOutput::Sketch(_)) => return Err("Chamfer 源必须是实体输出。".into()),
        None => return Err(format!("Chamfer 源实体 '{}' 尚未求值。", source.0)),
    };
    let resolved = resolve_edge_references(source, source_solid, edges)
        .map_err(|error| format!(
            "Feature '{}' Chamfer topology references are stale or ambiguous against source '{}'; no edge was guessed or partially selected: {error}",
            feature.id.0, source.0,
        ))?;
    Ok(FeatureOutput::Solid(kernel.chamfer_edges(source_solid, &resolved, distance_mm)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{
        document::{Body, CadLengthUnit, FeatureState},
        feature::{AxisReference, BodyId},
        topology::capture_edge_reference,
        sketch::{SketchEntity, SketchEntityGeometry, SketchPlane},
    };


    #[test]
    fn feature_output_cache_clone_preserves_occt_tshape_and_builder_history() {
        use cadrum::{DVec3, Solid};
        let source = Solid::cube(DVec3::ZERO, DVec3::splat(20.0));
        let result = source.fillet_edges(1.0, std::iter::once(source.iter_edge().next().unwrap())).unwrap();
        let expected_history = result.iter_history().collect::<Vec<_>>();
        let expected_id = result.id();
        let feature_id = FeatureId::new("cache-history-solid");
        let mut cache = FeatureOutputCache::default();
        cache.entries.insert(feature_id.clone(), CachedFeatureOutput {
            fingerprint: 42,
            output: FeatureOutput::Solid(result),
        });

        let cloned = cache.clone();
        let cloned_solid = cloned.get_solid(&feature_id).unwrap();
        assert_eq!(cloned_solid.id(), expected_id, "cache snapshots must preserve exact TShape identity");
        assert_eq!(cloned_solid.iter_history().collect::<Vec<_>>(), expected_history,
            "cache snapshots must preserve OCCT Builder History tokens");
    }

    #[test]
    fn target_only_recompute_updates_one_feature_and_retains_downstream_cache_entries() {
        let body_id = BodyId::new("body-target-only");
        let sketch_id = FeatureId::new("sketch-target-only");
        let extrude_id = FeatureId::new("extrude-target-only");
        let sketch = SketchDefinition {
            plane: SketchPlane::GlobalXy,
            entities: vec![
                SketchEntity { id: "a".into(), geometry: SketchEntityGeometry::Line { start: [0.0, 0.0], end: [10.0, 0.0] } },
                SketchEntity { id: "b".into(), geometry: SketchEntityGeometry::Line { start: [10.0, 0.0], end: [10.0, 10.0] } },
                SketchEntity { id: "c".into(), geometry: SketchEntityGeometry::Line { start: [10.0, 10.0], end: [0.0, 10.0] } },
                SketchEntity { id: "d".into(), geometry: SketchEntityGeometry::Line { start: [0.0, 10.0], end: [0.0, 0.0] } },
            ], constraints: Vec::new(),
        };
        let mut document = CadDocument::new("doc-target-only", "Target only", CadLengthUnit::Millimeter);
        document.bodies.insert(body_id.clone(), Body { id: body_id.clone(), name: "Body".into(), tip: Some(extrude_id.clone()) });
        document.features.insert(sketch_id.clone(), FeatureNode {
            id: sketch_id.clone(), body: body_id.clone(), name: "Sketch".into(),
            definition: FeatureDefinition::Sketch { sketch }, suppressed: false,
            state: FeatureState::UpToDate, last_error: None,
        });
        document.features.insert(extrude_id.clone(), FeatureNode {
            id: extrude_id.clone(), body: body_id, name: "Extrude".into(),
            definition: FeatureDefinition::Extrude {
                profile: sketch_id, distance: ParameterValue::Scalar { value: 5.0, unit: ParameterUnit::Millimeter }, symmetric: false,
            }, suppressed: false, state: FeatureState::UpToDate, last_error: None,
        });
        let mut cache = FeatureOutputCache::default();
        recompute_document_bodies_with_cache(&document, &mut cache).unwrap();
        let old_volume = cache.get_solid(&extrude_id).unwrap().volume();
        if let FeatureDefinition::Extrude { distance, .. } = &mut document.features.get_mut(&extrude_id).unwrap().definition {
            *distance = ParameterValue::Scalar { value: 9.0, unit: ParameterUnit::Millimeter };
        }
        document.features.get_mut(&extrude_id).unwrap().state = FeatureState::Dirty;
        recompute_feature_output_with_cache(&document, &extrude_id, &mut cache).unwrap();
        let new_volume = cache.get_solid(&extrude_id).unwrap().volume();
        assert!(new_volume > old_volume);
        assert_eq!(cache.get_solid(&extrude_id).map(Solid::volume), Some(new_volume));
    }

    #[test]
    fn feature_output_clone_preserves_occt_builder_history() {
        use glam::DVec3;

        let source = Solid::cube(DVec3::ZERO, DVec3::splat(10.0));
        let selected = source.iter_edge().next().expect("cube has edges");
        let result = source.fillet_edges(1.0, [selected]).expect("valid fillet");
        let expected: Vec<_> = result.iter_history().collect();
        assert!(!expected.is_empty(), "Fillet should carry OCCT builder history");

        let output = FeatureOutput::Solid(result);
        let mut cache = FeatureOutputCache::default();
        let feature_id = FeatureId::new("history-cache-output");
        cache.entries.insert(feature_id.clone(), CachedFeatureOutput { fingerprint: 7, output });
        let cloned_cache = cache.clone();
        assert_eq!(cloned_cache.get_solid(&feature_id).unwrap().iter_history().collect::<Vec<_>>(), expected,
            "cloning the FeatureOutputCache must not discard exact OCCT topology lineage");
    }

    #[test]
    fn feature_output_cache_exposes_solid_and_rejects_sketch_as_solid() {
        let feature_id = FeatureId::new("cached-solid");
        let sketch_id = FeatureId::new("cached-sketch");
        let sketch = SketchDefinition {
            plane: SketchPlane::GlobalXy,
            entities: vec![
                SketchEntity { id: "a".into(), geometry: SketchEntityGeometry::Line { start: [0.0, 0.0], end: [10.0, 0.0] } },
                SketchEntity { id: "b".into(), geometry: SketchEntityGeometry::Line { start: [10.0, 0.0], end: [10.0, 10.0] } },
                SketchEntity { id: "c".into(), geometry: SketchEntityGeometry::Line { start: [10.0, 10.0], end: [0.0, 10.0] } },
                SketchEntity { id: "d".into(), geometry: SketchEntityGeometry::Line { start: [0.0, 10.0], end: [0.0, 0.0] } },
            ],
            constraints: Vec::new(),
        };
        let solid = CadrumKernel.extrude_sketch(&sketch, 2.0).unwrap();
        let mut cache = FeatureOutputCache::default();
        cache.entries.insert(feature_id.clone(), CachedFeatureOutput {
            fingerprint: 0,
            output: FeatureOutput::Solid(solid.clone()),
        });
        cache.entries.insert(sketch_id.clone(), CachedFeatureOutput {
            fingerprint: 0,
            output: FeatureOutput::Sketch(sketch),
        });

        assert!(cache.get(&feature_id).is_some());
        assert_eq!(cache.get_solid(&feature_id).map(Solid::volume), Some(solid.volume()));
        assert!(cache.get(&sketch_id).is_some());
        assert!(cache.get_solid(&sketch_id).is_none());
        assert!(cache.get(&FeatureId::new("missing")).is_none());
    }

    #[test]
    fn sketch_evaluator_passes_constraint_solved_geometry_to_downstream_features() {
        let sketch = SketchDefinition {
            plane: SketchPlane::GlobalXy,
            entities: vec![SketchEntity {
                id: "base".into(),
                geometry: SketchEntityGeometry::Line {
                    start: [0.0, 0.0],
                    end: [20.0, 3.0],
                },
            }],
            constraints: vec![super::super::sketch::SketchConstraint {
                id: "base-horizontal".into(),
                kind: super::super::sketch::SketchConstraintKind::Horizontal,
                entities: vec!["base".into()],
                value: None,
            }],
        };
        let feature = FeatureNode {
            id: FeatureId::new("sketch-constrained"),
            body: BodyId::new("body-main"),
            name: "Constrained Sketch".into(),
            definition: FeatureDefinition::Sketch { sketch },
            suppressed: false,
            state: FeatureState::UpToDate,
            last_error: None,
        };
        let output = evaluate_sketch(&feature, &HashMap::new(), &CadrumKernel).unwrap();
        let FeatureOutput::Sketch(solved) = output else { panic!("expected solved sketch output"); };
        let SketchEntityGeometry::Line { start, end } = &solved.entities[0].geometry else {
            panic!("expected line geometry");
        };
        assert!((start[1] - end[1]).abs() < 1.0e-6);
    }

    #[test]
    fn sketch_constraint_expressions_resolve_with_dimension_checks() {
        use super::super::sketch::{SketchConstraint, SketchConstraintKind, SketchEntity};
        let values = BTreeMap::from([
            ("wall".to_string(), super::super::expression::ExpressionQuantity {
                value: 12.0, dimension: super::super::expression::Dimension::Length,
            }),
            ("angle".to_string(), super::super::expression::ExpressionQuantity {
                value: std::f64::consts::FRAC_PI_2, dimension: super::super::expression::Dimension::Angle,
            }),
        ]);
        let mut definition = FeatureDefinition::Sketch {
            sketch: SketchDefinition {
                plane: SketchPlane::GlobalXy,
                entities: vec![SketchEntity {
                    id: "circle".into(),
                    geometry: SketchEntityGeometry::Circle {
                        center: [0.0, 0.0],
                        radius: ParameterValue::Scalar { value: 5.0, unit: ParameterUnit::Millimeter },
                    },
                }],
                constraints: vec![
                    SketchConstraint { id: "radius".into(), kind: SketchConstraintKind::Radius,
                        entities: vec!["circle".into()], value: Some(ParameterValue::Expression("wall".into())) },
                    SketchConstraint { id: "angle".into(), kind: SketchConstraintKind::Angle,
                        entities: vec!["a".into(), "b".into()], value: Some(ParameterValue::Expression("angle".into())) },
                ],
            },
        };
        resolve_feature_parameters(&mut definition, &values).unwrap();
        let FeatureDefinition::Sketch { sketch } = definition else { panic!("expected sketch"); };
        assert!(matches!(sketch.constraints[0].value.as_ref(),
            Some(ParameterValue::Scalar { value: 12.0, unit: ParameterUnit::Millimeter })));
        assert!(matches!(sketch.constraints[1].value.as_ref(),
            Some(ParameterValue::Scalar { value, unit: ParameterUnit::Radian }) if (value - std::f64::consts::FRAC_PI_2).abs() < 1.0e-9));
    }

    #[test]
    fn named_parameter_expressions_resolve_to_typed_feature_values() {
        let values = BTreeMap::from([
            ("wall".to_string(), super::super::expression::ExpressionQuantity { value: 12.0, dimension: super::super::expression::Dimension::Length }),
            ("angle".to_string(), super::super::expression::ExpressionQuantity { value: std::f64::consts::PI, dimension: super::super::expression::Dimension::Angle }),
        ]);
        let mut definition = FeatureDefinition::LinearPocketPattern {
            target: FeatureId::new("base"),
            profile: FeatureId::new("profile"),
            depth: ParameterValue::Expression("wall * 2".into()),
            count: 3,
            spacing: ParameterValue::Expression("wall / 3".into()),
            direction: [1.0, 0.0],
        };
        resolve_feature_parameters(&mut definition, &values).unwrap();
        match definition {
            FeatureDefinition::LinearPocketPattern { depth: ParameterValue::Scalar { value: depth, unit: ParameterUnit::Millimeter }, spacing: ParameterValue::Scalar { value: spacing, unit: ParameterUnit::Millimeter }, .. } => {
                assert_eq!(depth, 24.0);
                assert_eq!(spacing, 4.0);
            }
            other => panic!("unexpected resolved definition: {other:?}"),
        }
        let mut revolve = FeatureDefinition::Revolve {
            profile: FeatureId::new("profile"),
            axis: AxisReference { origin: [0.0; 3], direction: [0.0, 1.0, 0.0], sketch_local: None },
            angle: ParameterValue::Expression("angle".into()),
        };
        resolve_feature_parameters(&mut revolve, &values).unwrap();
        assert!(matches!(revolve, FeatureDefinition::Revolve { angle: ParameterValue::Scalar { value, unit: ParameterUnit::Radian }, .. } if (value - std::f64::consts::PI).abs() < 1.0e-12));

        let mut countersink = FeatureDefinition::Countersink {
            target: FeatureId::new("pilot-hole"),
            plane: SketchPlane::GlobalXy,
            center: [0.0, 0.0],
            hole_diameter: ParameterValue::Scalar { value: 4.0, unit: ParameterUnit::Millimeter },
            hole_depth: ParameterValue::Scalar { value: 5.0, unit: ParameterUnit::Millimeter },
            outer_diameter: ParameterValue::Expression("wall / 2".into()),
            included_angle: ParameterValue::Expression("angle / 2".into()),
        };
        resolve_feature_parameters(&mut countersink, &values).unwrap();
        assert!(matches!(
            &countersink,
            FeatureDefinition::Countersink {
                outer_diameter: ParameterValue::Scalar { value: outer, unit: ParameterUnit::Millimeter },
                included_angle: ParameterValue::Scalar { value: angle, unit: ParameterUnit::Degree },
                ..
            } if (*outer - 6.0).abs() < 1.0e-9 && (*angle - 90.0).abs() < 1.0e-9
        ));
        assert!(countersink.validate().is_ok());

        let mut wrong_length = FeatureDefinition::Extrude {
            profile: FeatureId::new("profile"),
            distance: ParameterValue::Expression("angle".into()),
            symmetric: false,
        };
        assert!(resolve_feature_parameters(&mut wrong_length, &values).unwrap_err().contains("要求长度量纲"));
        let mut wrong_angle = FeatureDefinition::Revolve {
            profile: FeatureId::new("profile"),
            axis: AxisReference { origin: [0.0; 3], direction: [0.0, 1.0, 0.0], sketch_local: None },
            angle: ParameterValue::Expression("wall".into()),
        };
        assert!(resolve_feature_parameters(&mut wrong_angle, &values).unwrap_err().contains("要求角度量纲"));
    }

    #[test]
    fn loft_kernel_builds_valid_solid_from_positioned_sketch_sections() {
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
        let sections = vec![square(5.0), square(3.0), square(1.5)];
        let offsets = vec![[0.0, 0.0, 0.0], [0.0, 0.0, 5.0], [0.0, 0.0, 10.0]];
        let solid = CadrumKernel.loft_sketches(&sections, &offsets, false).unwrap();
        assert!(solid.is_valid());
        assert!(solid.volume().is_finite() && solid.volume() > 0.0);
    }

    #[test]
    fn sweep_kernel_builds_valid_solid_from_closed_profile_and_ordered_polyline() {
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
                SketchEntity { id: "path-0".into(), geometry: SketchEntityGeometry::Line { start: [0.0, 0.0], end: [0.0, 5.0] } },
                SketchEntity { id: "path-1".into(), geometry: SketchEntityGeometry::Line { start: [0.0, 5.0], end: [5.0, 5.0] } },
            ],
            constraints: Vec::new(),
        };
        let solid = CadrumKernel.sweep_sketches(&profile, &path).unwrap();
        assert!(solid.is_valid());
        assert!(solid.volume().is_finite() && solid.volume() > 0.0);
    }

    #[test]
    fn boolean_evaluator_executes_union_cut_and_common_in_occt() {
        use super::super::feature::BooleanOperation;

        let target_id = FeatureId::new("boolean-target");
        let tool_id = FeatureId::new("boolean-tool");
        let target = Solid::cube(DVec3::ZERO, DVec3::splat(10.0));
        let tool = Solid::cube(DVec3::splat(5.0), DVec3::splat(15.0));
        let inputs = HashMap::from([
            (target_id.clone(), FeatureOutput::Solid(target)),
            (tool_id.clone(), FeatureOutput::Solid(tool)),
        ]);

        for (operation, expected_volume) in [
            (BooleanOperation::Union, 1875.0),
            (BooleanOperation::Cut, 875.0),
            (BooleanOperation::Common, 125.0),
        ] {
            let feature = FeatureNode {
                id: FeatureId::new(format!("boolean-{operation:?}")),
                body: BodyId::new("body-main"),
                name: format!("{operation:?}"),
                definition: FeatureDefinition::Boolean {
                    target: target_id.clone(),
                    tool: tool_id.clone(),
                    operation,
                },
                suppressed: false,
                state: FeatureState::UpToDate,
                last_error: None,
            };
            let output = evaluate_boolean(&feature, &inputs, &CadrumKernel).unwrap();
            let FeatureOutput::Solid(solid) = output else {
                panic!("Boolean must output an OCCT solid");
            };
            assert!(solid.is_valid(), "{operation:?} returned an invalid B-Rep");
            assert!((solid.volume() - expected_volume).abs() < 1.0e-6,
                "{operation:?} volume mismatch: {}", solid.volume());
        }
    }

    #[test]
    fn fillet_evaluator_resolves_persistent_edge_and_builds_valid_solid() {
        let source_id = FeatureId::new("extrude-main");
        let source_solid = Solid::cube(DVec3::ZERO, DVec3::splat(20.0));
        let reference = capture_edge_reference(source_id.clone(), source_solid.iter_edge().next().unwrap()).unwrap();
        let inputs = HashMap::from([(source_id.clone(), FeatureOutput::Solid(source_solid))]);
        let feature = FeatureNode {
            id: FeatureId::new("fillet-main"),
            body: BodyId::new("body-main"),
            name: "Fillet".into(),
            definition: FeatureDefinition::Fillet {
                source: source_id,
                radius: ParameterValue::Scalar { value: 1.0, unit: ParameterUnit::Millimeter },
                edges: vec![reference],
            },
            suppressed: false,
            state: FeatureState::UpToDate,
            last_error: None,
        };
        let output = evaluate_fillet(&feature, &inputs, &CadrumKernel).unwrap();
        let FeatureOutput::Solid(solid) = output else { panic!("Fillet must output a solid") };
        assert!(solid.is_valid());
        assert!(solid.volume().is_finite() && solid.volume() > 0.0);
    }

    #[test]
    fn chamfer_evaluator_resolves_persistent_edge_and_builds_valid_solid() {
        let source_id = FeatureId::new("extrude-main");
        let source_solid = Solid::cube(DVec3::ZERO, DVec3::splat(20.0));
        let reference = capture_edge_reference(source_id.clone(), source_solid.iter_edge().next().unwrap()).unwrap();
        let inputs = HashMap::from([(source_id.clone(), FeatureOutput::Solid(source_solid))]);
        let feature = FeatureNode {
            id: FeatureId::new("chamfer-main"),
            body: BodyId::new("body-main"),
            name: "Chamfer".into(),
            definition: FeatureDefinition::Chamfer {
                source: source_id,
                distance: ParameterValue::Scalar { value: 1.0, unit: ParameterUnit::Millimeter },
                edges: vec![reference],
            },
            suppressed: false,
            state: FeatureState::UpToDate,
            last_error: None,
        };
        let output = evaluate_chamfer(&feature, &inputs, &CadrumKernel).unwrap();
        let FeatureOutput::Solid(solid) = output else { panic!("Chamfer must output a solid") };
        assert!(solid.is_valid());
        assert!(solid.volume().is_finite() && solid.volume() > 0.0);
    }

    #[test]
    fn feature_output_cache_reuses_unchanged_nodes_and_invalidates_dependents() {
        let body_id = BodyId::new("body-cache");
        let sketch_id = FeatureId::new("sketch-cache");
        let extrude_id = FeatureId::new("extrude-cache");
        let orphan_sketch_id = FeatureId::new("orphan-sketch-cache");
        let sketch = SketchDefinition {
            plane: SketchPlane::GlobalXy,
            entities: vec![
                SketchEntity { id: "bottom".into(), geometry: SketchEntityGeometry::Line { start: [0.0, 0.0], end: [10.0, 0.0] } },
                SketchEntity { id: "right".into(), geometry: SketchEntityGeometry::Line { start: [10.0, 0.0], end: [10.0, 8.0] } },
                SketchEntity { id: "top".into(), geometry: SketchEntityGeometry::Line { start: [10.0, 8.0], end: [0.0, 8.0] } },
                SketchEntity { id: "left".into(), geometry: SketchEntityGeometry::Line { start: [0.0, 8.0], end: [0.0, 0.0] } },
            ],
            constraints: Vec::new(),
        };
        let mut document = CadDocument::new("cache-test", "Cache test", CadLengthUnit::Millimeter);
        document.bodies.insert(body_id.clone(), Body {
            id: body_id.clone(), name: "Body".into(), tip: Some(extrude_id.clone()),
        });
        document.features.insert(sketch_id.clone(), FeatureNode {
            id: sketch_id.clone(), body: body_id.clone(), name: "Sketch".into(),
            definition: FeatureDefinition::Sketch { sketch },
            suppressed: false, state: FeatureState::UpToDate, last_error: None,
        });
        document.features.insert(orphan_sketch_id.clone(), FeatureNode {
            id: orphan_sketch_id.clone(), body: BodyId::new("body-cache"), name: "Unconsumed sketch".into(),
            definition: FeatureDefinition::Sketch { sketch: SketchDefinition {
                plane: SketchPlane::GlobalXy,
                entities: vec![
                    SketchEntity { id: "a".into(), geometry: SketchEntityGeometry::Line { start: [30.0, 0.0], end: [40.0, 0.0] } },
                    SketchEntity { id: "b".into(), geometry: SketchEntityGeometry::Line { start: [40.0, 0.0], end: [40.0, 8.0] } },
                    SketchEntity { id: "c".into(), geometry: SketchEntityGeometry::Line { start: [40.0, 8.0], end: [30.0, 8.0] } },
                    SketchEntity { id: "d".into(), geometry: SketchEntityGeometry::Line { start: [30.0, 8.0], end: [30.0, 0.0] } },
                ],
                constraints: Vec::new(),
            }},
            suppressed: false, state: FeatureState::UpToDate, last_error: None,
        });
        document.features.insert(extrude_id.clone(), FeatureNode {
            id: extrude_id.clone(), body: body_id, name: "Extrude".into(),
            definition: FeatureDefinition::Extrude {
                profile: sketch_id,
                distance: ParameterValue::Scalar { value: 10.0, unit: ParameterUnit::Millimeter },
                symmetric: false,
            },
            suppressed: false, state: FeatureState::UpToDate, last_error: None,
        });

        let mut cache = FeatureOutputCache::default();
        let first = recompute_document_with_cache(&document, &mut cache).unwrap();
        assert!(first.is_valid());
        assert_eq!(cache.stats(), FeatureOutputCacheStats { hits: 0, misses: 3, retained_outputs: 3 });

        let second = recompute_document_with_cache(&document, &mut cache).unwrap();
        assert!(second.is_valid());
        assert_eq!(cache.stats(), FeatureOutputCacheStats { hits: 3, misses: 0, retained_outputs: 3 });

        // A local edit to an unrelated sketch evaluates only that root;
        // the Body's existing OCCT output chain remains reusable.
        if let FeatureDefinition::Sketch { sketch } =
            &mut document.features.get_mut(&orphan_sketch_id).unwrap().definition {
            sketch.plane = SketchPlane::GlobalYz;
        }
        document.features.get_mut(&orphan_sketch_id).unwrap().state = FeatureState::Dirty;
        let locally_updated = recompute_document_bodies_dirty_with_cache(
            &document, &mut cache,
        ).unwrap();
        assert_eq!(locally_updated.len(), 1);
        assert_eq!(cache.stats(), FeatureOutputCacheStats { hits: 2, misses: 1, retained_outputs: 3 });

        // Two dirty roots are coalesced into one dependency closure. The
        // profile's downstream Extrude is evaluated once, not once per root.
        document.features.get_mut(&orphan_sketch_id).unwrap().state = FeatureState::Dirty;
        document.features.get_mut(&sketch_id).unwrap().state = FeatureState::Dirty;
        recompute_document_bodies_dirty_with_cache(&document, &mut cache).unwrap();
        assert_eq!(cache.stats(), FeatureOutputCacheStats {
            hits: 0, misses: 3, retained_outputs: 3,
        });

        let FeatureDefinition::Extrude { distance, .. } =
            &mut document.features.get_mut(&extrude_id).unwrap().definition else {
                panic!("expected Extrude definition");
            };
        *distance = ParameterValue::Scalar { value: 12.0, unit: ParameterUnit::Millimeter };
        let edited = recompute_document_with_cache(&document, &mut cache).unwrap();
        assert!(edited.is_valid());
        assert_eq!(cache.stats(), FeatureOutputCacheStats { hits: 2, misses: 1, retained_outputs: 3 });
        assert!(edited.volume() > second.volume());

        // Suppressed/unreachable outputs must be evicted after a successful
        // recompute so stale OCCT shapes do not accumulate in long sessions.
        document.features.get_mut(&orphan_sketch_id).unwrap().suppressed = true;
        document.features.get_mut(&orphan_sketch_id).unwrap().state = FeatureState::Suppressed;
        recompute_document_with_cache(&document, &mut cache).unwrap();
        assert_eq!(cache.stats(), FeatureOutputCacheStats {
            hits: 2, misses: 0, retained_outputs: 2,
        });

        // Restoring the orphan requires one fresh evaluation; the stable
        // active feature chain remains reusable.
        document.features.get_mut(&orphan_sketch_id).unwrap().suppressed = false;
        document.features.get_mut(&orphan_sketch_id).unwrap().state = FeatureState::Dirty;
        recompute_document_with_cache(&document, &mut cache).unwrap();
        assert_eq!(cache.stats(), FeatureOutputCacheStats {
            hits: 2, misses: 1, retained_outputs: 3,
        });

        let accepted_stats = cache.stats();
        let FeatureDefinition::Extrude { distance, .. } =
            &mut document.features.get_mut(&extrude_id).unwrap().definition else {
                panic!("expected Extrude definition");
            };
        *distance = ParameterValue::Scalar { value: 0.0, unit: ParameterUnit::Millimeter };
        assert!(recompute_document_with_cache(&document, &mut cache).is_err());
        assert_eq!(cache.stats(), accepted_stats);

        cache.clear();
        assert_eq!(cache.stats(), FeatureOutputCacheStats::default());
    }

    #[test]
    fn oblique_placed_sketch_extrudes_as_an_occt_solid_in_its_local_frame() {
        let inv_sqrt2 = std::f64::consts::FRAC_1_SQRT_2;
        let sketch = SketchDefinition {
            plane: SketchPlane::Placed {
                origin: [10.0, 20.0, 30.0],
                u_axis: [inv_sqrt2, inv_sqrt2, 0.0],
                v_axis: [0.0, 0.0, 1.0],
            },
            entities: vec![
                SketchEntity { id: "a".into(), geometry: SketchEntityGeometry::Line { start: [0.0, 0.0], end: [10.0, 0.0] } },
                SketchEntity { id: "b".into(), geometry: SketchEntityGeometry::Line { start: [10.0, 0.0], end: [10.0, 8.0] } },
                SketchEntity { id: "c".into(), geometry: SketchEntityGeometry::Line { start: [10.0, 8.0], end: [0.0, 8.0] } },
                SketchEntity { id: "d".into(), geometry: SketchEntityGeometry::Line { start: [0.0, 8.0], end: [0.0, 0.0] } },
            ],
            constraints: Vec::new(),
        };
        let solid = CadrumKernel.extrude_sketch(&sketch, 12.0).unwrap();
        assert!(solid.is_valid());
        assert!((solid.volume() - 960.0).abs() < 1.0e-6);
        let [minimum, maximum] = solid.bounding_box();
        assert!(minimum.x <= 10.0 + 1.0e-6 && maximum.x > 16.0);
        assert!(minimum.y <= 20.0 + 1.0e-6 && maximum.y > 26.0);
        assert!(minimum.z >= 30.0 - 1.0e-6 && maximum.z >= 38.0 - 1.0e-6);
    }

    #[test]
    fn axis_aligned_datum_plane_extrusions_are_native_occt_solids() {
        for (plane, expected_axis) in [
            (SketchPlane::GlobalXy, DVec3::new(0.0, 0.0, 1.0)),
            (SketchPlane::GlobalYz, DVec3::new(1.0, 0.0, 0.0)),
            (SketchPlane::GlobalZx, DVec3::new(0.0, 1.0, 0.0)),
        ] {
            let sketch = SketchDefinition {
                plane,
                entities: vec![
                    SketchEntity { id: "a".into(), geometry: SketchEntityGeometry::Line { start: [0.0, 0.0], end: [10.0, 0.0] } },
                    SketchEntity { id: "b".into(), geometry: SketchEntityGeometry::Line { start: [10.0, 0.0], end: [10.0, 8.0] } },
                    SketchEntity { id: "c".into(), geometry: SketchEntityGeometry::Line { start: [10.0, 8.0], end: [0.0, 8.0] } },
                    SketchEntity { id: "d".into(), geometry: SketchEntityGeometry::Line { start: [0.0, 8.0], end: [0.0, 0.0] } },
                ],
                constraints: Vec::new(),
            };
            let solid = CadrumKernel.extrude_sketch(&sketch, 12.0).unwrap();
            assert!(solid.is_valid());
            assert!((solid.volume() - 960.0).abs() < 1.0e-6);
            let [minimum, maximum] = solid.bounding_box();
            let extents = maximum - minimum;
            assert!((extents.dot(expected_axis).abs() - 12.0).abs() < 1.0e-6);
        }
    }

    #[test]
    fn revolve_feature_rebuilds_through_the_registered_occt_evaluator() {
        let body_id = BodyId::new("body-main");
        let sketch_id = FeatureId::new("sketch-profile");
        let revolve_id = FeatureId::new("revolve-main");
        let sketch = SketchDefinition {
            plane: SketchPlane::GlobalXy,
            entities: vec![
                SketchEntity { id: "bottom".into(), geometry: SketchEntityGeometry::Line { start: [3.0, 0.0], end: [5.0, 0.0] } },
                SketchEntity { id: "right".into(), geometry: SketchEntityGeometry::Line { start: [5.0, 0.0], end: [5.0, 4.0] } },
                SketchEntity { id: "top".into(), geometry: SketchEntityGeometry::Line { start: [5.0, 4.0], end: [3.0, 4.0] } },
                SketchEntity { id: "left".into(), geometry: SketchEntityGeometry::Line { start: [3.0, 4.0], end: [3.0, 0.0] } },
            ],
            constraints: Vec::new(),
        };
        let mut document = CadDocument::new("revolve-test", "Revolve test", CadLengthUnit::Millimeter);
        document.bodies.insert(body_id.clone(), Body {
            id: body_id.clone(),
            name: "Body".into(),
            tip: Some(revolve_id.clone()),
        });
        document.features.insert(sketch_id.clone(), FeatureNode {
            id: sketch_id.clone(),
            body: body_id.clone(),
            name: "Sketch".into(),
            definition: FeatureDefinition::Sketch { sketch },
            suppressed: false,
            state: FeatureState::UpToDate,
            last_error: None,
        });
        document.features.insert(revolve_id, FeatureNode {
            id: FeatureId::new("revolve-main"),
            body: body_id,
            name: "Revolve".into(),
            definition: FeatureDefinition::Revolve {
                profile: sketch_id,
                axis: AxisReference { origin: [0.0, 0.0, 0.0], direction: [0.0, 1.0, 0.0], sketch_local: None },
                angle: ParameterValue::Scalar { value: 360.0, unit: ParameterUnit::Degree },
            },
            suppressed: false,
            state: FeatureState::UpToDate,
            last_error: None,
        });
        let solid = recompute_document(&document).unwrap();
        assert!(solid.is_valid());
        assert!(solid.volume().is_finite() && solid.volume() > 0.0);
    }

    #[test]
    fn native_hole_evaluator_cuts_occt_solid_and_respects_depth() {
        let target_id = FeatureId::new("base-solid");
        let target = Solid::cube(DVec3::ZERO, DVec3::splat(20.0));
        let original_volume = target.volume();
        let inputs = HashMap::from([(target_id.clone(), FeatureOutput::Solid(target))]);
        let feature = FeatureNode {
            id: FeatureId::new("hole-through-face"),
            body: BodyId::new("body-main"),
            name: "Hole Ø6".into(),
            definition: FeatureDefinition::Hole {
                target: target_id,
                plane: SketchPlane::GlobalXy,
                center: [10.0, 10.0],
                diameter: ParameterValue::Scalar { value: 6.0, unit: ParameterUnit::Millimeter },
                depth: ParameterValue::Scalar { value: 5.0, unit: ParameterUnit::Millimeter },
                extent: PocketExtent::Blind,
                termination_face: None,
            },
            suppressed: false,
            state: FeatureState::Dirty,
            last_error: None,
        };
        let output = evaluate_hole(&feature, &inputs, &CadrumKernel).unwrap();
        let FeatureOutput::Solid(result) = output else { panic!("Hole must produce an OCCT solid"); };
        assert!(result.is_valid());
        assert!(result.volume() < original_volume);
        let expected_removed = std::f64::consts::PI * 3.0_f64.powi(2) * 5.0;
        assert!((original_volume - result.volume() - expected_removed).abs() < 1.0e-3);
    }

    #[test]
    fn native_hole_evaluator_cuts_inward_from_a_placed_side_plane() {
        let target_id = FeatureId::new("side-base");
        let target = Solid::cube(DVec3::ZERO, DVec3::splat(20.0));
        let original_volume = target.volume();
        let inputs = HashMap::from([(target_id.clone(), FeatureOutput::Solid(target))]);
        let feature = FeatureNode {
            id: FeatureId::new("side-hole"),
            body: BodyId::new("body-main"),
            name: "Side Hole Ø6".into(),
            definition: FeatureDefinition::Hole {
                target: target_id,
                plane: SketchPlane::Placed {
                    origin: [20.0, 0.0, 0.0],
                    // Face identity is optional for explicitly placed frames.
                    u_axis: [0.0, 1.0, 0.0],
                    v_axis: [0.0, 0.0, 1.0],
                },
                center: [10.0, 10.0],
                diameter: ParameterValue::Scalar { value: 6.0, unit: ParameterUnit::Millimeter },
                depth: ParameterValue::Scalar { value: 5.0, unit: ParameterUnit::Millimeter },
                extent: PocketExtent::Blind,
                termination_face: None,
            },
            suppressed: false,
            state: FeatureState::Dirty,
            last_error: None,
        };
        let output = evaluate_hole(&feature, &inputs, &CadrumKernel).unwrap();
        let FeatureOutput::Solid(result) = output else { panic!("Hole must produce an OCCT solid"); };
        assert!(result.is_valid());
        let expected_removed = std::f64::consts::PI * 3.0_f64.powi(2) * 5.0;
        assert!((original_volume - result.volume() - expected_removed).abs() < 1.0e-3);
    }

    #[test]
    fn native_hole_through_all_uses_full_target_extent() {
        let target_id = FeatureId::new("through-base");
        let target = Solid::cube(DVec3::ZERO, DVec3::splat(20.0));
        let original_volume = target.volume();
        let inputs = HashMap::from([(target_id.clone(), FeatureOutput::Solid(target))]);
        let feature = FeatureNode {
            id: FeatureId::new("through-hole"),
            body: BodyId::new("body-main"),
            name: "Through Hole Ø6".into(),
            definition: FeatureDefinition::Hole {
                target: target_id,
                plane: SketchPlane::GlobalXy,
                center: [10.0, 10.0],
                diameter: ParameterValue::Scalar { value: 6.0, unit: ParameterUnit::Millimeter },
                depth: ParameterValue::Scalar { value: 1.0, unit: ParameterUnit::Millimeter },
                extent: PocketExtent::ThroughAll,
                termination_face: None,
            },
            suppressed: false,
            state: FeatureState::Dirty,
            last_error: None,
        };
        let output = evaluate_hole(&feature, &inputs, &CadrumKernel).unwrap();
        let FeatureOutput::Solid(result) = output else { panic!("Through Hole must produce an OCCT solid"); };
        assert!(result.is_valid());
        let expected_removed = std::f64::consts::PI * 3.0_f64.powi(2) * 20.0;
        assert!((original_volume - result.volume() - expected_removed).abs() < 1.0e-3);
    }

    #[test]
    fn fillet_evaluator_reports_stale_topology_with_feature_and_source_identity() {
        let source_id = FeatureId::new("extrude-main");
        let original = Solid::cube(DVec3::ZERO, DVec3::splat(20.0));
        let reference = capture_edge_reference(
            source_id.clone(), original.iter_edge().next().unwrap(),
        ).unwrap();
        // Same feature identity, changed output geometry: never silently rebind.
        let changed = Solid::cube(
            DVec3::new(100.0, 0.0, 0.0),
            DVec3::new(120.0, 20.0, 20.0),
        );
        let inputs = HashMap::from([(source_id.clone(), FeatureOutput::Solid(changed))]);
        let feature = FeatureNode {
            id: FeatureId::new("fillet-after-edit"),
            body: BodyId::new("body-main"),
            name: "Fillet after upstream edit".into(),
            definition: FeatureDefinition::Fillet {
                source: source_id,
                radius: ParameterValue::Scalar {
                    value: 1.0, unit: ParameterUnit::Millimeter,
                },
                edges: vec![reference],
            },
            suppressed: false,
            state: FeatureState::UpToDate,
            last_error: None,
        };
        let error = evaluate_fillet(&feature, &inputs, &CadrumKernel).unwrap_err();
        assert!(error.contains("fillet-after-edit"));
        assert!(error.contains("extrude-main"));
        assert!(error.contains("no edge was guessed"));
    }

}
