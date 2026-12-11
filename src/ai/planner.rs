use super::request::{CircularPocketParameters, LengthUnit, LoftSectionParameters, ModelingIntent, ModelingRequest};
use crate::cad::{
    command::{CadCommand, CadPlan},
    BooleanOperation, ParameterUnit, ParameterValue, TopologyReference, TopologyReferenceKind,
    SketchDefinition, SketchEntity, SketchEntityGeometry, SketchPlane,
};

#[derive(Debug, Clone, PartialEq)]
pub struct FeaturePlan {
    pub request: ModelingRequest,
    pub feature_steps: Vec<String>,
    pub volume_mm3: f64,
    /// Explicit persistent edge references captured from the current native selection.
    /// Never inferred from transient edge indices or guessed from geometry.
    pub selected_topology: Vec<TopologyReference>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    EmptyRequest, UnsupportedIntent, MissingTopologySelection, MissingDimension(&'static str),
    MissingUnit(&'static str), InvalidNumber(&'static str), OutOfRange(&'static str),
}
impl std::fmt::Display for PlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyRequest => write!(f, "请输入建模需求。"),
            Self::UnsupportedIntent => write!(f, "当前解析器支持长方体/圆柱拉伸、Pocket、孔阵列、沉孔、OCCT Boolean、Loft，以及基于显式边选择的圆角/倒角。"),
            Self::MissingTopologySelection => write!(f, "请先在视口选择一个或多个原生实体边，再生成圆角/倒角计划；不允许自动猜测边。"),
            Self::MissingDimension(n) => write!(f, "缺少尺寸：{n}。请使用“宽=80mm 高=55mm 深=35mm”格式。"),
            Self::MissingUnit(n) => write!(f, "{n}未声明单位。请为每个尺寸写明 mm、cm 或 m；RAi 不会猜测单位。"),
            Self::InvalidNumber(n) => write!(f, "{n}不是有效数值。"),
            Self::OutOfRange(n) => write!(f, "{n}必须大于 0 且不超过 1,000,000 mm。"),
        }
    }
}
impl std::error::Error for PlanError {}

/// Strict prompt grammar, e.g. "长方体 宽=80mm 高=55mm 深=35mm".
pub fn plan_from_text(text: &str) -> Result<FeaturePlan, PlanError> {
    plan_from_text_with_selection(text, &[])
}

