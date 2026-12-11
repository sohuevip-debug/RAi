use super::request::{LengthUnit, ModelingIntent, ModelingRequest};

#[derive(Debug, Clone, PartialEq)]
pub struct FeaturePlan { pub request: ModelingRequest, pub feature_steps: Vec<String>, pub volume_mm3: f64 }

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    EmptyRequest, UnsupportedIntent, MissingDimension(&'static str),
    MissingUnit(&'static str), InvalidNumber(&'static str), OutOfRange(&'static str),
}
impl std::fmt::Display for PlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyRequest => write!(f, "请输入建模需求。"),
            Self::UnsupportedIntent => write!(f, "当前解析器只支持明确描述的矩形拉伸/长方体。"),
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
    let source = text.trim();
    if source.is_empty() { return Err(PlanError::EmptyRequest); }
    let lower = source.to_ascii_lowercase();
    if !["长方体", "矩形拉伸", "矩形 拉伸", "box", "rectangular extrusion"]
        .iter().any(|needle| lower.contains(needle)) { return Err(PlanError::UnsupportedIntent); }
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
    })
}
fn parse_global_unit(text: &str) -> Option<LengthUnit> {
    for marker in ["单位=", "单位:", "unit=", "unit:"] {
        if let Some(index) = text.find(marker) {
            if let Some(unit) = LengthUnit::parse_suffix(&text[index + marker.len()..]) { return Some(unit); }
        }
    }
    None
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
    fn rejects_unsupported_intent() {
        assert_eq!(plan_from_text("创建一个齿轮").unwrap_err(), PlanError::UnsupportedIntent);
    }
}

impl FeaturePlan {
    /// Compile the reviewed typed intent into a native command; no geometry is executed here.
    pub fn to_plan(&self) -> crate::cad::command::CadPlan {\n        crate::cad::command::CadPlan { commands: vec![self.to_command()] }\n    }\n\n    pub fn to_command(&self) -> crate::cad::command::CadCommand {
        match &self.request.intent {
            ModelingIntent::RectangularExtrusion { width_mm, height_mm, depth_mm } =>
                crate::cad::command::CadCommand::CreateRectangularExtrusion {
                    parameters: crate::cad::modeling::RectExtrudeParameters {
                        width: *width_mm,
                        height: *height_mm,
                        depth: *depth_mm,
                    },
                },
        }
    }
}
