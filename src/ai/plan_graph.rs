//! Typed dependency graph and engineering-input validation for AI-generated native CAD plans.
//! This module validates intent only; all geometry remains owned by RAi's native CAD/OCCT path.
use std::collections::BTreeSet;

use super::request::{ModelingIntent, ModelingRequest};
use crate::cad::TopologyReferenceKind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativePlanNode {
    pub id: String,
    pub operation: String,
    pub depends_on: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NativePlanGraph {
    pub nodes: Vec<NativePlanNode>,
    pub assumptions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanGraphError {
    pub code: &'static str,
    pub message: String,
}

impl std::fmt::Display for PlanGraphError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for PlanGraphError {}

fn invalid(message: impl Into<String>) -> PlanGraphError {
    PlanGraphError { code: "invalid_parameter", message: message.into() }
}
fn positive(name: &str, value: f64) -> Result<(), PlanGraphError> {
    if !value.is_finite() || value <= 0.0 || value > 1_000_000.0 {
        return Err(invalid(format!("{name} 必须是有限正数且不超过 1,000,000 mm。")));
    }
    Ok(())
}
fn finite(name: &str, value: f64) -> Result<(), PlanGraphError> {
    if !value.is_finite() {
        return Err(invalid(format!("{name} 必须是有限数值。")));
    }
    Ok(())
}
fn inside_circle(cx: f64, cy: f64, radius: f64, width: f64, height: f64, name: &str) -> Result<(), PlanGraphError> {
    finite("圆心 X", cx)?;
    finite("圆心 Y", cy)?;
    positive("孔半径", radius)?;
    if cx - radius < -width * 0.5 || cx + radius > width * 0.5
        || cy - radius < -height * 0.5 || cy + radius > height * 0.5 {
        return Err(invalid(format!("{name} 必须完整落在主体边界内。")));
    }
    Ok(())
}
fn inside_rotated_rectangle(cx: f64, cy: f64, width: f64, height: f64, angle: f64, base_w: f64, base_h: f64) -> Result<(), PlanGraphError> {
    finite("矩形中心 X", cx)?;
    finite("矩形中心 Y", cy)?;
    finite("矩形旋转角", angle)?;
    positive("矩形切除宽度", width)?;
    positive("矩形切除高度", height)?;
    let radians = angle.to_radians();
    let half_x = (width * radians.cos().abs() + height * radians.sin().abs()) * 0.5;
    let half_y = (width * radians.sin().abs() + height * radians.cos().abs()) * 0.5;
    if cx - half_x < -base_w * 0.5 || cx + half_x > base_w * 0.5
        || cy - half_y < -base_h * 0.5 || cy + half_y > base_h * 0.5 {
        return Err(invalid("旋转后的切除轮廓必须完整位于主体 XY 边界内。"));
    }
    Ok(())
}

impl NativePlanGraph {
    /// Build a deterministic dependency graph from a typed request, rejecting unsafe or
    /// ambiguous numeric inputs before the request reaches the native command executor.
    pub fn from_request(
        request: &ModelingRequest,
        selected_topology: &[crate::cad::TopologyReference],
    ) -> Result<Self, PlanGraphError> {
        let mut nodes = Vec::new();
        macro_rules! add_node {
            ($id:expr, $operation:expr, $dependencies:expr) => {
                nodes.push(NativePlanNode {
                    id: $id.into(),
                    operation: $operation.into(),
                    depends_on: $dependencies,
                })
            };
        }

        let base = |nodes: &mut Vec<NativePlanNode>, w: f64, h: f64, d: f64| -> Result<(), PlanGraphError> {
            positive("主体宽度", w)?;
            positive("主体高度", h)?;
            positive("主体深度", d)?;
            nodes.push(NativePlanNode { id: "sketch-base".into(), operation: "native_sketch".into(), depends_on: vec![] });
            nodes.push(NativePlanNode { id: "feature-base".into(), operation: "occt_extrude".into(), depends_on: vec!["sketch-base".into()] });
            Ok(())
        };
        match &request.intent {
            ModelingIntent::RectangularExtrusion { width_mm, height_mm, depth_mm } => {
                base(&mut nodes, *width_mm, *height_mm, *depth_mm)?;
            }
            ModelingIntent::CircularExtrusion { radius_mm, depth_mm } => {
                positive("主体半径", *radius_mm)?;
                positive("主体深度", *depth_mm)?;
                add_node!("sketch-base", "native_circle_sketch", vec![]);
                add_node!("feature-base", "occt_extrude", vec!["sketch-base".into()]);
            }
            ModelingIntent::LoftedRectangularSections { sections, .. } => {
                if sections.len() < 2 { return Err(invalid("Loft 至少需要两个截面。")); }
                let mut prior_z = f64::NEG_INFINITY;
                let mut section_ids = Vec::new();
                for (i, section) in sections.iter().enumerate() {
                    positive(&format!("截面 {} 宽度", i + 1), section.width_mm)?;
                    positive(&format!("截面 {} 高度", i + 1), section.height_mm)?;
                    finite(&format!("截面 {} Z", i + 1), section.z_mm)?;
                    if section.z_mm <= prior_z { return Err(invalid("Loft 截面 Z 坐标必须严格递增且不能重合。")); }
                    prior_z = section.z_mm;
                    let id = format!("sketch-section-{:02}", i + 1);
                    nodes.push(NativePlanNode { id: id.clone(), operation: "native_section_sketch".into(), depends_on: vec![] });
                    section_ids.push(id);
                }
                nodes.push(NativePlanNode { id: "feature-loft".into(), operation: "occt_loft".into(), depends_on: section_ids });
            }
            ModelingIntent::RectangularExtrusionWithBooleanTool {
                width_mm, height_mm, depth_mm, tool_width_mm, tool_height_mm, tool_depth_mm,
                tool_center_x_mm, tool_center_y_mm, ..
            } => {
                base(&mut nodes, *width_mm, *height_mm, *depth_mm)?;
                positive("Boolean 工具体宽度", *tool_width_mm)?;
                positive("Boolean 工具体高度", *tool_height_mm)?;
                positive("Boolean 工具体深度", *tool_depth_mm)?;
                finite("Boolean 工具中心 X", *tool_center_x_mm)?;
                finite("Boolean 工具中心 Y", *tool_center_y_mm)?;
                nodes.push(NativePlanNode { id: "sketch-boolean-tool".into(), operation: "native_tool_sketch".into(), depends_on: vec![] });
                nodes.push(NativePlanNode { id: "feature-boolean-tool-solid".into(), operation: "occt_tool_extrude".into(), depends_on: vec!["sketch-boolean-tool".into()] });
                nodes.push(NativePlanNode { id: "feature-boolean-result".into(), operation: "occt_boolean".into(), depends_on: vec!["feature-base".into(), "feature-boolean-tool-solid".into()] });
            }
            ModelingIntent::RectangularExtrusionWithThroughAllPocket {
                width_mm, height_mm, depth_mm, hole_radius_mm, hole_center_x_mm, hole_center_y_mm
            } => {
                base(&mut nodes, *width_mm, *height_mm, *depth_mm)?;
                inside_circle(*hole_center_x_mm, *hole_center_y_mm, *hole_radius_mm, *width_mm, *height_mm, "贯穿孔")?;
                nodes.push(NativePlanNode { id: "sketch-cut-01".into(), operation: "native_circle_sketch".into(), depends_on: vec!["feature-base".into()] });
                nodes.push(NativePlanNode { id: "feature-cut-01".into(), operation: "occt_through_all_pocket".into(), depends_on: vec!["sketch-cut-01".into()] });
            }
            ModelingIntent::RectangularExtrusionWithCircularPocket {
                width_mm, height_mm, depth_mm, hole_radius_mm, pocket_depth_mm, hole_center_x_mm, hole_center_y_mm
            } => {
                base(&mut nodes, *width_mm, *height_mm, *depth_mm)?;
                positive("Pocket 深度", *pocket_depth_mm)?;
                if *pocket_depth_mm > *depth_mm { return Err(invalid("Pocket 深度不能超过主体深度。")); }
                inside_circle(*hole_center_x_mm, *hole_center_y_mm, *hole_radius_mm, *width_mm, *height_mm, "圆形 Pocket")?;
                nodes.push(NativePlanNode { id: "sketch-cut-01".into(), operation: "native_circle_sketch".into(), depends_on: vec!["feature-base".into()] });
                nodes.push(NativePlanNode { id: "feature-cut-01".into(), operation: "occt_pocket".into(), depends_on: vec!["sketch-cut-01".into()] });
            }
            ModelingIntent::RectangularExtrusionWithMultiplePockets { width_mm, height_mm, depth_mm, pockets } => {
                base(&mut nodes, *width_mm, *height_mm, *depth_mm)?;
                if pockets.is_empty() { return Err(invalid("多孔 Pocket 至少需要一个孔。")); }
                let mut previous = "feature-base".to_string();
                for (i, pocket) in pockets.iter().enumerate() {
                    positive("Pocket 深度", pocket.depth_mm)?;
                    if pocket.depth_mm > *depth_mm { return Err(invalid("Pocket 深度不能超过主体深度。")); }
                    inside_circle(pocket.center_x_mm, pocket.center_y_mm, pocket.radius_mm, *width_mm, *height_mm, "多孔 Pocket")?;
                    let sketch = format!("sketch-cut-{:02}", i + 1);
                    let feature = format!("feature-cut-{:02}", i + 1);
                    nodes.push(NativePlanNode { id: sketch.clone(), operation: "native_circle_sketch".into(), depends_on: vec![previous.clone()] });
                    nodes.push(NativePlanNode { id: feature.clone(), operation: "occt_pocket".into(), depends_on: vec![sketch] });
                    previous = feature;
                }
            }
            ModelingIntent::RectangularExtrusionWithRectangularPocket {
                width_mm, height_mm, depth_mm, pocket_width_mm, pocket_height_mm, pocket_depth_mm,
                center_x_mm, center_y_mm, angle_degrees
            } => {
                base(&mut nodes, *width_mm, *height_mm, *depth_mm)?;
                positive("Pocket 深度", *pocket_depth_mm)?;
                if *pocket_depth_mm > *depth_mm { return Err(invalid("Pocket 深度不能超过主体深度。")); }
                inside_rotated_rectangle(*center_x_mm, *center_y_mm, *pocket_width_mm, *pocket_height_mm, *angle_degrees, *width_mm, *height_mm)?;
                nodes.push(NativePlanNode { id: "sketch-cut-01".into(), operation: "native_rotated_rectangle_sketch".into(), depends_on: vec!["feature-base".into()] });
                nodes.push(NativePlanNode { id: "feature-cut-01".into(), operation: "occt_pocket".into(), depends_on: vec!["sketch-cut-01".into()] });
            }
            ModelingIntent::RectangularExtrusionWithCounterborePocket {
                width_mm, height_mm, depth_mm, pilot_radius_mm, pilot_depth_mm, counterbore_radius_mm,
                counterbore_depth_mm, center_x_mm, center_y_mm
            } => {
                base(&mut nodes, *width_mm, *height_mm, *depth_mm)?;
                positive("导孔深度", *pilot_depth_mm)?;
                positive("沉孔深度", *counterbore_depth_mm)?;
                positive("导孔半径", *pilot_radius_mm)?;
                positive("沉孔半径", *counterbore_radius_mm)?;
                if *pilot_depth_mm > *depth_mm || *counterbore_depth_mm > *depth_mm
                    || *counterbore_radius_mm <= *pilot_radius_mm {
                    return Err(invalid("沉孔/导孔深度不能超过主体，且沉孔半径必须大于导孔半径。"));
                }
                inside_circle(*center_x_mm, *center_y_mm, *counterbore_radius_mm, *width_mm, *height_mm, "沉孔")?;
                nodes.push(NativePlanNode { id: "sketch-cut-01".into(), operation: "native_counterbore_sketch".into(), depends_on: vec!["feature-base".into()] });
                nodes.push(NativePlanNode { id: "feature-cut-01".into(), operation: "occt_counterbore_pocket".into(), depends_on: vec!["sketch-cut-01".into()] });
            }
            ModelingIntent::RectangularExtrusionWithSlotPocket {
                width_mm, height_mm, depth_mm, slot_length_mm, slot_width_mm, slot_depth_mm,
                center_x_mm, center_y_mm, angle_degrees
            } => {
                base(&mut nodes, *width_mm, *height_mm, *depth_mm)?;
                positive("槽深", *slot_depth_mm)?;
                if *slot_depth_mm > *depth_mm || *slot_length_mm < *slot_width_mm {
                    return Err(invalid("槽深不能超过主体深度，且槽长度不能小于槽宽。"));
                }
                inside_rotated_rectangle(*center_x_mm, *center_y_mm, *slot_length_mm, *slot_width_mm, *angle_degrees, *width_mm, *height_mm)?;
                nodes.push(NativePlanNode { id: "sketch-cut-01".into(), operation: "native_slot_sketch".into(), depends_on: vec!["feature-base".into()] });
                nodes.push(NativePlanNode { id: "feature-cut-01".into(), operation: "occt_slot_pocket".into(), depends_on: vec!["sketch-cut-01".into()] });
            }
            ModelingIntent::FilletSelectedEdges { radius_mm } => {
                positive("圆角半径", *radius_mm)?;
                if !selected_topology.iter().any(|item| item.kind == TopologyReferenceKind::Edge) {
                    return Err(PlanGraphError { code: "missing_selection", message: "圆角必须引用明确选择的原生边。".into() });
                }
                add_node!("feature-fillet", "occt_fillet", vec!["selected-native-edges".into()]);
            }
            ModelingIntent::ChamferSelectedEdges { distance_mm } => {
                positive("倒角距离", *distance_mm)?;
                if !selected_topology.iter().any(|item| item.kind == TopologyReferenceKind::Edge) {
                    return Err(PlanGraphError { code: "missing_selection", message: "倒角必须引用明确选择的原生边。".into() });
                }
                add_node!("feature-chamfer", "occt_chamfer", vec!["selected-native-edges".into()]);
            }
        }

        // Every dependency must already exist; this also enforces an executable topological order.
        let mut known = BTreeSet::new();
        for node in &nodes {
            if !known.insert(node.id.clone()) {
                return Err(PlanGraphError { code: "duplicate_node", message: format!("计划节点 ID 重复：{}", node.id) });
            }
            for dependency in &node.depends_on {
                if dependency == "selected-native-edges" { continue; }
                if !known.contains(dependency) {
                    return Err(PlanGraphError { code: "dependency_order", message: format!("节点 {} 依赖尚未生成的节点 {}。", node.id, dependency) });
                }
            }
        }
        Ok(Self { nodes, assumptions: request.assumptions.clone() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::request::{CircularPocketParameters, LoftSectionParameters};

    fn request(intent: ModelingIntent) -> ModelingRequest {
        ModelingRequest { source_text: "test".into(), intent, assumptions: vec![] }
    }

    #[test]
    fn rejects_non_finite_dimensions_before_native_execution() {
        let result = NativePlanGraph::from_request(
            &request(ModelingIntent::RectangularExtrusion { width_mm: f64::NAN, height_mm: 20.0, depth_mm: 10.0 }),
            &[],
        );
        assert_eq!(result.unwrap_err().code, "invalid_parameter");
    }

    #[test]
    fn rejects_pocket_outside_body_and_depth_overrun() {
        let outside = request(ModelingIntent::RectangularExtrusionWithCircularPocket {
            width_mm: 100.0, height_mm: 80.0, depth_mm: 20.0,
            hole_radius_mm: 8.0, pocket_depth_mm: 5.0, hole_center_x_mm: 48.0, hole_center_y_mm: 0.0,
        });
        assert!(NativePlanGraph::from_request(&outside, &[]).is_err());
        let too_deep = request(ModelingIntent::RectangularExtrusionWithCircularPocket {
            width_mm: 100.0, height_mm: 80.0, depth_mm: 20.0,
            hole_radius_mm: 8.0, pocket_depth_mm: 21.0, hole_center_x_mm: 0.0, hole_center_y_mm: 0.0,
        });
        assert!(NativePlanGraph::from_request(&too_deep, &[]).is_err());
    }

    #[test]
    fn loft_graph_contains_all_sections_before_loft() {
        let req = request(ModelingIntent::LoftedRectangularSections {
            ruled: false,
            sections: vec![
                LoftSectionParameters { width_mm: 40.0, height_mm: 30.0, z_mm: 0.0 },
                LoftSectionParameters { width_mm: 20.0, height_mm: 15.0, z_mm: 50.0 },
            ],
        });
        let graph = NativePlanGraph::from_request(&req, &[]).unwrap();
        let loft = graph.nodes.iter().find(|node| node.id == "feature-loft").unwrap();
        assert_eq!(loft.depends_on.len(), 2);
    }

    #[test]
    fn multiple_pockets_form_a_serial_feature_history() {
        let req = request(ModelingIntent::RectangularExtrusionWithMultiplePockets {
            width_mm: 100.0, height_mm: 80.0, depth_mm: 20.0,
            pockets: vec![
                CircularPocketParameters { center_x_mm: -20.0, center_y_mm: 0.0, radius_mm: 5.0, depth_mm: 8.0 },
                CircularPocketParameters { center_x_mm: 20.0, center_y_mm: 0.0, radius_mm: 5.0, depth_mm: 8.0 },
            ],
        });
        let graph = NativePlanGraph::from_request(&req, &[]).unwrap();
        assert_eq!(graph.nodes.iter().filter(|node| node.operation == "occt_pocket").count(), 2);
        assert_eq!(graph.nodes.last().unwrap().depends_on, vec!["sketch-cut-02".to_string()]);
    }
    #[test]
    fn boolean_graph_has_two_inputs_before_boolean_result() {
        let req = request(ModelingIntent::RectangularExtrusionWithBooleanTool {
            width_mm: 80.0, height_mm: 60.0, depth_mm: 30.0,
            tool_width_mm: 20.0, tool_height_mm: 20.0, tool_depth_mm: 40.0,
            tool_center_x_mm: 0.0, tool_center_y_mm: 0.0,
            operation: crate::cad::BooleanOperation::Cut,
        });
        let graph = NativePlanGraph::from_request(&req, &[]).unwrap();
        let boolean = graph.nodes.iter().find(|node| node.id == "feature-boolean-result").unwrap();
        assert_eq!(boolean.depends_on, vec!["feature-base".to_string(), "feature-boolean-tool-solid".to_string()]);
    }

    #[test]
    fn rejects_nan_counterbore_radii() {
        let req = request(ModelingIntent::RectangularExtrusionWithCounterborePocket {
            width_mm: 80.0, height_mm: 60.0, depth_mm: 30.0,
            pilot_radius_mm: f64::NAN, pilot_depth_mm: 5.0,
            counterbore_radius_mm: 8.0, counterbore_depth_mm: 3.0,
            center_x_mm: 0.0, center_y_mm: 0.0,
        });
        assert!(NativePlanGraph::from_request(&req, &[]).is_err());
    }

    #[test]
    fn rejects_non_monotonic_loft_sections() {
        let req = request(ModelingIntent::LoftedRectangularSections {
            ruled: true,
            sections: vec![
                LoftSectionParameters { width_mm: 40.0, height_mm: 30.0, z_mm: 10.0 },
                LoftSectionParameters { width_mm: 20.0, height_mm: 15.0, z_mm: 10.0 },
            ],
        });
        assert!(NativePlanGraph::from_request(&req, &[]).is_err());
    }

}