/// Parse a native modeling request with the user's already-captured persistent edge selection.
/// Fillet/chamfer plans are rejected unless at least one explicit native edge is selected.
pub fn plan_from_text_with_selection(
    text: &str,
    selected_edges: &[TopologyReference],
) -> Result<FeaturePlan, PlanError> {
    let source = text.trim();
    if source.is_empty() { return Err(PlanError::EmptyRequest); }
    let lower = source.to_ascii_lowercase();
    if lower.contains("贯穿孔") || lower.contains("through all") || lower.contains("through-all") {
        let global_unit = parse_global_unit(&lower);
        let width = dimension_mm(source, &["width", "length", "宽度", "宽"], global_unit, "宽度")?;
        let height = dimension_mm(source, &["height", "高度", "高"], global_unit, "高度")?;
        let depth = dimension_mm(source, &["depth", "thickness", "深度", "厚度", "深", "厚"], global_unit, "深度")?;
        let radius = dimension_mm(source, &["孔半径", "半径", "hole_radius", "radius"], global_unit, "贯穿孔半径")?;
        let center_x = coordinate_mm(source, &["孔中心x", "中心x", "hole_center_x"], global_unit, "孔中心 X")?.unwrap_or(0.0);
        let center_y = coordinate_mm(source, &["孔中心y", "中心y", "hole_center_y"], global_unit, "孔中心 Y")?.unwrap_or(0.0);
        if radius >= width.min(height) * 0.5
            || center_x - radius < -width * 0.5 || center_x + radius > width * 0.5
            || center_y - radius < -height * 0.5 || center_y + radius > height * 0.5 {
            return Err(PlanError::OutOfRange("贯穿孔必须完整位于底座边界内"));
        }
        let volume = width * height * depth - std::f64::consts::PI * radius * radius * depth;
        if !volume.is_finite() || volume <= 0.0 { return Err(PlanError::OutOfRange("贯穿切除后体积")); }
        return Ok(FeaturePlan {
            request: ModelingRequest {
                source_text: source.to_string(),
                intent: ModelingIntent::RectangularExtrusionWithThroughAllPocket {
                    width_mm: width, height_mm: height, depth_mm: depth,
                    hole_radius_mm: radius, hole_center_x_mm: center_x, hole_center_y_mm: center_y,
                },
                assumptions: vec![
                    "先创建居中矩形 Sketch 并通过 OCCT 拉伸生成主体。".into(),
                    "贯穿孔使用原生 ThroughAll Pocket；切穿长度由当前 OCCT 实体包围盒确定，不以猜测深度代替。".into(),
                    "孔圆心和半径必须使圆完整位于主体 XY 边界内；最终结果以 OCCT B-Rep 预览为准。".into(),
                ],
            },
            feature_steps: vec![
                format!("创建 {:.3} × {:.3} × {:.3} mm 主体", width, height, depth),
                format!("在 ({:.3}, {:.3}) mm 创建半径 {:.3} mm 圆形草图", center_x, center_y, radius),
                "执行 OCCT ThroughAll Pocket，贯穿整个主体".into(),
            ],
            volume_mm3: volume,
            selected_topology: Vec::new(),
        });
    }
    if lower.contains("放样") || lower.contains("loft") {
        let sections = parse_loft_sections(source)?;
        let ruled = lower.contains("直纹");
        let mut volume = 0.0;
        for pair in sections.windows(2) {
            let area_a = pair[0].width_mm * pair[0].height_mm;
            let area_b = pair[1].width_mm * pair[1].height_mm;
            volume += (area_a + area_b) * 0.5 * (pair[1].z_mm - pair[0].z_mm);
        }
        let mut feature_steps = Vec::with_capacity(sections.len() + 2);
        for (index, section) in sections.iter().enumerate() {
            feature_steps.push(format!("截面 {}：{:.3} × {:.3} mm，Z={:.3} mm", index + 1, section.width_mm, section.height_mm, section.z_mm));
        }
        feature_steps.push(if ruled { "使用 OCCT 直纹 Loft 生成实体".into() } else { "使用 OCCT 平滑 Loft 生成实体".into() });
        feature_steps.push("在隔离副本中校验 OCCT B-Rep；确认后提交原生 Loft Feature".into());
        return Ok(FeaturePlan {
            request: ModelingRequest {
                source_text: source.to_string(),
                intent: ModelingIntent::LoftedRectangularSections { sections: sections.clone(), ruled },
                assumptions: vec![
                    "每个截面均为以原点为中心的闭合矩形 Sketch，截面沿全局 +Z 按给定高度排列。".into(),
                    "所有宽、高和 Z 坐标必须显式声明 mm、cm 或 m；不会猜测单位。".into(),
                    "体积为相邻矩形截面间的梯形积分估算值，最终形状和有效性以 OCCT B-Rep 预览为准。".into(),
                ],
            },
            feature_steps,
            volume_mm3: volume,
            selected_topology: Vec::new(),
        });
    }
    let selected_edges: Vec<TopologyReference> = selected_edges.iter()
        .filter(|reference| reference.kind == TopologyReferenceKind::Edge)
        .cloned().collect();
    if lower.contains("圆角") || lower.contains("fillet") {
        if selected_edges.is_empty() {
            return Err(PlanError::MissingTopologySelection);
        }
        let radius_mm = operation_length_mm(source, &["半径", "radius"], "圆角半径")?;
        return Ok(FeaturePlan {
            request: ModelingRequest {
                source_text: source.to_string(),
                intent: ModelingIntent::FilletSelectedEdges { radius_mm },
                assumptions: vec![
                    "仅对当前视口中已明确选择并捕获持久引用的原生 B-Rep 边执行圆角。".into(),
                    "不根据文字或临时边序号猜测拓扑选择。".into(),
                    "圆角在隔离副本中预览，确认后才提交。".into(),
                ],
            },
            feature_steps: vec![format!("对 {} 条已选原生边创建圆角，半径 {:.3} mm", selected_edges.len(), radius_mm)],
            volume_mm3: 0.0,
            selected_topology: selected_edges,
        });
    }
    if lower.contains("倒角") || lower.contains("chamfer") {
        if selected_edges.is_empty() {
            return Err(PlanError::MissingTopologySelection);
        }
        let distance_mm = operation_length_mm(source, &["距离", "distance", "d"], "倒角距离")?;
        return Ok(FeaturePlan {
            request: ModelingRequest {
                source_text: source.to_string(),
                intent: ModelingIntent::ChamferSelectedEdges { distance_mm },
                assumptions: vec![
                    "仅对当前视口中已明确选择并捕获持久引用的原生 B-Rep 边执行倒角。".into(),
                    "不根据文字或临时边序号猜测拓扑选择。".into(),
                    "倒角在隔离副本中预览，确认后才提交。".into(),
                ],
            },
            feature_steps: vec![format!("对 {} 条已选原生边创建倒角，距离 {:.3} mm", selected_edges.len(), distance_mm)],
            volume_mm3: 0.0,
            selected_topology: selected_edges,
        });
    }
    if ["圆柱", "圆形拉伸", "圆柱拉伸", "cylinder", "circular extrusion"].iter().any(|needle| lower.contains(needle)) {
        let global_unit = parse_global_unit(&lower);
        let radius = if ["直径", "diameter", "dia"].iter().any(|key| lower.contains(key)) {
            dimension_mm(source, &["直径", "diameter", "dia"], global_unit, "圆柱直径")? * 0.5
        } else {
            dimension_mm(source, &["半径", "radius"], global_unit, "圆柱半径")?
        };
        let depth = dimension_mm(source, &["拉伸深度", "深度", "depth", "height", "高度", "高"], global_unit, "拉伸深度")?;
        if !radius.is_finite() || radius <= 0.0 || radius > 500_000.0 {
            return Err(PlanError::OutOfRange("圆柱半径"));
        }
        if !depth.is_finite() || depth <= 0.0 || depth > 1_000_000.0 {
            return Err(PlanError::OutOfRange("圆柱拉伸深度"));
        }
        let volume = std::f64::consts::PI * radius * radius * depth;
        let sketch = SketchDefinition {
            plane: SketchPlane::GlobalXy,
            entities: vec![SketchEntity {
                id: "ai-cylinder-profile".into(),
                geometry: SketchEntityGeometry::Circle {
                    center: [0.0, 0.0],
                    radius: ParameterValue::Scalar { value: radius, unit: ParameterUnit::Millimeter },
                },
            }],
            constraints: Vec::new(),
        };
        return Ok(FeaturePlan {
            request: ModelingRequest {
                source_text: source.to_string(),
                intent: ModelingIntent::CircularExtrusion { radius_mm: radius, depth_mm: depth },
                assumptions: vec![
                    "在全局 XY 平面创建以原点为中心的精确圆形草图，再沿 +Z 拉伸。".into(),
                    "直径输入会换算为半径；所有长度统一换算为毫米。".into(),
                    "未推断材料、配合、公差或工程标准；最终形体以隔离 OCCT B-Rep 预览为准。".into(),
                ],
            },
            feature_steps: vec![
                format!("创建圆形 Sketch：半径 {:.3} mm（直径 {:.3} mm）", radius, radius * 2.0),
                format!("沿 +Z 拉伸 {:.3} mm", depth),
                "校验 OCCT B-Rep 有效性和实体体积".into(),
            ],
            volume_mm3: volume,
            selected_topology: Vec::new(),
        });
    }
    if !["长方体", "矩形拉伸", "矩形 拉伸", "box", "rectangular extrusion"]
        .iter().any(|needle| lower.contains(needle)) { return Err(PlanError::UnsupportedIntent); }
    let global_unit = parse_global_unit(&lower);
    let width = dimension_mm(source, &["width", "length", "宽度", "宽"], global_unit, "宽度")?;
    let height = dimension_mm(source, &["height", "高度", "高"], global_unit, "高度")?;
    let depth = dimension_mm(source, &["base_depth", "extrusion_depth", "base depth", "extrusion depth", "底座深度", "拉伸深度", "depth=", "depth:", "thickness=", "thickness:", "深=", "深:", "厚度", "厚"], global_unit, "深度")?;
    let operation = if lower.contains("布尔切除") || lower.contains("boolean cut") || lower.contains("boolean subtract") {
        Some(BooleanOperation::Cut)
    } else if lower.contains("布尔合并") || lower.contains("布尔并集") || lower.contains("boolean union") {
        Some(BooleanOperation::Union)
    } else if lower.contains("布尔交集") || lower.contains("boolean common") || lower.contains("boolean intersection") {
        Some(BooleanOperation::Common)
    } else { None };
    if let Some(operation) = operation {
        let tool_width = dimension_mm(source, &["工具宽", "tool_width"], global_unit, "布尔工具宽度")?;
        let tool_height = dimension_mm(source, &["工具高", "工具长", "tool_height"], global_unit, "布尔工具高度")?;
        let tool_depth = dimension_mm(source, &["工具深度", "工具深", "tool_depth"], global_unit, "布尔工具深度")?;
        let center_x = coordinate_mm(source, &["工具中心x", "tool_center_x"], global_unit, "工具中心 X")?.unwrap_or(0.0);
        let center_y = coordinate_mm(source, &["工具中心y", "tool_center_y"], global_unit, "工具中心 Y")?.unwrap_or(0.0);
        let min_x = center_x - tool_width * 0.5; let max_x = center_x + tool_width * 0.5;
        let min_y = center_y - tool_height * 0.5; let max_y = center_y + tool_height * 0.5;
        let inside = min_x >= -width * 0.5 && max_x <= width * 0.5 && min_y >= -height * 0.5 && max_y <= height * 0.5 && tool_depth <= depth;
        let overlaps = min_x < width * 0.5 && max_x > -width * 0.5 && min_y < height * 0.5 && max_y > -height * 0.5 && tool_depth > 0.0;
        if !overlaps || (matches!(operation, BooleanOperation::Cut | BooleanOperation::Common) && !inside) {
            return Err(PlanError::OutOfRange("布尔工具必须与主体相交；切除/交集工具必须完整位于主体内部"));
        }
        let base_volume = width * height * depth; let tool_volume = tool_width * tool_height * tool_depth;
        let estimate = match operation { BooleanOperation::Cut => base_volume - tool_volume, BooleanOperation::Common => tool_volume, BooleanOperation::Union => base_volume + tool_volume };
        if !estimate.is_finite() || estimate <= 0.0 { return Err(PlanError::OutOfRange("布尔结果估算体积")); }
        let label = match operation { BooleanOperation::Cut => "切除", BooleanOperation::Union => "合并", BooleanOperation::Common => "交集" };
        return Ok(FeaturePlan {
            request: ModelingRequest {
                source_text: source.to_string(),
                intent: ModelingIntent::RectangularExtrusionWithBooleanTool {
                    width_mm: width, height_mm: height, depth_mm: depth,
                    tool_width_mm: tool_width, tool_height_mm: tool_height, tool_depth_mm: tool_depth,
                    tool_center_x_mm: center_x, tool_center_y_mm: center_y, operation,
                },
                assumptions: vec![
                    "先创建矩形主体，再创建独立工具 Body；Boolean 由 OCCT 对两个真实 B-Rep 实体执行。".into(),
                    "工具为全局 XY 矩形并沿 +Z 拉伸；切除/交集要求工具完整位于主体范围内。".into(),
                    "体积仅为输入阶段估算，最终结果以 OCCT 隔离预览为准。".into(),
                ],
            },
            feature_steps: vec![
                format!("创建主体：{width:.3} × {height:.3} × {depth:.3} mm"),
                format!("创建工具：{tool_width:.3} × {tool_height:.3} × {tool_depth:.3} mm，中心 ({center_x:.3}, {center_y:.3}) mm"),
                format!("执行 OCCT 布尔{label}并校验 B-Rep"),
            ],
            volume_mm3: estimate, selected_topology: Vec::new(),
        });
    }
    if let Some((pockets, pattern_label)) = parse_hole_pattern(source, global_unit, width, height, depth)? {
        let removed_volume: f64 = pockets.iter().map(|hole| std::f64::consts::PI * hole.radius_mm * hole.radius_mm * hole.depth_mm).sum();
        let volume = width * height * depth - removed_volume;
        if !volume.is_finite() || volume <= 0.0 { return Err(PlanError::OutOfRange("阵列切除后体积")); }
        let mut feature_steps = vec![
            format!("创建 {:.3} × {:.3} mm 矩形底座", width, height),
            format!("沿 +Z 拉伸 {:.3} mm", depth),
            format!("{pattern_label}：保存一个原生 Pattern 特征，包含 {} 个实例", pockets.len()),
        ];
        for (index, hole) in pockets.iter().enumerate() {
            feature_steps.push(format!("孔 {}：中心 ({:.3}, {:.3}) mm，半径 {:.3} mm，Pocket 深度 {:.3} mm",
                index + 1, hole.center_x_mm, hole.center_y_mm, hole.radius_mm, hole.depth_mm));
        }
        return Ok(FeaturePlan {
            request: ModelingRequest {
                source_text: source.to_string(),
                intent: ModelingIntent::RectangularExtrusionWithMultiplePockets {
                    width_mm: width, height_mm: height, depth_mm: depth, pockets: pockets.clone(),
                },
                assumptions: vec![
                    format!("{pattern_label}保存为一个原生 Pattern 特征，参数驱动 {} 个实例。", pockets.len()),
                    "阵列生成的每个孔都必须完整位于底座边界内，且孔之间不得相交或重叠。".into(),
                    if pattern_label == "线性孔阵列" { "线性阵列保存种子草图、数量、间距和方向；重算时按参数重新生成全部实例。".into() } else { "圆周阵列保存种子草图、数量和阵列中心；重算时按等分角度重新生成全部实例。".into() },
                    "所有孔均为盲孔；未推断螺纹、沉孔、锪平或配合。最终几何以隔离 OCCT B-Rep 预览为准。".into(),
                ],
            },
            feature_steps, volume_mm3: volume, selected_topology: Vec::new(),
        });
    }
    if let Some(pocket) = parse_rectangular_pocket(source, global_unit, width, height, depth)? {
        let removed_volume = pocket.pocket_width_mm * pocket.pocket_height_mm * pocket.pocket_depth_mm;
        let volume = width * height * depth - removed_volume;
        if !volume.is_finite() || volume <= 0.0 { return Err(PlanError::OutOfRange("矩形 Pocket 切除后体积")); }
        return Ok(FeaturePlan {
            request: ModelingRequest {
                source_text: source.to_string(),
                intent: ModelingIntent::RectangularExtrusionWithRectangularPocket {
                    width_mm: width, height_mm: height, depth_mm: depth,
                    pocket_width_mm: pocket.pocket_width_mm, pocket_height_mm: pocket.pocket_height_mm,
                    pocket_depth_mm: pocket.pocket_depth_mm, center_x_mm: pocket.center_x_mm,
                    center_y_mm: pocket.center_y_mm, angle_degrees: pocket.angle_degrees,
                },
                assumptions: vec![
                    "矩形 Pocket 使用单一四边闭合 Sketch 和一个原生 Pocket 特征，不拆分成多个重叠切削体。".into(),
                    "矩形尺寸是 XY 平面内的全长和全宽；方向角相对全局 +X 逆时针为正，省略时为 0°。".into(),
                    "轮廓必须完整位于底座边界内，Pocket 深度不得超过底座拉伸深度。".into(),
                    "体积为解析估算，最终以隔离 OCCT B-Rep 预览为准。".into(),
                ],
            },
            feature_steps: vec![
                format!("创建 {:.3} × {:.3} mm 底座并沿 +Z 拉伸 {:.3} mm", width, height, depth),
                format!("创建矩形 Pocket：{:.3} × {:.3} mm，中心 ({:.3}, {:.3}) mm，方向 {:.3}°",
                    pocket.pocket_width_mm, pocket.pocket_height_mm, pocket.center_x_mm, pocket.center_y_mm, pocket.angle_degrees),
                format!("执行 {:.3} mm 深度 Pocket", pocket.pocket_depth_mm),
            ],
            volume_mm3: volume, selected_topology: Vec::new(),
        });
    }
    if let Some(counterbore) = parse_counterbore(source, global_unit, width, height, depth)? {
        let pilot_area = std::f64::consts::PI * counterbore.pilot_radius_mm.powi(2);
        let counterbore_area = std::f64::consts::PI * counterbore.counterbore_radius_mm.powi(2);
        let removed_volume = pilot_area * counterbore.pilot_depth_mm
            + (counterbore_area - pilot_area) * counterbore.counterbore_depth_mm;
        let volume = width * height * depth - removed_volume;
        if !volume.is_finite() || volume <= 0.0 { return Err(PlanError::OutOfRange("沉孔切除后体积")); }
        return Ok(FeaturePlan {
            request: ModelingRequest {
                source_text: source.to_string(),
                intent: ModelingIntent::RectangularExtrusionWithCounterborePocket {
                    width_mm: width, height_mm: height, depth_mm: depth,
                    pilot_radius_mm: counterbore.pilot_radius_mm,
                    pilot_depth_mm: counterbore.pilot_depth_mm,
                    counterbore_radius_mm: counterbore.counterbore_radius_mm,
                    counterbore_depth_mm: counterbore.counterbore_depth_mm,
                    center_x_mm: counterbore.center_x_mm, center_y_mm: counterbore.center_y_mm,
                },
                assumptions: vec![
                    "先切削较小直径的深孔，再从顶面切削较大直径的浅沉孔，形成真实台阶肩面。".into(),
                    "沉孔与底孔同轴；两级深度均从顶面定义，沉孔深度必须小于底孔总深度。".into(),
                    "两个圆形轮廓均须完整位于底座边界内；最终几何以隔离 OCCT B-Rep 预览为准。".into(),
                    "当前仅支持圆柱形平底沉孔，不推断锥形沉头、螺纹或标准紧固件规格。".into(),
                ],
            },
            feature_steps: vec![
                format!("创建 {:.3} × {:.3} mm 底座并沿 +Z 拉伸 {:.3} mm", width, height, depth),
                format!("在 ({:.3}, {:.3}) mm 创建底孔：半径 {:.3} mm、总深度 {:.3} mm",
                    counterbore.center_x_mm, counterbore.center_y_mm, counterbore.pilot_radius_mm, counterbore.pilot_depth_mm),
                format!("同轴沉孔：半径 {:.3} mm、深度 {:.3} mm，形成台阶肩面",
                    counterbore.counterbore_radius_mm, counterbore.counterbore_depth_mm),
            ],
            volume_mm3: volume, selected_topology: Vec::new(),
        });
    }
    if let Some(slot) = parse_slot_pocket(source, global_unit, width, height, depth)? {
        let slot_area = (slot.slot_length_mm - slot.slot_width_mm) * slot.slot_width_mm
            + std::f64::consts::PI * (slot.slot_width_mm * 0.5).powi(2);
        let volume = width * height * depth - slot_area * slot.slot_depth_mm;
        if !volume.is_finite() || volume <= 0.0 { return Err(PlanError::OutOfRange("长圆孔切除后体积")); }
        return Ok(FeaturePlan {
            request: ModelingRequest {
                source_text: source.to_string(),
                intent: ModelingIntent::RectangularExtrusionWithSlotPocket {
                    width_mm: width, height_mm: height, depth_mm: depth,
                    slot_length_mm: slot.slot_length_mm, slot_width_mm: slot.slot_width_mm,
                    slot_depth_mm: slot.slot_depth_mm, center_x_mm: slot.center_x_mm,
                    center_y_mm: slot.center_y_mm, angle_degrees: slot.angle_degrees,
                },
                assumptions: vec![
                    "长圆孔由两条直线和两段精确圆弧组成单一闭合草图，不用多个重叠圆孔近似。".into(),
                    "长圆孔总长度包含两端半圆；宽度为端部圆弧直径。".into(),
                    "长圆孔必须完整位于底座边界内；Pocket 深度不得超过底座拉伸深度。".into(),
                    "长圆孔方向角以全局 XY 平面 +X 轴为零度，逆时针为正；省略时为 0°。".into(),
                    "体积为解析估算，最终以隔离 OCCT B-Rep 预览为准。".into(),
                ],
            },
            feature_steps: vec![
                format!("创建 {:.3} × {:.3} mm 矩形底座并沿 +Z 拉伸 {:.3} mm", width, height, depth),
                format!("创建长圆孔草图：总长 {:.3} mm、宽 {:.3} mm、中心 ({:.3}, {:.3}) mm、方向 {:.3}°",
                    slot.slot_length_mm, slot.slot_width_mm, slot.center_x_mm, slot.center_y_mm, slot.angle_degrees),
                format!("执行 {:.3} mm 深度 Pocket", slot.slot_depth_mm),
            ],
            volume_mm3: volume, selected_topology: Vec::new(),
        });
    }
    if let Some(pockets) = parse_numbered_pockets(source, global_unit, width, height, depth)? {
        let removed_volume: f64 = pockets.iter().map(|hole| std::f64::consts::PI * hole.radius_mm * hole.radius_mm * hole.depth_mm).sum();
        let volume = width * height * depth - removed_volume;
        if !volume.is_finite() || volume <= 0.0 { return Err(PlanError::OutOfRange("多孔切除后体积")); }
        let mut feature_steps = vec![
            format!("创建 {:.3} × {:.3} mm 矩形底座", width, height),
            format!("沿 +Z 拉伸 {:.3} mm", depth),
        ];
        for (index, hole) in pockets.iter().enumerate() {
            feature_steps.push(format!("孔 {}：在 ({:.3}, {:.3}) mm 创建半径 {:.3} mm 圆形草图", index + 1, hole.center_x_mm, hole.center_y_mm, hole.radius_mm));
            feature_steps.push(format!("孔 {}：执行 {:.3} mm 深度 Pocket", index + 1, hole.depth_mm));
        }
        return Ok(FeaturePlan {
            request: ModelingRequest {
                source_text: source.to_string(),
                intent: ModelingIntent::RectangularExtrusionWithMultiplePockets {
                    width_mm: width, height_mm: height, depth_mm: depth, pockets: pockets.clone(),
                },
                assumptions: vec![
                    "按编号顺序创建独立圆形草图，并将每个 Pocket 串联到前一个实体特征。".into(),
                    "每个圆孔必须完整位于底座边界内；孔之间不得相交或重叠。".into(),
                    "所有孔均为盲孔；未推断螺纹、沉孔、锪平或配合。".into(),
                    "体积为解析估算，最终以逐步 OCCT B-Rep 预览为准。".into(),
                ],
            },
            feature_steps, volume_mm3: volume, selected_topology: Vec::new(),
        });
    }
    let has_hole = ["开孔半径", "孔半径", "hole radius", "hole_radius"].iter().any(|key| lower.contains(key));
    if has_hole {
        let hole_radius = dimension_mm(source, &["开孔半径", "孔半径", "hole radius", "hole_radius"], global_unit, "开孔半径")?;
        let pocket_depth = dimension_mm(source, &["孔深", "切除深度", "pocket depth", "pocket_depth"], global_unit, "孔深")?;
        let hole_center_x = coordinate_mm(source, &["孔中心x", "孔心x", "center x", "center_x", "hole center x", "hole_center_x"], global_unit, "孔中心 X")?.unwrap_or(0.0);
        let hole_center_y = coordinate_mm(source, &["孔中心y", "孔心y", "center y", "center_y", "hole center y", "hole_center_y"], global_unit, "孔中心 Y")?.unwrap_or(0.0);
        if hole_radius >= width.min(height) * 0.5 {
            return Err(PlanError::OutOfRange("开孔半径（必须小于底座短边的一半）"));
        }
        if hole_center_x - hole_radius < -width * 0.5 || hole_center_x + hole_radius > width * 0.5 {
            return Err(PlanError::OutOfRange("孔中心 X（圆孔必须完整位于底座范围内）"));
        }
        if hole_center_y - hole_radius < -height * 0.5 || hole_center_y + hole_radius > height * 0.5 {
            return Err(PlanError::OutOfRange("孔中心 Y（圆孔必须完整位于底座范围内）"));
        }
        if pocket_depth > depth {
            return Err(PlanError::OutOfRange("孔深（不能超过底座拉伸深度）"));
        }
        let volume = width * height * depth - std::f64::consts::PI * hole_radius * hole_radius * pocket_depth;
        if !volume.is_finite() || volume <= 0.0 { return Err(PlanError::OutOfRange("切除后体积")); }
        return Ok(FeaturePlan {
            request: ModelingRequest {
                source_text: source.to_string(),
                intent: ModelingIntent::RectangularExtrusionWithCircularPocket {
                    width_mm: width, height_mm: height, depth_mm: depth,
                    hole_radius_mm: hole_radius, pocket_depth_mm: pocket_depth,
                    hole_center_x_mm: hole_center_x, hole_center_y_mm: hole_center_y,
                },
                assumptions: vec![
                    "先创建居中于全局原点的矩形 Sketch → Extrude。".into(),
                    "再在全局 XY 平面指定位置创建圆形草图并执行 Pocket；未提供圆心时默认为原点。".into(),
                    "孔必须完整位于底座边界内；孔为盲孔，未推断沉孔、螺纹或配合。".into(),
                    "体积为解析估算，最终以隔离 OCCT B-Rep 预览为准。".into(),
                ],
            },
            feature_steps: vec![
                format!("创建 {:.3} × {:.3} mm 矩形底座", width, height),
                format!("沿 +Z 拉伸 {:.3} mm", depth),
                format!("在 ({:.3}, {:.3}) mm 创建半径 {:.3} mm 圆形草图", hole_center_x, hole_center_y, hole_radius),
                format!("执行 {:.3} mm 深度 Pocket 切除", pocket_depth),
            ],
            volume_mm3: volume,
            selected_topology: Vec::new(),
        });
    }
    let global_unit = parse_global_unit(&lower);
    let width = dimension_mm(source, &["width", "length", "宽度", "宽"], global_unit, "宽度")?;
    let height = dimension_mm(source, &["height", "高度", "高"], global_unit, "高度")?;
    let depth = dimension_mm(source, &["depth", "thickness", "深度", "厚度", "深", "厚"], global_unit, "深度")?;
    let volume = width * height * depth;
    if !volume.is_finite() || volume <= 0.0 { return Err(PlanError::OutOfRange("体积")); }
    Ok(FeaturePlan {
        request: ModelingRequest {
            source_text: source.to_string(),
            intent: ModelingIntent::RectangularExtrusion { width_mm: width, height_mm: height, depth_mm: depth },
            assumptions: vec![
                "按单一矩形截面创建 Sketch → Extrude。".into(),
                "尺寸统一换算为毫米；没有推断材料、公差或工程标准。".into(),
                "本计划仅供预览，尚未执行 OCCT 建模或修改活动文档。".into(),
            ],
        },
        feature_steps: vec![
            "创建全局 XY 平面矩形草图".into(),
            "校验轮廓闭合、尺寸为正且单位明确".into(),
            format!("沿 +Z 拉伸 {:.3} mm", depth),
            "由 RAi 原生 CAD 命令创建 B-Rep 并验证实体".into(),
        ],
        volume_mm3: volume,
        selected_topology: Vec::new(),
    })
}
#[derive(Debug, Clone, Copy)]
struct RectangularPocketParameters {
    pocket_width_mm: f64,
    pocket_height_mm: f64,
    pocket_depth_mm: f64,
    center_x_mm: f64,
    center_y_mm: f64,
    angle_degrees: f64,
}

