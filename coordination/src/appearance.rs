//! Navisworks Appearance Profiler rules and XML exchange format.
//! Ported from NwcIO Compatibility `NwcAppearanceProfilerTypes.cs` +
//! `NwcXmlAppearanceProfilerSerializer.cs`. Reuses `sets::SearchCondition`.
use crate::sets::{SearchCondition, SearchOperator, SearchNode};

/// RGBA color with f32 channels (0..1), matching NwcIO `RgbaColor`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RgbaColor { pub r: f32, pub g: f32, pub b: f32, pub a: f32 }
impl RgbaColor {
    pub const WHITE: Self = Self { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };
    pub fn new(r: f32, g: f32, b: f32, a: f32) -> Self { Self { r, g, b, a } }
    /// Packs to egui-friendly 0xAARRGGBB u32.
    pub fn to_u32(self) -> u32 {
        let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
        (c(self.a) << 24) | (c(self.r) << 16) | (c(self.g) << 8) | c(self.b)
    }
    /// Builds from an 0xAARRGGBB (or 0xRRGGBB with alpha=1) value.
    pub fn from_u32(v: u32, has_alpha: bool) -> Self {
        let has_a = has_alpha || (v >> 24) != 0;
        let f = |x: u32| (x as f32) / 255.0;
        if has_a {
            Self { r: f((v >> 16) & 0xFF), g: f((v >> 8) & 0xFF), b: f(v & 0xFF), a: f((v >> 24) & 0xFF) }
        } else {
            Self { r: f((v >> 16) & 0xFF), g: f((v >> 8) & 0xFF), b: f(v & 0xFF), a: 1.0 }
        }
    }
}

/// A single profiler rule: override color/transparency for nodes matching a condition.
#[derive(Clone, Debug, PartialEq)]
pub struct AppearanceRule {
    pub name: String,
    pub enabled: bool,
    pub condition: SearchCondition,
    pub color: RgbaColor,
    /// 0.0 = opaque, 1.0 = fully transparent.
    pub transparency: f32,
}
impl AppearanceRule {
    pub fn new(name: impl Into<String>, condition: SearchCondition, color: RgbaColor, transparency: f32) -> Self {
        Self { name: name.into(), enabled: true, condition, color, transparency }
    }
    pub fn from_parts(name: impl Into<String>, category: &str, property: &str, op: SearchOperator,
                      value: &str, color: RgbaColor, transparency: f32) -> Self {
        Self::new(name, SearchCondition::new(category, property, op, value), color, transparency)
    }
    pub fn matches(&self, node: &SearchNode) -> bool { self.enabled && self.condition.evaluate(node) }
    /// Effective alpha stored on the material (1 - transparency).
    pub fn effective_alpha(&self) -> f32 { (1.0 - self.transparency).clamp(0.0, 1.0) }
}

/// Ordered set of rules. First matching rule wins when applied.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AppearanceProfiler { pub rules: Vec<AppearanceRule> }
impl AppearanceProfiler {
    pub fn new() -> Self { Self::default() }
    pub fn add_rule(&mut self, rule: AppearanceRule) { self.rules.push(rule); }
    /// Returns the index of the first rule matching `node`, if any.
    pub fn match_rule(&self, node: &SearchNode) -> Option<usize> {
        self.rules.iter().position(|r| r.matches(node))
    }
    /// Resolves the effective color (with alpha) for a node, or None when no rule matches.
    pub fn color_for(&self, node: &SearchNode) -> Option<RgbaColor> {
        self.match_rule(node).map(|i| {
            let r = &self.rules[i];
            RgbaColor::new(r.color.r, r.color.g, r.color.b, r.effective_alpha())
        })
    }
}

const SCHEMA_LOCATION: &str = "http://download.autodesk.com/us/navisworks/schemas/nw-exchange-12.0.xsd";

/// Numeric formatter matching C# "0.######" (no trailing zeros, at least one integer digit).
fn fmt_f32(v: f32) -> String {
    let mut s = format!("{:.6}", v);
    while s.contains('.') && s.ends_with('0') { s.pop(); }
    if s.ends_with('.') { s.pop(); }
    if s == "-0" { s = "0".into(); }
    s
}
fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
        .replace('"', "&quot;").replace('\'', "&apos;")
}

