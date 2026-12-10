//! RAi-owned typed feature evaluator registry and kernel boundary.
//!
//! Feature definitions and persisted documents remain kernel-independent.
//! Kernel-specific OCCT/cadrum objects exist only in this transient recompute layer.

use std::collections::{BTreeMap, HashMap};

use cadrum::{DVec3, Solid};

use super::{
    document::CadDocument,
    feature::{FeatureDefinition, FeatureId, FeatureNode, ParameterUnit, ParameterValue},
    profile::{build_profile_edges, evaluate_profile},
    sketch::SketchDefinition,
};

/// Transient output produced while evaluating a native feature.
pub enum FeatureOutput {
    Sketch(SketchDefinition),
    Solid(Solid),
}

/// Geometry operations required by native feature evaluators.
///
/// The interface is RAi-owned. A future kernel can implement it without
/// changing CadDocument, FeatureDefinition, or the .rai persistence schema.
pub trait CadKernel {
    fn extrude_sketch(&self, sketch: &SketchDefinition, depth_mm: f64) -> Result<Solid, String>;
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
        let edges = build_profile_edges(&profile)?;
        let solid = Solid::extrude(&edges, DVec3::Z * depth_mm)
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum FeatureEvaluatorKind {
    Sketch,
    Extrude,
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
        registry
    }

    fn register(&mut self, kind: FeatureEvaluatorKind, evaluator: Evaluator) {
        self.evaluators.insert(kind, evaluator);
    }

    fn evaluate_document(&self, document: &CadDocument) -> Result<Solid, String> {
        let plan = document.recompute_plan().map_err(|error| error.to_string())?;
        let mut outputs = HashMap::with_capacity(plan.ordered_features.len());

        for feature_id in plan.ordered_features {
            let feature = document.features.get(&feature_id)
                .ok_or_else(|| format!("Feature '{}' disappeared during recompute.", feature_id.0))?;
            let kind = match &feature.definition {
                FeatureDefinition::Sketch { .. } => FeatureEvaluatorKind::Sketch,
                FeatureDefinition::Extrude { .. } => FeatureEvaluatorKind::Extrude,
                _ => return Err(format!(
                    "Feature '{}' has no registered native evaluator yet.", feature.id.0
                )),
            };
            let evaluator = self.evaluators.get(&kind)
                .ok_or_else(|| format!("No evaluator registered for feature '{}'.", feature.id.0))?;
            let output = evaluator(feature, &outputs, self.kernel)?;
            outputs.insert(feature_id, output);
        }

        let mut body_solids = Vec::new();
        for body in document.bodies.values() {
            let Some(tip) = &body.tip else { continue };
            match outputs.get(tip) {
                Some(FeatureOutput::Solid(_)) => {}
                Some(FeatureOutput::Sketch(_)) => {
                    return Err(format!("Body '{}' tip '{}' is a sketch, not a solid.", body.id.0, tip.0));
                }
                None => return Err(format!("Body '{}' tip '{}' has no evaluated output.", body.id.0, tip.0)),
            }
            // Move the final shape out of the output cache after all dependent
            // features have been evaluated.
            if let Some(FeatureOutput::Solid(solid)) = outputs.remove(tip) {
                body_solids.push(solid);
            }
        }
        if body_solids.len() != 1 {
            return Err(format!(
                "当前 OCCT 视口消费链要求恰好一个有末端实体的 Body，实际为 {}。",
                body_solids.len()
            ));
        }
        Ok(body_solids.remove(0))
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
            Ok(FeatureOutput::Sketch(sketch.clone()))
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

/// Recompute a native document in dependency order and return its single Body tip.
///
/// This is the entry point used by the current Sketch → Extrude vertical slice.
pub fn recompute_document(document: &CadDocument) -> Result<Solid, String> {
    document.validate().map_err(|error| error.to_string())?;
    let kernel = CadrumKernel;
    FeatureEvaluatorRegistry::new(&kernel).evaluate_document(document)
}