fn parse_rectangular_pocket(
    source: &str, global_unit: Option<LengthUnit>, width: f64, height: f64, base_depth: f64,
) -> Result<Option<RectangularPocketParameters>, PlanError> {
    let lower = source.to_ascii_lowercase();
    let is_rectangular = ["矩形槽", "矩形口袋", "矩形凹槽", "rectangular pocket"].iter().any(|key| lower.contains(key));
    if !is_rectangular { return Ok(None); }
    let pocket_width_mm = dimension_mm(source, &["矩形槽宽", "矩形口袋宽", "pocket_width"], global_unit, "矩形 Pocket 宽度")?;
    let pocket_height_mm = dimension_mm(source, &["矩形槽长", "矩形槽高", "矩形口袋长", "pocket_height"], global_unit, "矩形 Pocket 长度")?;
    let pocket_depth_mm = dimension_mm(source, &["矩形槽深", "矩形口袋深", "pocket_depth"], global_unit, "矩形 Pocket 深度")?;
    if pocket_width_mm >= width || pocket_height_mm >= height || pocket_depth_mm > base_depth {
        return Err(PlanError::OutOfRange("矩形 Pocket 尺寸或深度"));
    }
    let center_x_mm = coordinate_mm(source, &["矩形槽中心x", "矩形口袋中心x", "pocket_center_x"], global_unit, "矩形 Pocket 中心 X")?.unwrap_or(0.0);
    let center_y_mm = coordinate_mm(source, &["矩形槽中心y", "矩形口袋中心y", "pocket_center_y"], global_unit, "矩形 Pocket 中心 Y")?.unwrap_or(0.0);
    let angle_degrees = optional_angle_degrees(source, &["矩形槽方向角", "矩形口袋方向角", "pocket_angle"])?.unwrap_or(0.0);
    let angle = angle_degrees.to_radians();
    let extent_x = 0.5 * (pocket_width_mm * angle.cos().abs() + pocket_height_mm * angle.sin().abs());
    let extent_y = 0.5 * (pocket_width_mm * angle.sin().abs() + pocket_height_mm * angle.cos().abs());
    if center_x_mm - extent_x < -width * 0.5 || center_x_mm + extent_x > width * 0.5
        || center_y_mm - extent_y < -height * 0.5 || center_y_mm + extent_y > height * 0.5 {
        return Err(PlanError::OutOfRange("旋转后的矩形 Pocket 必须完整位于底座边界内"));
    }
    Ok(Some(RectangularPocketParameters {
        pocket_width_mm, pocket_height_mm, pocket_depth_mm, center_x_mm, center_y_mm, angle_degrees,
    }))
}

fn rectangular_pocket_sketch(
    center_x: f64, center_y: f64, width: f64, height: f64, angle_degrees: f64,
) -> SketchDefinition {
    let angle = angle_degrees.to_radians();
    let ux = [angle.cos(), angle.sin()];
    let uy = [-angle.sin(), angle.cos()];
    let corners = [
        [center_x - ux[0] * width * 0.5 - uy[0] * height * 0.5,
         center_y - ux[1] * width * 0.5 - uy[1] * height * 0.5],
        [center_x + ux[0] * width * 0.5 - uy[0] * height * 0.5,
         center_y + ux[1] * width * 0.5 - uy[1] * height * 0.5],
        [center_x + ux[0] * width * 0.5 + uy[0] * height * 0.5,
         center_y + ux[1] * width * 0.5 + uy[1] * height * 0.5],
        [center_x - ux[0] * width * 0.5 + uy[0] * height * 0.5,
         center_y - ux[1] * width * 0.5 + uy[1] * height * 0.5],
    ];
    SketchDefinition {
        plane: SketchPlane::GlobalXy,
        entities: (0..4).map(|index| SketchEntity {
            id: format!("ai-rect-pocket-edge-{}", index + 1),
            geometry: SketchEntityGeometry::Line {
                start: corners[index], end: corners[(index + 1) % 4],
            },
        }).collect(),
        constraints: Vec::new(),
    }
}

#[derive(Debug, Clone, Copy)]
struct CounterboreParameters {
    pilot_radius_mm: f64,
    pilot_depth_mm: f64,
    counterbore_radius_mm: f64,
    counterbore_depth_mm: f64,
    center_x_mm: f64,
    center_y_mm: f64,
}

fn parse_counterbore(
    source: &str, global_unit: Option<LengthUnit>, width: f64, height: f64, base_depth: f64,
) -> Result<Option<CounterboreParameters>, PlanError> {
    let lower = source.to_ascii_lowercase();
    if !lower.contains("沉孔") && !lower.contains("counterbore") { return Ok(None); }
    let pilot_radius_mm = dimension_mm(source, &["底孔半径", "先导孔半径", "pilot_radius"], global_unit, "底孔半径")?;
    let pilot_depth_mm = dimension_mm(source, &["底孔深度", "总孔深", "pilot_depth"], global_unit, "底孔总深度")?;
    let counterbore_radius_mm = dimension_mm(source, &["沉孔半径", "counterbore_radius"], global_unit, "沉孔半径")?;
    let counterbore_depth_mm = dimension_mm(source, &["沉孔深度", "counterbore_depth"], global_unit, "沉孔深度")?;
    if counterbore_radius_mm <= pilot_radius_mm
        || counterbore_depth_mm >= pilot_depth_mm
        || pilot_depth_mm > base_depth {
        return Err(PlanError::OutOfRange("沉孔必须大于底孔直径，且沉孔深度小于底孔总深度"));
    }
    let center_x_mm = coordinate_mm(source, &["沉孔中心x", "孔中心x", "center_x"], global_unit, "沉孔中心 X")?.unwrap_or(0.0);
    let center_y_mm = coordinate_mm(source, &["沉孔中心y", "孔中心y", "center_y"], global_unit, "沉孔中心 Y")?.unwrap_or(0.0);
    if counterbore_radius_mm >= width.min(height) * 0.5
        || center_x_mm - counterbore_radius_mm < -width * 0.5
        || center_x_mm + counterbore_radius_mm > width * 0.5
        || center_y_mm - counterbore_radius_mm < -height * 0.5
        || center_y_mm + counterbore_radius_mm > height * 0.5 {
        return Err(PlanError::OutOfRange("沉孔必须完整位于底座边界内"));
    }
    Ok(Some(CounterboreParameters {
        pilot_radius_mm, pilot_depth_mm, counterbore_radius_mm, counterbore_depth_mm,
        center_x_mm, center_y_mm,
    }))
}

#[derive(Debug, Clone, Copy)]
struct SlotPocketParameters {
    slot_length_mm: f64,
    slot_width_mm: f64,
    slot_depth_mm: f64,
    center_x_mm: f64,
    center_y_mm: f64,
    angle_degrees: f64,
}

fn parse_slot_pocket(
    source: &str, global_unit: Option<LengthUnit>, width: f64, height: f64, base_depth: f64,
) -> Result<Option<SlotPocketParameters>, PlanError> {
    let lower = source.to_ascii_lowercase();
    let is_slot = ["长圆孔", "腰形孔", "slot pocket", "slot_pocket"].iter().any(|key| lower.contains(key));
    if !is_slot { return Ok(None); }
    let slot_length_mm = dimension_mm(source, &["长圆孔长度", "槽总长", "总长", "slot_length"], global_unit, "长圆孔总长度")?;
    let slot_width_mm = dimension_mm(source, &["长圆孔宽度", "槽宽", "slot_width"], global_unit, "长圆孔宽度")?;
    let slot_depth_mm = dimension_mm(source, &["槽深", "长圆孔深度", "slot_depth", "pocket depth"], global_unit, "长圆孔 Pocket 深度")?;
    if slot_width_mm >= slot_length_mm || slot_depth_mm > base_depth {
        return Err(PlanError::OutOfRange("长圆孔长度、宽度或深度"));
    }
    let center_x_mm = coordinate_mm(source, &["槽中心x", "长圆孔中心x", "slot_center_x"], global_unit, "长圆孔中心 X")?.unwrap_or(0.0);
    let center_y_mm = coordinate_mm(source, &["槽中心y", "长圆孔中心y", "slot_center_y"], global_unit, "长圆孔中心 Y")?.unwrap_or(0.0);
    let angle_degrees = optional_angle_degrees(source, &["槽方向角", "长圆孔方向角", "slot_angle"])?.unwrap_or(0.0);
    let radius = slot_width_mm * 0.5;
    let half_centers = (slot_length_mm - slot_width_mm) * 0.5;
    let angle = angle_degrees.to_radians();
    let extent_x = half_centers * angle.cos().abs() + radius;
    let extent_y = half_centers * angle.sin().abs() + radius;
    if center_x_mm - extent_x < -width * 0.5 || center_x_mm + extent_x > width * 0.5
        || center_y_mm - extent_y < -height * 0.5 || center_y_mm + extent_y > height * 0.5 {
        return Err(PlanError::OutOfRange("长圆孔必须完整位于底座边界内"));
    }
    Ok(Some(SlotPocketParameters {
        slot_length_mm, slot_width_mm, slot_depth_mm, center_x_mm, center_y_mm, angle_degrees,
    }))
}