/// Serializes to the Navisworks Appearance Profiler XML.
pub fn to_xml(profiler: &AppearanceProfiler) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<exchange xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"");
    out.push_str(&format!(" xsi:noNamespaceSchemaLocation=\"{}\">\n", SCHEMA_LOCATION));
    out.push_str("  <appearanceprofiler>\n    <rules>\n");
    for rule in &profiler.rules {
        out.push_str(&format!("      <rule name=\"{}\" enabled=\"{}\">\n",
            esc(&rule.name), if rule.enabled { "true" } else { "false" }));
        out.push_str(&format!("        <color r=\"{}\" g=\"{}\" b=\"{}\" />\n",
            fmt_f32(rule.color.r), fmt_f32(rule.color.g), fmt_f32(rule.color.b)));
        out.push_str(&format!("        <transparency>{}</transparency>\n", fmt_f32(rule.transparency)));
        let c = &rule.condition;
        out.push_str(&format!("        <conditions>\n          <condition category=\"{}\" property=\"{}\" operator=\"{}\" value=\"{}\" />\n        </conditions>\n",
            esc(&c.category), esc(&c.property), c.operator.format(), esc(&c.value)));
        out.push_str("      </rule>\n");
    }
    out.push_str("    </rules>\n  </appearanceprofiler>\n</exchange>\n");
    out
}

/// Parses Appearance Profiler XML.
pub fn from_xml(xml: &str) -> Result<AppearanceProfiler, String> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| e.to_string())?;
    let mut profiler = AppearanceProfiler::new();
    let rules_root = doc.descendants().find(|n| n.has_tag_name("appearanceprofiler"))
        .and_then(|n| n.children().find(|c| c.has_tag_name("rules")))
        .or_else(|| doc.descendants().find(|n| n.has_tag_name("rules")));
    let Some(root) = rules_root else { return Ok(profiler); };
    for rule_elem in root.children().filter(|n| n.has_tag_name("rule")) {
        let name = rule_elem.attribute("name").unwrap_or("Rule").to_string();
        let enabled = rule_elem.attribute("enabled").map(|v| v.eq_ignore_ascii_case("true")).unwrap_or(true);
        let color = rule_elem.children().find(|n| n.has_tag_name("color")).map(|e| {
            let f = |a: &str| e.attribute(a).and_then(|v| v.parse::<f32>().ok()).unwrap_or(1.0);
            RgbaColor::new(f("r"), f("g"), f("b"), 1.0)
        }).unwrap_or(RgbaColor::WHITE);
        let transparency = rule_elem.children().find(|n| n.has_tag_name("transparency"))
            .and_then(|e| e.text()).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
        let mut condition = SearchCondition::default();
        if let Some(cond) = rule_elem.descendants().find(|n| n.has_tag_name("condition")) {
            condition.category = cond.attribute("category").unwrap_or("Item").to_string();
            condition.property = cond.attribute("property").unwrap_or("Name").to_string();
            condition.operator = SearchOperator::parse(cond.attribute("operator")).unwrap_or(SearchOperator::Equals);
            condition.value = cond.attribute("value").unwrap_or("").to_string();
        }
        profiler.rules.push(AppearanceRule { name, enabled, color, transparency, condition });
    }
    Ok(profiler)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn color_packing() {
        let c = RgbaColor::new(1.0, 0.0, 0.0, 0.5);
        assert_eq!(c.to_u32(), 0x80FF0000);
        let back = RgbaColor::from_u32(c.to_u32(), true);
        assert!((back.r - 1.0).abs() < 0.01 && (back.a - 0.5).abs() < 0.01);
    }
    #[test]
    fn rule_matching_and_color() {
        let mut p = AppearanceProfiler::new();
        p.add_rule(AppearanceRule::from_parts("HVAC", "Item", "Class", SearchOperator::Contains,
            "Duct", RgbaColor::new(0.0, 1.0, 0.0, 1.0), 0.25));
        let node = SearchNode { name: "Duct-1".into(), class: "LcDuct".into(), id: 1, guid: None, properties: vec![] };
        let color = p.color_for(&node).unwrap();
        assert!((color.a - 0.75).abs() < 1e-6);
        let other = SearchNode { class: "Pipe".into(), ..node };
        assert!(p.color_for(&other).is_none());
    }
    #[test]
    fn xml_roundtrip() {
        let mut p = AppearanceProfiler::new();
        p.add_rule(AppearanceRule::from_parts("Pipes", "Item", "Name", SearchOperator::StartsWith,
            "P-", RgbaColor::new(0.2, 0.4, 0.6, 1.0), 0.1));
        let xml = to_xml(&p);
        let back = from_xml(&xml).unwrap();
        assert_eq!(back.rules.len(), 1);
        assert_eq!(back.rules[0].name, "Pipes");
        assert_eq!(back.rules[0].condition.operator, SearchOperator::StartsWith);
        assert!((back.rules[0].color.r - 0.2).abs() < 1e-6);
        assert!((back.rules[0].transparency - 0.1).abs() < 1e-6);
    }
}