fn optional_angle_degrees(source: &str, labels: &[&str]) -> Result<Option<f64>, PlanError> {
    let lower = source.to_ascii_lowercase();
    let Some((index, label)) = labels.iter()
        .filter_map(|label| lower.find(&label.to_ascii_lowercase()).map(|index| (index, *label)))
        .min_by_key(|(index, _)| *index) else { return Ok(None); };
    let tail = source[index + label.len()..].trim_start();
    let tail = tail.strip_prefix('=').or_else(|| tail.strip_prefix(':')).unwrap_or(tail).trim_start();
    let mut number_len = 0usize;
    for (i, ch) in tail.char_indices() {
        if ch.is_ascii_digit() || matches!(ch, '.' | '+' | '-' | 'e' | 'E') { number_len = i + ch.len_utf8(); }
        else { break; }
    }
    if number_len == 0 { return Err(PlanError::InvalidNumber("槽方向角")); }
    let value = tail[..number_len].parse::<f64>().map_err(|_| PlanError::InvalidNumber("槽方向角"))?;
    let unit = tail[number_len..].trim().to_ascii_lowercase();
    if !value.is_finite() || !(unit.starts_with("deg") || unit.starts_with("度") || unit.starts_with("°")) {
        return Err(PlanError::MissingUnit("槽方向角（请使用 deg）"));
    }
    Ok(Some(value.rem_euclid(360.0)))
}

fn slot_sketch(
    center_x: f64, center_y: f64, length: f64, width: f64, angle_degrees: f64,
) -> SketchDefinition {
    let theta = angle_degrees.to_radians();
    let ux = theta.cos();
    let uy = theta.sin();
    let nx = -uy;
    let ny = ux;
    let radius = width * 0.5;
    let half_centers = (length - width) * 0.5;
    let left = [center_x - ux * half_centers, center_y - uy * half_centers];
    let right = [center_x + ux * half_centers, center_y + uy * half_centers];
    let left_top = [left[0] + nx * radius, left[1] + ny * radius];
    let right_top = [right[0] + nx * radius, right[1] + ny * radius];
    let right_bottom = [right[0] - nx * radius, right[1] - ny * radius];
    let left_bottom = [left[0] - nx * radius, left[1] - ny * radius];
    let arc_radius = ParameterValue::Scalar { value: radius, unit: ParameterUnit::Millimeter };
    SketchDefinition {
        plane: SketchPlane::GlobalXy,
        entities: vec![
            SketchEntity { id: "ai-slot-top".into(), geometry: SketchEntityGeometry::Line { start: left_top, end: right_top } },
            SketchEntity { id: "ai-slot-right-cap".into(), geometry: SketchEntityGeometry::Arc {
                center: right, radius: arc_radius.clone(),
                start_angle: theta + std::f64::consts::FRAC_PI_2,
                end_angle: theta - std::f64::consts::FRAC_PI_2,
            }},
            SketchEntity { id: "ai-slot-bottom".into(), geometry: SketchEntityGeometry::Line { start: right_bottom, end: left_bottom } },
            SketchEntity { id: "ai-slot-left-cap".into(), geometry: SketchEntityGeometry::Arc {
                center: left, radius: arc_radius,
                start_angle: theta - std::f64::consts::FRAC_PI_2,
                end_angle: theta - 3.0 * std::f64::consts::FRAC_PI_2,
            }},
        ],
        constraints: Vec::new(),
    }
}

fn parse_hole_pattern(
    source: &str, global_unit: Option<LengthUnit>, width: f64, height: f64, base_depth: f64,
) -> Result<Option<(Vec<CircularPocketParameters>, &'static str)>, PlanError> {
    let lower = source.to_ascii_lowercase();
    let is_linear = lower.contains("线性孔阵列") || lower.contains("linear hole pattern");
    let is_circular = lower.contains("圆周孔阵列") || lower.contains("circular hole pattern");
    if !is_linear && !is_circular { return Ok(None); }
    if is_linear && is_circular { return Err(PlanError::UnsupportedIntent); }

    let count = pattern_count(source)?;
    if !(2..=16).contains(&count) { return Err(PlanError::OutOfRange("阵列数量（2 至 16）")); }
    let radius_mm = dimension_mm(source, &["孔半径", "hole radius", "hole_radius"], global_unit, "孔半径")?;
    let depth_mm = dimension_mm(source, &["孔深", "pocket depth", "pocket_depth"], global_unit, "孔深")?;
    if radius_mm >= width.min(height) * 0.5 || depth_mm > base_depth {
        return Err(PlanError::OutOfRange("孔半径或孔深"));
    }

    let mut pockets = Vec::with_capacity(count);
    if is_linear {
        let spacing_mm = dimension_mm(source, &["间距", "spacing"], global_unit, "阵列间距")?;
        let direction = pattern_direction(source)?;
        let start_x = coordinate_mm(source, &["起点x", "起始x", "start_x"], global_unit, "阵列起点 X")?.unwrap_or(0.0);
        let start_y = coordinate_mm(source, &["起点y", "起始y", "start_y"], global_unit, "阵列起点 Y")?.unwrap_or(0.0);
        for index in 0..count {
            let offset = index as f64 * spacing_mm;
            let (x, y) = if direction == 'x' { (start_x + offset, start_y) } else { (start_x, start_y + offset) };
            pockets.push(CircularPocketParameters { center_x_mm: x, center_y_mm: y, radius_mm, depth_mm });
        }
    } else {
        let pitch_radius = dimension_mm(source, &["分布半径", "节圆半径", "pitch_radius"], global_unit, "分布半径")?;
        let start_angle = pattern_angle_degrees(source)?;
        let center_x = coordinate_mm(source, &["阵列中心x", "中心x", "pattern_center_x"], global_unit, "阵列中心 X")?.unwrap_or(0.0);
        let center_y = coordinate_mm(source, &["阵列中心y", "中心y", "pattern_center_y"], global_unit, "阵列中心 Y")?.unwrap_or(0.0);
        if pitch_radius <= radius_mm { return Err(PlanError::OutOfRange("分布半径必须大于孔半径")); }
        for index in 0..count {
            let angle = (start_angle + index as f64 * 360.0 / count as f64).to_radians();
            pockets.push(CircularPocketParameters {
                center_x_mm: center_x + pitch_radius * angle.cos(),
                center_y_mm: center_y + pitch_radius * angle.sin(),
                radius_mm, depth_mm,
            });
        }
    }
    validate_pattern_pockets(&pockets, width, height)?;
    Ok(Some((pockets, if is_linear { "线性孔阵列" } else { "圆周孔阵列" })))
}

fn pattern_count(source: &str) -> Result<usize, PlanError> {
    let lower = source.to_ascii_lowercase();
    let labels = ["数量", "个数", "count"];
    let (index, label) = labels.iter()
        .filter_map(|label| lower.find(label).map(|index| (index, *label)))
        .min_by_key(|(index, _)| *index).ok_or(PlanError::MissingDimension("阵列数量"))?;
    let tail = source[index + label.len()..].trim_start();
    let tail = tail.strip_prefix('=').or_else(|| tail.strip_prefix(':')).unwrap_or(tail).trim_start();
    let digits: String = tail.chars().take_while(|ch| ch.is_ascii_digit()).collect();
    if digits.is_empty() { return Err(PlanError::InvalidNumber("阵列数量")); }
    digits.parse::<usize>().map_err(|_| PlanError::InvalidNumber("阵列数量"))
}

fn pattern_direction(source: &str) -> Result<char, PlanError> {
    let lower = source.to_ascii_lowercase();
    let labels = ["方向", "direction"];
    let (index, label) = labels.iter()
        .filter_map(|label| lower.find(label).map(|index| (index, *label)))
        .min_by_key(|(index, _)| *index).ok_or(PlanError::MissingDimension("阵列方向"))?;
    let tail = source[index + label.len()..].trim_start();
    let tail = tail.strip_prefix('=').or_else(|| tail.strip_prefix(':')).unwrap_or(tail).trim_start();
    match tail.chars().next().map(|ch| ch.to_ascii_lowercase()) {
        Some('x') => Ok('x'),
        Some('y') => Ok('y'),
        _ => Err(PlanError::InvalidNumber("阵列方向（仅支持 X 或 Y）")),
    }
}

fn pattern_angle_degrees(source: &str) -> Result<f64, PlanError> {
    let lower = source.to_ascii_lowercase();
    let labels = ["起始角", "start_angle"];
    let (index, label) = labels.iter()
        .filter_map(|label| lower.find(label).map(|index| (index, *label)))
        .min_by_key(|(index, _)| *index).ok_or(PlanError::MissingDimension("起始角"))?;
    let tail = source[index + label.len()..].trim_start();
    let tail = tail.strip_prefix('=').or_else(|| tail.strip_prefix(':')).unwrap_or(tail).trim_start();
    let mut number_len = 0usize;
    for (i, ch) in tail.char_indices() {
        if ch.is_ascii_digit() || matches!(ch, '.' | '+' | '-' | 'e' | 'E') { number_len = i + ch.len_utf8(); } else { break; }
    }
    if number_len == 0 { return Err(PlanError::InvalidNumber("起始角")); }
    let value = tail[..number_len].parse::<f64>().map_err(|_| PlanError::InvalidNumber("起始角"))?;
    let unit = tail[number_len..].trim().to_ascii_lowercase();
    if !value.is_finite() || !(unit.starts_with("deg") || unit.starts_with("度") || unit.starts_with("°")) {
        return Err(PlanError::MissingUnit("起始角（请使用 deg）"));
    }
    Ok(value.rem_euclid(360.0))
}

fn validate_pattern_pockets(pockets: &[CircularPocketParameters], width: f64, height: f64) -> Result<(), PlanError> {
    for (index, hole) in pockets.iter().enumerate() {
        if hole.center_x_mm - hole.radius_mm < -width * 0.5 || hole.center_x_mm + hole.radius_mm > width * 0.5
            || hole.center_y_mm - hole.radius_mm < -height * 0.5 || hole.center_y_mm + hole.radius_mm > height * 0.5 {
            return Err(PlanError::OutOfRange("阵列孔必须完整位于底座边界内"));
        }
        for previous in &pockets[..index] {
            let dx = hole.center_x_mm - previous.center_x_mm;
            let dy = hole.center_y_mm - previous.center_y_mm;
            let minimum = hole.radius_mm + previous.radius_mm;
            if dx * dx + dy * dy < minimum * minimum {
                return Err(PlanError::OutOfRange("阵列孔之间不能相交或重叠"));
            }
        }
    }
    Ok(())
}

fn parse_numbered_pockets(source: &str, global_unit: Option<LengthUnit>, width: f64, height: f64, base_depth: f64) -> Result<Option<Vec<CircularPocketParameters>>, PlanError> {
    let lower = source.to_ascii_lowercase();
    let radius_labels = |index: usize| [format!("孔{index}半径"), format!("hole{index}_radius"), format!("hole_{index}_radius")];
    let any_field = |index: usize| {
        let keys = [
            format!("孔{index}x"), format!("孔{index}中心x"), format!("孔{index}y"), format!("孔{index}中心y"),
            format!("孔{index}半径"), format!("孔{index}深度"), format!("孔{index}孔深"),
            format!("hole{index}_x"), format!("hole_{index}_x"), format!("hole{index}_center_x"),
            format!("hole{index}_y"), format!("hole_{index}_y"), format!("hole{index}_center_y"),
            format!("hole{index}_radius"), format!("hole_{index}_radius"),
            format!("hole{index}_depth"), format!("hole_{index}_depth"),
        ];
        keys.iter().any(|key| lower.contains(key))
    };
    let any_numbered = (1..=99).any(any_field);
    if !any_numbered { return Ok(None); }
    if (17..=99).any(any_field) { return Err(PlanError::OutOfRange("多孔数量（最多 16 个）")); }
    let mut pockets: Vec<CircularPocketParameters> = Vec::new();
    for index in 1..=16 {
        if !any_field(index) {
            if (index + 1..=16).any(any_field) {
                return Err(PlanError::InvalidNumber("孔编号必须从 1 开始连续排列"));
            }
            break;
        }
        let radius_owned = radius_labels(index);
        let radius_refs: Vec<&str> = radius_owned.iter().map(String::as_str).collect();
        let radius_mm = dimension_mm(source, &radius_refs, global_unit, "孔半径")?;
        let depth_owned = [format!("孔{index}深度"), format!("孔{index}孔深"), format!("hole{index}_depth"), format!("hole_{index}_depth")];
        let depth_refs: Vec<&str> = depth_owned.iter().map(String::as_str).collect();
        let depth_mm = dimension_mm(source, &depth_refs, global_unit, "孔深")?;
        let x_owned = [format!("孔{index}中心X"), format!("孔{index}X"), format!("hole{index}_center_x"), format!("hole_{index}_x")];
        let x_refs: Vec<&str> = x_owned.iter().map(String::as_str).collect();
        let center_x_mm = coordinate_mm(source, &x_refs, global_unit, "孔中心 X")?.ok_or(PlanError::MissingDimension("孔中心 X"))?;
        let y_owned = [format!("孔{index}中心Y"), format!("孔{index}Y"), format!("hole{index}_center_y"), format!("hole_{index}_y")];
        let y_refs: Vec<&str> = y_owned.iter().map(String::as_str).collect();
        let center_y_mm = coordinate_mm(source, &y_refs, global_unit, "孔中心 Y")?.ok_or(PlanError::MissingDimension("孔中心 Y"))?;
        if radius_mm >= width.min(height) * 0.5 || depth_mm > base_depth { return Err(PlanError::OutOfRange("孔半径或孔深")); }
        if center_x_mm - radius_mm < -width * 0.5 || center_x_mm + radius_mm > width * 0.5
            || center_y_mm - radius_mm < -height * 0.5 || center_y_mm + radius_mm > height * 0.5 {
            return Err(PlanError::OutOfRange("孔必须完整位于底座边界内"));
        }
        for previous in &pockets {
            let dx = center_x_mm - previous.center_x_mm;
            let dy = center_y_mm - previous.center_y_mm;
            let minimum = radius_mm + previous.radius_mm;
            if dx * dx + dy * dy < minimum * minimum { return Err(PlanError::OutOfRange("孔之间不能相交或重叠")); }
        }
        pockets.push(CircularPocketParameters { center_x_mm, center_y_mm, radius_mm, depth_mm });
    }
    if pockets.len() < 2 { return Err(PlanError::InvalidNumber("编号孔模式至少需要两个孔")); }
    Ok(Some(pockets))
}

fn operation_length_mm(source: &str, labels: &[&str], name: &'static str) -> Result<f64, PlanError> {
    let lower = source.to_ascii_lowercase();
    let (index, label) = labels.iter()
        .filter_map(|label| lower.find(&label.to_ascii_lowercase()).map(|index| (index, *label)))
        .min_by_key(|(index, _)| *index).ok_or(PlanError::MissingDimension(name))?;
    let mut tail = source[index + label.len()..].trim_start();
    if let Some(rest) = tail.strip_prefix('=').or_else(|| tail.strip_prefix(':')) { tail = rest.trim_start(); }
    let mut number_len = 0usize;
    for (i, ch) in tail.char_indices() {
        if ch.is_ascii_digit() || matches!(ch, '.' | '+' | '-' | 'e' | 'E') { number_len = i + ch.len_utf8(); }
        else { break; }
    }
    if number_len == 0 { return Err(PlanError::InvalidNumber(name)); }
    let value = tail[..number_len].trim().parse::<f64>().map_err(|_| PlanError::InvalidNumber(name))?;
    if !value.is_finite() || value <= 0.0 { return Err(PlanError::OutOfRange(name)); }
    let unit = LengthUnit::parse_suffix(tail[number_len..].trim_start()).or(global_unit)
        .ok_or(PlanError::MissingUnit(name))?;
    let mm = unit.to_mm(value);
    if !mm.is_finite() || mm <= 0.0 || mm > 1_000_000.0 { return Err(PlanError::OutOfRange(name)); }
    Ok(mm)
}

fn parse_global_unit(text: &str) -> Option<LengthUnit> {
    for marker in ["单位=", "单位:", "unit=", "unit:"] {
        if let Some(index) = text.find(marker) {
            if let Some(unit) = LengthUnit::parse_suffix(&text[index + marker.len()..]) { return Some(unit); }
        }
    }
    None
}
fn coordinate_mm(source: &str, labels: &[&str], global_unit: Option<LengthUnit>, name: &'static str) -> Result<Option<f64>, PlanError> {
    let lower = source.to_ascii_lowercase();
    let Some((index, label)) = labels.iter()
        .filter_map(|label| lower.find(&label.to_ascii_lowercase()).map(|index| (index, *label)))
        .min_by_key(|(index, _)| *index) else { return Ok(None); };
    let mut tail = source[index + label.len()..].trim_start();
    if let Some(rest) = tail.strip_prefix('=').or_else(|| tail.strip_prefix(':')) { tail = rest.trim_start(); }
    let mut number_len = 0usize;
    for (i, ch) in tail.char_indices() {
        if ch.is_ascii_digit() || matches!(ch, '.' | '+' | '-' | 'e' | 'E') { number_len = i + ch.len_utf8(); }
        else { break; }
    }
    if number_len == 0 { return Err(PlanError::InvalidNumber(name)); }
    let value = tail[..number_len].trim().parse::<f64>().map_err(|_| PlanError::InvalidNumber(name))?;
    if !value.is_finite() { return Err(PlanError::OutOfRange(name)); }
    let unit = LengthUnit::parse_suffix(tail[number_len..].trim_start()).or(global_unit)
        .ok_or(PlanError::MissingUnit(name))?;
    let mm = unit.to_mm(value);
    if !mm.is_finite() || mm.abs() > 1_000_000.0 { return Err(PlanError::OutOfRange(name)); }
    Ok(Some(mm))
}

fn parse_loft_sections(source: &str) -> Result<Vec<LoftSectionParameters>, PlanError> {
    let mut sections: std::collections::BTreeMap<usize, LoftSectionParameters> = std::collections::BTreeMap::new();
    let mut seen = std::collections::HashSet::new();
    for token in source.split_whitespace() {
        let Some((key, raw_value)) = token.split_once('=') else { continue; };
        let key = key.trim_matches(|ch: char| !ch.is_ascii_alphanumeric() && !matches!(ch, '截' | '面' | '宽' | '高' | 'Z' | 'z'));
        let Some(rest) = key.strip_prefix("截面").or_else(|| key.strip_prefix("section")) else { continue; };
        let digits: String = rest.chars().take_while(|ch| ch.is_ascii_digit()).collect();
        let index = digits.parse::<usize>().map_err(|_| PlanError::InvalidNumber("截面序号"))?;
        if index == 0 || index > 8 { return Err(PlanError::OutOfRange("截面序号（1 至 8）")); }
        let property = &rest[digits.len()..];
        if !seen.insert((index, property.to_string())) { return Err(PlanError::UnsupportedIntent); }
        let value = parse_loft_length(raw_value, property == "Z" || property == "z")?;
        let section = sections.entry(index).or_insert(LoftSectionParameters { width_mm: 0.0, height_mm: 0.0, z_mm: f64::NAN });
        match property {
            "宽" | "width" => section.width_mm = value,
            "高" | "height" => section.height_mm = value,
            "Z" | "z" => section.z_mm = value,
            _ => return Err(PlanError::UnsupportedIntent),
        }
    }
    if sections.len() < 2 { return Err(PlanError::MissingDimension("至少两个截面（截面1宽/高/Z，截面2宽/高/Z）")); }
    let mut result = Vec::with_capacity(sections.len());
    for (expected, (index, section)) in sections.into_iter().enumerate() {
        if index != expected + 1 { return Err(PlanError::MissingDimension("连续编号的 Loft 截面")); }
        if !section.width_mm.is_finite() || section.width_mm <= 0.0 { return Err(PlanError::MissingDimension("截面宽")); }
        if !section.height_mm.is_finite() || section.height_mm <= 0.0 { return Err(PlanError::MissingDimension("截面高")); }
        if !section.z_mm.is_finite() { return Err(PlanError::MissingDimension("截面 Z 坐标")); }
        if let Some(previous) = result.last() {
            let previous: &LoftSectionParameters = previous;
            if section.z_mm <= previous.z_mm { return Err(PlanError::OutOfRange("Loft 截面 Z 坐标必须严格递增")); }
        }
        result.push(section);
    }
    Ok(result)
}

fn parse_loft_length(raw: &str, coordinate: bool) -> Result<f64, PlanError> {
    let raw = raw.trim().trim_end_matches(&[',', ';'][..]);
    let mut number_len = 0usize;
    for (index, ch) in raw.char_indices() {
        if ch.is_ascii_digit() || matches!(ch, '.' | '+' | '-' | 'e' | 'E') { number_len = index + ch.len_utf8(); }
        else { break; }
    }
    if number_len == 0 { return Err(PlanError::InvalidNumber("Loft 尺寸")); }
    let value = raw[..number_len].parse::<f64>().map_err(|_| PlanError::InvalidNumber("Loft 尺寸"))?;
    if !value.is_finite() || (!coordinate && value <= 0.0) { return Err(PlanError::OutOfRange("Loft 尺寸")); }
    let unit = LengthUnit::parse_suffix(raw[number_len..].trim()).ok_or(PlanError::MissingUnit("Loft 尺寸"))?;
    let mm = unit.to_mm(value);
    if !mm.is_finite() || mm.abs() > 1_000_000.0 { return Err(PlanError::OutOfRange("Loft 尺寸")); }
    Ok(mm)
}

fn dimension_mm(source: &str, labels: &[&str], global_unit: Option<LengthUnit>, name: &'static str) -> Result<f64, PlanError> {
    let lower = source.to_ascii_lowercase();
    let (index, label) = labels.iter()
        .filter_map(|label| lower.find(&label.to_ascii_lowercase()).map(|index| (index, *label)))
        .min_by_key(|(index, _)| *index).ok_or(PlanError::MissingDimension(name))?;
    let mut tail = source[index + label.len()..].trim_start();
    if let Some(rest) = tail.strip_prefix('=').or_else(|| tail.strip_prefix(':')) { tail = rest.trim_start(); }
    let mut number_len = 0usize;
    for (i, ch) in tail.char_indices() {
        if ch.is_ascii_digit() || matches!(ch, '.' | '+' | '-' | 'e' | 'E') { number_len = i + ch.len_utf8(); }
        else { break; }
    }
    if number_len == 0 { return Err(PlanError::InvalidNumber(name)); }
    let value = tail[..number_len].trim().parse::<f64>().map_err(|_| PlanError::InvalidNumber(name))?;
    if !value.is_finite() || value <= 0.0 { return Err(PlanError::OutOfRange(name)); }
    let unit = LengthUnit::parse_suffix(tail[number_len..].trim_start()).or(global_unit)
        .ok_or(PlanError::MissingUnit(name))?;
    let mm = unit.to_mm(value);
    if !mm.is_finite() || mm <= 0.0 || mm > 1_000_000.0 { return Err(PlanError::OutOfRange(name)); }
    Ok(mm)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cad::modeling::NativeModelingSession;
    #[test]
    fn plans_through_all_pocket_as_native_occt_feature_and_previews_it() {
        let plan = plan_from_text(
            "长方体 宽=80mm 高=55mm 深=35mm 贯穿孔 半径=5mm 孔中心X=8mm 孔中心Y=-4mm"
        ).unwrap();
        let ModelingIntent::RectangularExtrusionWithThroughAllPocket {
            width_mm, height_mm, depth_mm, hole_radius_mm, hole_center_x_mm, hole_center_y_mm,
        } = &plan.request.intent else { panic!("expected explicit ThroughAll intent"); };
        assert_eq!((*width_mm, *height_mm, *depth_mm), (80.0, 55.0, 35.0));
        assert_eq!((*hole_radius_mm, *hole_center_x_mm, *hole_center_y_mm), (5.0, 8.0, -4.0));
        let english = plan_from_text(
            "unit=cm box width=8 height=5 depth=3 through all hole_radius=0.5"
        ).unwrap();
        assert!(matches!(&english.request.intent,
            ModelingIntent::RectangularExtrusionWithThroughAllPocket {
                width_mm, height_mm, depth_mm, hole_radius_mm, hole_center_x_mm, hole_center_y_mm,
            } if (*width_mm, *height_mm, *depth_mm, *hole_radius_mm, *hole_center_x_mm, *hole_center_y_mm)
                == (80.0, 50.0, 30.0, 5.0, 0.0, 0.0)));
        let command_plan = plan.to_plan();
        assert_eq!(command_plan.commands.len(), 2);
        assert!(matches!(&command_plan.commands[0], CadCommand::CreateRectangularExtrusion { .. }));
        assert!(matches!(&command_plan.commands[1], CadCommand::CreateThroughAllPocket { sketch }
            if matches!(&sketch.entities[0].geometry, SketchEntityGeometry::Circle { center, radius: ParameterValue::Scalar { value, .. } }
                if *center == [8.0, -4.0] && *value == 5.0)));
        let preview = command_plan.preview(&NativeModelingSession::new()).unwrap();
        assert_eq!(preview.steps.len(), 2);
        assert_eq!(preview.steps[1].label, "贯穿 Pocket");
        let expected = 80.0 * 55.0 * 35.0 - std::f64::consts::PI * 25.0 * 35.0;
        assert!((preview.steps[1].volume_mm3 - expected).abs() < 1.0e-5);
    }

    #[test]
    fn through_all_pocket_parser_rejects_missing_units_and_out_of_bounds_holes() {
        assert!(matches!(
            plan_from_text("长方体 宽=80 高=55 深=35 贯穿孔 半径=5mm"),
            Err(PlanError::MissingUnit(_))
        ));
        assert!(matches!(
            plan_from_text("长方体 宽=80mm 高=55mm 深=35mm 贯穿孔 半径=5mm 孔中心X=40mm"),
            Err(PlanError::OutOfRange(_))
        ));
    }

    #[test]
    fn plans_boolean_cut_as_base_extrusion_then_occt_boolean_command() {
        let plan = plan_from_text("长方体 宽=80mm 高=55mm 深=35mm 布尔切除 工具宽=20mm 工具高=15mm 工具深=25mm 工具中心x=5mm 工具中心y=0mm").unwrap();
        let ModelingIntent::RectangularExtrusionWithBooleanTool { operation, tool_width_mm, tool_center_x_mm, .. } = &plan.request.intent else { panic!("expected Boolean intent"); };
        assert_eq!(*operation, BooleanOperation::Cut); assert_eq!(*tool_width_mm, 20.0); assert_eq!(*tool_center_x_mm, 5.0);
        let command_plan = plan.to_plan(); assert_eq!(command_plan.commands.len(), 2);
        assert!(matches!(&command_plan.commands[0], CadCommand::CreateRectangularExtrusion { .. }));
        assert!(matches!(&command_plan.commands[1], CadCommand::CreateBooleanFromSketch { operation: BooleanOperation::Cut, .. }));
        let preview = command_plan.preview(&NativeModelingSession::new()).unwrap();
        assert_eq!(preview.steps.len(), 2); assert!(preview.steps[1].volume_mm3 > 0.0);
    }

    #[test]
    fn plans_boolean_union_and_common_with_native_occt_preview() {
        let union = plan_from_text("长方体 宽=80mm 高=55mm 深=35mm 布尔合并 工具宽=20mm 工具高=15mm 工具深度=25mm 工具中心x=35mm 工具中心y=0mm").unwrap();
        assert!(matches!(&union.request.intent, ModelingIntent::RectangularExtrusionWithBooleanTool { operation: BooleanOperation::Union, .. }));
        let union_preview = union.to_plan().preview(&NativeModelingSession::new()).unwrap();
        assert!((union_preview.steps[1].volume_mm3 - 155_875.0).abs() < 1.0e-5);

        let common = plan_from_text("长方体 宽=80mm 高=55mm 深=35mm 布尔交集 工具宽=20mm 工具高=15mm 工具深度=25mm").unwrap();
        assert!(matches!(&common.request.intent, ModelingIntent::RectangularExtrusionWithBooleanTool { operation: BooleanOperation::Common, .. }));
        let common_preview = common.to_plan().preview(&NativeModelingSession::new()).unwrap();
        assert!((common_preview.steps[1].volume_mm3 - 7_500.0).abs() < 1.0e-5);
    }

    #[test]
    fn boolean_planner_rejects_tool_outside_target_for_cut() {
        assert!(matches!(plan_from_text("长方体 宽=80mm 高=55mm 深=35mm 布尔切除 工具宽=20mm 工具高=15mm 工具深=25mm 工具中心x=40mm 工具中心y=0mm"), Err(PlanError::OutOfRange(_))));
    }

    #[test]
    fn parses_dimensioned_loft_sections_into_native_occt_command() {
        let plan = plan_from_text("放样 截面1宽=40mm 截面1高=30mm 截面1Z=0mm 截面2宽=25mm 截面2高=20mm 截面2Z=30mm 截面3宽=12mm 截面3高=10mm 截面3Z=60mm").unwrap();
        let ModelingIntent::LoftedRectangularSections { sections, ruled } = &plan.request.intent else { panic!("expected typed Loft intent"); };
        assert_eq!(sections.len(), 3);
        assert!(!ruled);
        assert_eq!(sections[0].z_mm, 0.0);
        assert_eq!(sections[2].width_mm, 12.0);
        let commands = plan.to_plan().commands;
        assert_eq!(commands.len(), 1);
        assert!(matches!(&commands[0], CadCommand::CreateLoft { sections, offsets, ruled: false } if sections.len() == 3 && offsets == &vec![[0.0, 0.0, 0.0], [0.0, 0.0, 30.0], [0.0, 0.0, 60.0]]));
        assert!(plan.volume_mm3 > 0.0);
        assert!(plan.request.assumptions.iter().any(|item| item.contains("梯形积分")));
        let preview = plan.to_plan().preview(&NativeModelingSession::new()).unwrap();
        assert_eq!(preview.steps.len(), 1);
        assert!(preview.steps[0].volume_mm3 > 0.0);
    }

    #[test]
    fn loft_parser_rejects_missing_units_and_non_monotonic_sections() {
        assert!(matches!(
            plan_from_text("放样 截面1宽=40 截面1高=30mm 截面1Z=0mm 截面2宽=25mm 截面2高=20mm 截面2Z=30mm"),
            Err(PlanError::MissingUnit(_))
        ));
        assert!(matches!(
            plan_from_text("放样 截面1宽=40mm 截面1高=30mm 截面1Z=30mm 截面2宽=25mm 截面2高=20mm 截面2Z=10mm"),
            Err(PlanError::OutOfRange(_))
        ));
    }

    #[test]
    fn loft_parser_converts_units_and_supports_signed_global_z_offsets() {
        let plan = plan_from_text("Loft 直纹 section1width=4cm section1height=3cm section1z=-1cm section2width=2cm section2height=1cm section2z=2cm").unwrap();
        let ModelingIntent::LoftedRectangularSections { sections, ruled } = plan.request.intent else { panic!("expected Loft intent"); };
        assert!(ruled);
        assert_eq!(sections[0].width_mm, 40.0);
        assert_eq!(sections[0].z_mm, -10.0);
        assert_eq!(sections[1].z_mm, 20.0);
        assert!(matches!(
            plan_from_text("放样 截面1宽=40mm 截面1宽=45mm 截面1高=30mm 截面1Z=0mm 截面2宽=25mm 截面2高=20mm 截面2Z=30mm"),
            Err(PlanError::UnsupportedIntent)
        ));
    }

    #[test]
    fn parses_linear_hole_pattern_into_one_native_pattern_feature() {
        let plan = plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 线性孔阵列 数量=4 间距=20mm 方向=X 起点X=-30mm 起点Y=0mm 孔半径=4mm 孔深=12mm").unwrap();
        let ModelingIntent::RectangularExtrusionWithMultiplePockets { pockets, .. } = &plan.request.intent else { panic!("expected typed linear pattern parameters"); };
        assert_eq!(pockets.len(), 4);
        assert_eq!(pockets.iter().map(|hole| hole.center_x_mm).collect::<Vec<_>>(), vec![-30.0, -10.0, 10.0, 30.0]);
        let commands = plan.to_plan().commands;
        assert_eq!(commands.len(), 2);
        assert!(matches!(&commands[1], CadCommand::CreateLinearPocketPattern { count: 4, spacing_mm, direction, .. } if *spacing_mm == 20.0 && *direction == [1.0, 0.0]));
        let preview = plan.to_plan().preview(&NativeModelingSession::new()).unwrap();
        assert_eq!(preview.steps.len(), 2);
        assert_eq!(preview.steps[1].label, "线性 Pocket 阵列");
        assert!(plan.request.assumptions.iter().any(|line| line.contains("原生 Pattern")));
    }

    #[test]
    fn parses_circular_hole_pattern_into_one_native_pattern_feature() {
        let plan = plan_from_text("长方体 宽=120mm 高=120mm 深=25mm 圆周孔阵列 数量=6 分布半径=35mm 起始角=30deg 阵列中心X=0mm 阵列中心Y=0mm 孔半径=4mm 孔深=10mm").unwrap();
        let ModelingIntent::RectangularExtrusionWithMultiplePockets { pockets, .. } = &plan.request.intent else { panic!("expected typed circular pattern parameters"); };
        assert_eq!(pockets.len(), 6);
        assert!((pockets[0].center_x_mm - 35.0 * 30.0_f64.to_radians().cos()).abs() < 1.0e-9);
        assert!((pockets[0].center_y_mm - 17.5).abs() < 1.0e-9);
        let commands = plan.to_plan().commands;
        assert_eq!(commands.len(), 2);
        assert!(matches!(&commands[1], CadCommand::CreateCircularPocketPattern { count: 6, center, .. } if center.iter().all(|v| v.abs() < 1.0e-9)));
        let preview = plan.to_plan().preview(&NativeModelingSession::new()).unwrap();
        assert_eq!(preview.steps.len(), 2);
        assert_eq!(preview.steps[1].label, "圆周 Pocket 阵列");
    }

    #[test]
    fn pattern_coordinates_inherit_global_length_units() {
        let plan = plan_from_text("单位=cm 长方体 宽=12 高=10 深=2.5 线性孔阵列 数量=3 间距=2 方向=Y 起点X=0 起点Y=-2 孔半径=0.4 孔深=1").unwrap();
        let ModelingIntent::RectangularExtrusionWithMultiplePockets { pockets, .. } = &plan.request.intent else { panic!("expected expanded pattern pockets"); };
        assert_eq!(pockets.len(), 3);
        assert_eq!(pockets.iter().map(|hole| hole.center_y_mm).collect::<Vec<_>>(), vec![-20.0, 0.0, 20.0]);
        assert_eq!(pockets[0].center_x_mm, 0.0);
    }

    #[test]
    fn rejects_invalid_or_intersecting_hole_patterns() {
        assert!(plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 线性孔阵列 数量=17 间距=10mm 方向=X 孔半径=2mm 孔深=5mm").is_err());
        assert!(plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 线性孔阵列 数量=4 间距=5mm 方向=X 起点X=-10mm 起点Y=0mm 孔半径=3mm 孔深=5mm").is_err());
        assert!(plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 圆周孔阵列 数量=8 分布半径=10mm 起始角=0deg 孔半径=5mm 孔深=5mm").is_err());
        assert!(plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 圆周孔阵列 数量=6 分布半径=20mm 起始角=30 孔半径=3mm 孔深=5mm").is_err());
    }

    #[test]
    fn rectangular_pocket_builds_one_closed_four_line_profile() {
        let plan = plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 矩形槽 矩形槽宽=30mm 矩形槽长=20mm 矩形槽深=12mm 矩形槽中心X=5mm 矩形槽中心Y=-4mm 矩形槽方向角=30deg").unwrap();
        assert!(matches!(&plan.request.intent,
            ModelingIntent::RectangularExtrusionWithRectangularPocket {
                pocket_width_mm, pocket_height_mm, pocket_depth_mm, center_x_mm, center_y_mm, angle_degrees, ..
            } if *pocket_width_mm == 30.0 && *pocket_height_mm == 20.0 && *pocket_depth_mm == 12.0
                && *center_x_mm == 5.0 && *center_y_mm == -4.0 && *angle_degrees == 30.0));
        let commands = plan.to_plan().commands;
        assert_eq!(commands.len(), 2);
        let CadCommand::CreatePocket { sketch, .. } = &commands[1] else { panic!("expected rectangular Pocket"); };
        assert_eq!(sketch.entities.len(), 4);
        let preview = plan.to_plan().preview(&NativeModelingSession::new()).unwrap();
        assert_eq!(preview.steps.len(), 2);
    }

    #[test]
    fn rectangular_pocket_inherits_units_and_rejects_out_of_bounds_rotation() {
        let plan = plan_from_text("单位=cm 长方体 宽=12 高=10 深=3 矩形槽 矩形槽宽=2 矩形槽长=1 矩形槽深=1").unwrap();
        assert!(matches!(&plan.request.intent,
            ModelingIntent::RectangularExtrusionWithRectangularPocket { pocket_width_mm, pocket_height_mm, .. }
                if *pocket_width_mm == 20.0 && *pocket_height_mm == 10.0));
        assert!(plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 矩形槽 矩形槽宽=30mm 矩形槽长=20mm 矩形槽深=12mm 矩形槽中心X=40mm").is_err());
        assert!(plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 矩形槽 矩形槽宽=30mm 矩形槽长=20mm 矩形槽深=35mm").is_err());
        assert!(plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 矩形槽 矩形槽宽=30mm 矩形槽长=20mm 矩形槽深=12mm 矩形槽方向角=30").is_err());
    }

    #[test]
    fn counterbore_builds_deep_pilot_then_shallow_wide_seat() {
        let plan = plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 沉孔 底孔半径=3mm 底孔深度=18mm 沉孔半径=6mm 沉孔深度=4mm 沉孔中心X=10mm 沉孔中心Y=-5mm").unwrap();
        assert!(matches!(&plan.request.intent,
            ModelingIntent::RectangularExtrusionWithRectangularPocket {
                width_mm, height_mm, depth_mm, pocket_width_mm, pocket_height_mm,
                pocket_depth_mm, center_x_mm, center_y_mm, angle_degrees,
            } => vec![
                CadCommand::CreateRectangularExtrusion {
                    parameters: crate::cad::modeling::RectExtrudeParameters {
                        width: *width_mm, height: *height_mm, depth: *depth_mm,
                    },
                },
                CadCommand::CreatePocket {
                    sketch: rectangular_pocket_sketch(
                        *center_x_mm, *center_y_mm, *pocket_width_mm, *pocket_height_mm, *angle_degrees,
                    ),
                    depth_mm: *pocket_depth_mm,
                },
            ],
            ModelingIntent::RectangularExtrusionWithCounterborePocket {
                pilot_radius_mm, pilot_depth_mm, counterbore_radius_mm, counterbore_depth_mm,
                center_x_mm, center_y_mm, ..
            } if *pilot_radius_mm == 3.0 && *pilot_depth_mm == 18.0
                && *counterbore_radius_mm == 6.0 && *counterbore_depth_mm == 4.0
                && *center_x_mm == 10.0 && *center_y_mm == -5.0));
        let commands = plan.to_plan().commands;
        assert_eq!(commands.len(), 3);
        assert!(matches!(&commands[1], CadCommand::CreatePocket { depth_mm, sketch, .. }
            if *depth_mm == 18.0 && matches!(&sketch.entities[0].geometry,
                SketchEntityGeometry::Circle { radius: ParameterValue::Scalar { value, .. }, .. } if *value == 3.0)));
        assert!(matches!(&commands[2], CadCommand::CreatePocket { depth_mm, sketch, .. }
            if *depth_mm == 4.0 && matches!(&sketch.entities[0].geometry,
                SketchEntityGeometry::Circle { radius: ParameterValue::Scalar { value, .. }, .. } if *value == 6.0)));
        let preview = plan.to_plan().preview(&NativeModelingSession::new()).unwrap();
        assert_eq!(preview.steps.len(), 3);
    }

    #[test]
    fn counterbore_rejects_invalid_step_depth_diameter_and_boundary() {
        assert!(plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 沉孔 底孔半径=3mm 底孔深度=4mm 沉孔半径=6mm 沉孔深度=4mm").is_err());
        assert!(plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 沉孔 底孔半径=6mm 底孔深度=18mm 沉孔半径=3mm 沉孔深度=4mm").is_err());
        assert!(plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 沉孔 底孔半径=3mm 底孔深度=18mm 沉孔半径=6mm 沉孔深度=35mm").is_err());
        assert!(plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 沉孔 底孔半径=3mm 底孔深度=18mm 沉孔半径=6mm 沉孔深度=4mm 沉孔中心X=47mm").is_err());
    }

    #[test]
    fn parses_chinese_dimensions_and_converts_units() {
        let p = plan_from_text("长方体 宽=8cm 高=55mm 深=0.035m").unwrap();
        assert_eq!(p.request.intent, ModelingIntent::RectangularExtrusion { width_mm: 80.0, height_mm: 55.0, depth_mm: 35.0 });
    }
    #[test]
    fn rejects_missing_units_instead_of_guessing() {
        assert_eq!(plan_from_text("长方体 宽=80 高=55 深=35").unwrap_err(), PlanError::MissingUnit("宽度"));
    }
    #[test]
    fn parses_box_with_center_circular_pocket_as_two_dependent_commands() {
        let plan = plan_from_text("长方体 宽=80mm 高=60mm 深=20mm 开孔半径=8mm 孔深=12mm").unwrap();
        assert!(matches!(&plan.request.intent, ModelingIntent::RectangularExtrusionWithCircularPocket { .. }));
        let commands = plan.to_plan().commands;
        assert_eq!(commands.len(), 2);
        let expected_volume = 80.0 * 60.0 * 20.0 - std::f64::consts::PI * 8.0_f64.powi(2) * 12.0;
        assert!((plan.volume_mm3 - expected_volume).abs() < 1.0e-8);
        assert!(matches!(&commands[0], CadCommand::CreateRectangularExtrusion { .. }));
        assert!(matches!(&commands[1], CadCommand::CreatePocket { depth_mm, .. } if (*depth_mm - 12.0).abs() < f64::EPSILON));
        let session = NativeModelingSession::new();
        let preview = plan.to_plan().preview(&session).unwrap();
        assert_eq!(preview.steps.len(), 2);
        assert_eq!(preview.steps[0].label, "矩形拉伸");
        assert_eq!(preview.steps[1].label, "Pocket 切除");
        assert_eq!(session.document.features.len(), 0, "isolated preview must not mutate the active document");
    }

    #[test]
    fn parses_exact_slot_pocket_and_builds_closed_arc_profile() {
        let plan = plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 长圆孔长度=40mm 长圆孔宽度=10mm 槽深=12mm 槽中心X=5mm 槽中心Y=-4mm 槽方向角=30deg").unwrap();
        assert!(matches!(&plan.request.intent,
            ModelingIntent::RectangularExtrusionWithCounterborePocket {
                width_mm, height_mm, depth_mm, pilot_radius_mm, pilot_depth_mm,
                counterbore_radius_mm, counterbore_depth_mm, center_x_mm, center_y_mm,
            } => vec![
                CadCommand::CreateRectangularExtrusion {
                    parameters: crate::cad::modeling::RectExtrudeParameters {
                        width: *width_mm, height: *height_mm, depth: *depth_mm,
                    },
                },
                // Deep pilot first; the shallow, wider cut then creates the counterbore shoulder.
                CadCommand::CreatePocket {
                    sketch: circle_sketch("ai-counterbore-pilot", *center_x_mm, *center_y_mm, *pilot_radius_mm),
                    depth_mm: *pilot_depth_mm,
                },
                CadCommand::CreatePocket {
                    sketch: circle_sketch("ai-counterbore-seat", *center_x_mm, *center_y_mm, *counterbore_radius_mm),
                    depth_mm: *counterbore_depth_mm,
                },
            ],
            ModelingIntent::RectangularExtrusionWithSlotPocket {
                slot_length_mm, slot_width_mm, slot_depth_mm, center_x_mm, center_y_mm, angle_degrees, ..
            } if *slot_length_mm == 40.0 && *slot_width_mm == 10.0 && *slot_depth_mm == 12.0
                && *center_x_mm == 5.0 && *center_y_mm == -4.0 && *angle_degrees == 30.0));
        let commands = plan.to_plan().commands;
        assert_eq!(commands.len(), 2);
        let CadCommand::CreatePocket { sketch, .. } = &commands[1] else { panic!("expected slot Pocket"); };
        assert_eq!(sketch.entities.len(), 4);
        assert!(sketch.entities.iter().any(|entity| matches!(&entity.geometry, SketchEntityGeometry::Arc { .. })));
        let preview = plan.to_plan().preview(&NativeModelingSession::new()).unwrap();
        assert_eq!(preview.steps.len(), 2);
    }

    #[test]
    fn slot_dimensions_inherit_global_units_and_default_to_zero_angle() {
        let plan = plan_from_text("单位=cm 长方体 宽=12 高=10 深=3 长圆孔长度=4 长圆孔宽度=1 槽深=1 槽中心X=0 槽中心Y=0").unwrap();
        assert!(matches!(&plan.request.intent,
            ModelingIntent::RectangularExtrusionWithSlotPocket { slot_length_mm, slot_width_mm, slot_depth_mm, angle_degrees, .. }
                if *slot_length_mm == 40.0 && *slot_width_mm == 10.0 && *slot_depth_mm == 10.0 && *angle_degrees == 0.0));
    }

    #[test]
    fn rejects_invalid_or_out_of_bounds_slot_pockets() {
        assert!(plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 长圆孔长度=8mm 长圆孔宽度=10mm 槽深=5mm").is_err());
        assert!(plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 长圆孔长度=10mm 长圆孔宽度=10mm 槽深=5mm").is_err());
        assert!(plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 长圆孔长度=40mm 长圆孔宽度=10mm 槽深=35mm").is_err());
        assert!(plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 长圆孔长度=40mm 长圆孔宽度=10mm 槽深=5mm 槽中心X=40mm 槽中心Y=0mm").is_err());
        assert!(plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 长圆孔长度=40mm 长圆孔宽度=10mm 槽深=5mm 槽方向角=30").is_err());
    }

    #[test]
    fn parses_numbered_non_overlapping_holes_as_serial_pocket_commands() {
        let plan = plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 孔1X=-20mm 孔1Y=0mm 孔1半径=5mm 孔1深度=10mm 孔2X=20mm 孔2Y=0mm 孔2半径=5mm 孔2深度=15mm").unwrap();
        let ModelingIntent::RectangularExtrusionWithMultiplePockets { pockets, .. } = &plan.request.intent else { panic!("expected multi-pocket intent"); };
        assert_eq!(pockets.len(), 2);
        let commands = plan.to_plan().commands;
        assert_eq!(commands.len(), 3);
        assert!(matches!(&commands[1], CadCommand::CreatePocket { depth_mm, .. } if *depth_mm == 10.0));
        assert!(matches!(&commands[2], CadCommand::CreatePocket { depth_mm, .. } if *depth_mm == 15.0));
        let preview = plan.to_plan().preview(&NativeModelingSession::new()).unwrap();
        assert_eq!(preview.steps.len(), 3);
    }

    #[test]
    fn numbered_pockets_inherit_global_units() {
        let plan = plan_from_text("单位=cm 长方体 宽=10 高=8 深=3 孔1X=-2 孔1Y=0 孔1半径=0.5 孔1深度=1 孔2X=2 孔2Y=0 孔2半径=0.5 孔2深度=1.5").unwrap();
        let ModelingIntent::RectangularExtrusionWithMultiplePockets { width_mm, height_mm, depth_mm, pockets } = &plan.request.intent else { panic!("expected multi-pocket intent"); };
        assert_eq!((*width_mm, *height_mm, *depth_mm), (100.0, 80.0, 30.0));
        assert_eq!(pockets.len(), 2);
        assert_eq!((pockets[0].center_x_mm, pockets[0].radius_mm, pockets[0].depth_mm), (-20.0, 5.0, 10.0));
        assert_eq!((pockets[1].center_x_mm, pockets[1].radius_mm, pockets[1].depth_mm), (20.0, 5.0, 15.0));
    }

    #[test]
    fn rejects_numbered_pocket_fields_without_radius_and_more_than_sixteen() {
        assert!(plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 孔1X=0mm 孔1Y=0mm 孔1深度=10mm 孔2X=20mm 孔2Y=0mm 孔2半径=5mm 孔2深度=10mm").is_err());
        assert!(plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 孔17半径=5mm").is_err());
    }

    #[test]
    fn rejects_overlapping_or_non_contiguous_numbered_holes() {
        assert!(plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 孔1X=0mm 孔1Y=0mm 孔1半径=8mm 孔1深度=10mm 孔2X=10mm 孔2Y=0mm 孔2半径=8mm 孔2深度=10mm").is_err());
        assert!(plan_from_text("长方体 宽=100mm 高=80mm 深=30mm 孔1X=0mm 孔1Y=0mm 孔1半径=5mm 孔1深度=10mm 孔3X=30mm 孔3Y=0mm 孔3半径=5mm 孔3深度=10mm").is_err());
    }

    #[test]
    fn parses_pocket_dimensions_with_mixed_units() {
        let plan = plan_from_text("长方体 宽=8cm 高=60mm 深=2cm 开孔半径=0.8cm 孔深=1.2cm").unwrap();
        assert!(matches!(
            &plan.request.intent,
            ModelingIntent::RectangularExtrusionWithCircularPocket {
                width_mm, height_mm, depth_mm, hole_radius_mm, pocket_depth_mm,
                hole_center_x_mm, hole_center_y_mm,
            } if *width_mm == 80.0 && *height_mm == 60.0 && *depth_mm == 20.0
                && *hole_radius_mm == 8.0 && *pocket_depth_mm == 12.0
                && *hole_center_x_mm == 0.0 && *hole_center_y_mm == 0.0
        ));
    }

    #[test]
    fn parses_arbitrary_pocket_center_and_builds_offset_circle() {
        let plan = plan_from_text("长方体 宽=80mm 高=60mm 深=20mm 开孔半径=8mm 孔深=12mm 孔中心X=15mm 孔中心Y=-10mm").unwrap();
        let commands = plan.to_plan().commands;
        let CadCommand::CreatePocket { sketch, .. } = &commands[1] else { panic!("expected Pocket"); };
        assert!(matches!(&sketch.entities[0].geometry,
            SketchEntityGeometry::Circle { center, .. } if *center == [15.0, -10.0]));
        assert!(plan.feature_steps.iter().any(|step| step.contains("(15.000, -10.000)")));
    }

    #[test]
    fn pocket_center_uses_declared_global_unit_and_accepts_negative_coordinates() {
        let plan = plan_from_text("单位=cm 长方体 宽=8 高=6 深=2 开孔半径=0.8 孔深=1.2 孔中心X=1.5 孔中心Y=-1").unwrap();
        assert!(matches!(&plan.request.intent,
            ModelingIntent::RectangularExtrusionWithCircularPocket { hole_center_x_mm, hole_center_y_mm, .. }
                if *hole_center_x_mm == 15.0 && *hole_center_y_mm == -10.0));
    }

    #[test]
    fn rejects_pocket_center_that_places_circle_outside_base() {
        assert!(plan_from_text("长方体 宽=80mm 高=60mm 深=20mm 开孔半径=8mm 孔深=12mm 孔中心X=35mm 孔中心Y=0mm").is_err());
        assert!(plan_from_text("长方体 宽=80mm 高=60mm 深=20mm 开孔半径=8mm 孔深=12mm 孔中心X=0mm 孔中心Y=-25mm").is_err());
    }

    #[test]
    fn rejects_pocket_larger_than_base_or_through_depth() {
        assert!(plan_from_text("长方体 宽=20mm 高=20mm 深=10mm 开孔半径=10mm 孔深=5mm").is_err());
        assert!(plan_from_text("长方体 宽=80mm 高=60mm 深=10mm 开孔半径=5mm 孔深=12mm").is_err());
    }

    #[test]
    fn parses_selected_edge_fillet_only_with_persistent_edge_context() {
        assert_eq!(plan_from_text("圆角 半径=2mm").unwrap_err(), PlanError::MissingTopologySelection);
        let reference = TopologyReference {
            source_feature: "extrude-main".into(),
            kind: TopologyReferenceKind::Edge,
            persistent_name: "edge:test:1".into(),
        };
        let plan = plan_from_text_with_selection("圆角 半径=2mm", &[reference.clone()]).unwrap();
        assert_eq!(plan.feature_steps.len(), 1);
        assert!(matches!(&plan.request.intent, ModelingIntent::FilletSelectedEdges { radius_mm } if (*radius_mm - 2.0).abs() < f64::EPSILON));
        assert_eq!(plan.to_plan().commands, vec![CadCommand::CreateFillet { edges: vec![reference], radius_mm: 2.0 }]);
    }

    #[test]
    fn parses_selected_edge_chamfer_and_converts_units() {
        let reference = TopologyReference {
            source_feature: "extrude-main".into(),
            kind: TopologyReferenceKind::Edge,
            persistent_name: "edge:test:2".into(),
        };
        let plan = plan_from_text_with_selection("倒角 距离=0.2cm", &[reference]).unwrap();
        assert!(matches!(&plan.request.intent, ModelingIntent::ChamferSelectedEdges { distance_mm } if (*distance_mm - 2.0).abs() < f64::EPSILON));
    }

    #[test]
    fn parses_cylinder_extrusion_and_builds_native_sketch_command() {
        let plan = plan_from_text("圆柱 直径=40mm 拉伸深度=75mm").unwrap();
        assert!(matches!(&plan.request.intent,
            ModelingIntent::CircularExtrusion { radius_mm, depth_mm }
                if (*radius_mm - 20.0).abs() < f64::EPSILON && (*depth_mm - 75.0).abs() < f64::EPSILON));
        let commands = plan.to_plan().commands;
        assert_eq!(commands.len(), 1);
        assert!(matches!(&commands[0], CadCommand::CreateSketchExtrusion { depth_mm, sketch }
            if *depth_mm == 75.0 && matches!(&sketch.entities[0].geometry,
                SketchEntityGeometry::Circle { center, radius }
                    if *center == [0.0, 0.0] && matches!(radius, ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter } if *value == 20.0))));
        assert!((plan.volume_mm3 - std::f64::consts::PI * 20.0 * 20.0 * 75.0).abs() < 1.0e-6);
    }

    #[test]
    fn parses_cylinder_radius_and_global_units_without_guessing() {
        let plan = plan_from_text("单位=cm 圆柱 半径=1.5 高度=8").unwrap();
        assert!(matches!(&plan.request.intent,
            ModelingIntent::CircularExtrusion { radius_mm, depth_mm }
                if *radius_mm == 15.0 && *depth_mm == 80.0));
        assert!(plan_from_text("圆柱 直径=40 拉伸深度=75mm").is_err());
        assert!(plan_from_text("圆柱 直径=40mm 拉伸深度=0mm").is_err());
    }

    #[test]
    fn rejects_unsupported_intent() {
        assert_eq!(plan_from_text("创建一个齿轮").unwrap_err(), PlanError::UnsupportedIntent);
    }
}

fn circle_sketch(id: &str, center_x: f64, center_y: f64, radius: f64) -> SketchDefinition {
    SketchDefinition {
        plane: SketchPlane::GlobalXy,
        entities: vec![SketchEntity {
            id: id.into(),
            geometry: SketchEntityGeometry::Circle {
                center: [center_x, center_y],
                radius: ParameterValue::Scalar { value: radius, unit: ParameterUnit::Millimeter },
            },
        }],
        constraints: Vec::new(),
    }
}

impl FeaturePlan {
    /// Compile the reviewed intent into an ordered native command plan.
    pub fn to_plan(&self) -> CadPlan {
        let commands = match &self.request.intent {
            ModelingIntent::LoftedRectangularSections { sections, ruled } => vec![
                CadCommand::CreateLoft {
                    sections: sections.iter().map(|section| SketchDefinition {
                        plane: SketchPlane::GlobalXy,
                        entities: vec![
                            SketchEntity { id: "loft-p0".into(), geometry: SketchEntityGeometry::Line { start: [-section.width_mm * 0.5, -section.height_mm * 0.5], end: [section.width_mm * 0.5, -section.height_mm * 0.5] } },
                            SketchEntity { id: "loft-p1".into(), geometry: SketchEntityGeometry::Line { start: [section.width_mm * 0.5, -section.height_mm * 0.5], end: [section.width_mm * 0.5, section.height_mm * 0.5] } },
                            SketchEntity { id: "loft-p2".into(), geometry: SketchEntityGeometry::Line { start: [section.width_mm * 0.5, section.height_mm * 0.5], end: [-section.width_mm * 0.5, section.height_mm * 0.5] } },
                            SketchEntity { id: "loft-p3".into(), geometry: SketchEntityGeometry::Line { start: [-section.width_mm * 0.5, section.height_mm * 0.5], end: [-section.width_mm * 0.5, -section.height_mm * 0.5] } },
                        ],
                        constraints: Vec::new(),
                    }).collect(),
                    offsets: sections.iter().map(|section| [0.0, 0.0, section.z_mm]).collect(),
                    ruled: *ruled,
                },
            ],

            ModelingIntent::RectangularExtrusionWithThroughAllPocket {
                width_mm, height_mm, depth_mm, hole_radius_mm, hole_center_x_mm, hole_center_y_mm,
            } => vec![
                CadCommand::CreateRectangularExtrusion {
                    parameters: crate::cad::modeling::RectExtrudeParameters {
                        width: *width_mm, height: *height_mm, depth: *depth_mm,
                    },
                },
                CadCommand::CreateThroughAllPocket {
                    sketch: SketchDefinition {
                        plane: SketchPlane::GlobalXy,
                        entities: vec![SketchEntity {
                            id: "ai-through-hole".into(),
                            geometry: SketchEntityGeometry::Circle {
                                center: [*hole_center_x_mm, *hole_center_y_mm],
                                radius: ParameterValue::Scalar { value: *hole_radius_mm, unit: ParameterUnit::Millimeter },
                            },
                        }],
                        constraints: Vec::new(),
                    },
                },
            ],
            ModelingIntent::CircularExtrusion { radius_mm, depth_mm } => vec![
                CadCommand::CreateSketchExtrusion {
                    sketch: SketchDefinition {
                        plane: SketchPlane::GlobalXy,
                        entities: vec![SketchEntity {
                            id: "ai-cylinder-profile".into(),
                            geometry: SketchEntityGeometry::Circle {
                                center: [0.0, 0.0],
                                radius: ParameterValue::Scalar { value: *radius_mm, unit: ParameterUnit::Millimeter },
                            },
                        }],
                        constraints: Vec::new(),
                    },
                    depth_mm: *depth_mm,
                },
            ],
            ModelingIntent::RectangularExtrusionWithBooleanTool {
                width_mm, height_mm, depth_mm, tool_width_mm, tool_height_mm, tool_depth_mm,
                tool_center_x_mm, tool_center_y_mm, operation,
            } => vec![
                CadCommand::CreateRectangularExtrusion { parameters: crate::cad::modeling::RectExtrudeParameters { width: *width_mm, height: *height_mm, depth: *depth_mm } },
                CadCommand::CreateBooleanFromSketch {
                    tool_sketch: rectangular_pocket_sketch(*tool_center_x_mm, *tool_center_y_mm, *tool_width_mm, *tool_height_mm, 0.0),
                    tool_depth_mm: *tool_depth_mm, operation: *operation,
                },
            ],
            ModelingIntent::RectangularExtrusion { width_mm, height_mm, depth_mm } => vec![
                CadCommand::CreateRectangularExtrusion {
                    parameters: crate::cad::modeling::RectExtrudeParameters {
                        width: *width_mm, height: *height_mm, depth: *depth_mm,
                    },
                }
            ],
            ModelingIntent::RectangularExtrusionWithCircularPocket {
                width_mm, height_mm, depth_mm, hole_radius_mm, pocket_depth_mm, hole_center_x_mm, hole_center_y_mm,
            } => vec![
                CadCommand::CreateRectangularExtrusion {
                    parameters: crate::cad::modeling::RectExtrudeParameters {
                        width: *width_mm, height: *height_mm, depth: *depth_mm,
                    },
                },
                CadCommand::CreatePocket {
                    sketch: SketchDefinition {
                        plane: SketchPlane::GlobalXy,
                        entities: vec![SketchEntity {
                            id: "ai-center-hole".into(),
                            geometry: SketchEntityGeometry::Circle {
                                center: [*hole_center_x_mm, *hole_center_y_mm],
                                radius: ParameterValue::Scalar {
                                    value: *hole_radius_mm,
                                    unit: ParameterUnit::Millimeter,
                                },
                            },
                        }],
                        constraints: Vec::new(),
                    },
                    depth_mm: *pocket_depth_mm,
                },
            ],
            ModelingIntent::RectangularExtrusionWithSlotPocket {
                width_mm, height_mm, depth_mm, slot_length_mm, slot_width_mm, slot_depth_mm,
                center_x_mm, center_y_mm, angle_degrees,
            } => vec![
                CadCommand::CreateRectangularExtrusion {
                    parameters: crate::cad::modeling::RectExtrudeParameters {
                        width: *width_mm, height: *height_mm, depth: *depth_mm,
                    },
                },
                CadCommand::CreatePocket {
                    sketch: slot_sketch(*center_x_mm, *center_y_mm, *slot_length_mm, *slot_width_mm, *angle_degrees),
                    depth_mm: *slot_depth_mm,
                },
            ],
            ModelingIntent::RectangularExtrusionWithMultiplePockets { width_mm, height_mm, depth_mm, pockets } => {
                let mut commands = vec![CadCommand::CreateRectangularExtrusion {
                    parameters: crate::cad::modeling::RectExtrudeParameters {
                        width: *width_mm, height: *height_mm, depth: *depth_mm,
                    },
                }];
                let source_lower = self.request.source_text.to_ascii_lowercase();
                if source_lower.contains("圆周孔阵列") || source_lower.contains("circular hole pattern") {
                    let first = pockets.first().expect("validated circular pattern is non-empty");
                    let center = [
                        pockets.iter().map(|hole| hole.center_x_mm).sum::<f64>() / pockets.len() as f64,
                        pockets.iter().map(|hole| hole.center_y_mm).sum::<f64>() / pockets.len() as f64,
                    ];
                    commands.push(CadCommand::CreateCircularPocketPattern {
                        sketch: SketchDefinition {
                            plane: SketchPlane::GlobalXy,
                            entities: vec![SketchEntity {
                                id: "ai-circular-pattern-seed".into(),
                                geometry: SketchEntityGeometry::Circle {
                                    center: [first.center_x_mm, first.center_y_mm],
                                    radius: ParameterValue::Scalar { value: first.radius_mm, unit: ParameterUnit::Millimeter },
                                },
                            }],
                            constraints: Vec::new(),
                        },
                        depth_mm: first.depth_mm, count: pockets.len() as u32, center,
                    });
                } else if source_lower.contains("线性孔阵列") || source_lower.contains("linear hole pattern") {
                    let first = pockets.first().expect("validated linear pattern is non-empty");
                    let second = pockets.get(1).expect("validated linear pattern has at least two instances");
                    let dx = second.center_x_mm - first.center_x_mm;
                    let dy = second.center_y_mm - first.center_y_mm;
                    let spacing_mm = dx.hypot(dy);
                    commands.push(CadCommand::CreateLinearPocketPattern {
                        sketch: SketchDefinition {
                            plane: SketchPlane::GlobalXy,
                            entities: vec![SketchEntity {
                                id: "ai-linear-pattern-seed".into(),
                                geometry: SketchEntityGeometry::Circle {
                                    center: [first.center_x_mm, first.center_y_mm],
                                    radius: ParameterValue::Scalar { value: first.radius_mm, unit: ParameterUnit::Millimeter },
                                },
                            }],
                            constraints: Vec::new(),
                        },
                        depth_mm: first.depth_mm, count: pockets.len() as u32, spacing_mm,
                        direction: [dx / spacing_mm, dy / spacing_mm],
                    });
                } else {
                    for (index, hole) in pockets.iter().enumerate() {
                        commands.push(CadCommand::CreatePocket {
                            sketch: SketchDefinition {
                                plane: SketchPlane::GlobalXy,
                                entities: vec![SketchEntity {
                                    id: format!("ai-hole-{}", index + 1),
                                    geometry: SketchEntityGeometry::Circle {
                                        center: [hole.center_x_mm, hole.center_y_mm],
                                        radius: ParameterValue::Scalar { value: hole.radius_mm, unit: ParameterUnit::Millimeter },
                                    },
                                }],
                                constraints: Vec::new(),
                            },
                            depth_mm: hole.depth_mm,
                        });
                    }
                }
                commands
            },
            ModelingIntent::FilletSelectedEdges { radius_mm } =>
                vec![CadCommand::CreateFillet { edges: self.selected_topology.clone(), radius_mm: *radius_mm }],
            ModelingIntent::ChamferSelectedEdges { distance_mm } =>
                vec![CadCommand::CreateChamfer { edges: self.selected_topology.clone(), distance_mm: *distance_mm }],
        };
        CadPlan { commands }
    }

    /// Compatibility helper returning the first native operation.
    /// Use to_plan for intents that contain dependent features.
    pub fn to_command(&self) -> CadCommand {
        self.to_plan().commands.into_iter().next().expect("FeaturePlan always produces at least one command")
    }
}
