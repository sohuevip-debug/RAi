//! Navisworks Selection Sets / Search Sets and their XML exchange format.
//! Ported from NwcIO `Model/Sets/NwcSetTypes.cs` + `NwcXmlSetSerializer.cs`.
//! Condition evaluation is over a minimal `SearchNode` projection so the core
//! stays independent of the scene-graph/document implementation.
use std::time::{SystemTime, UNIX_EPOCH};

/// Dynamic search comparison operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchOperator {
    Equals, NotEquals, Contains, StartsWith, EndsWith, Wildcard,
    GreaterThan, LessThan, GreaterThanOrEqual, LessThanOrEqual,
}
impl SearchOperator {
    pub fn format(self) -> &'static str {
        match self {
            Self::Equals => "equals", Self::NotEquals => "not_equals",
            Self::Contains => "contains", Self::StartsWith => "starts_with",
            Self::EndsWith => "ends_with", Self::Wildcard => "wildcard",
            Self::GreaterThan => "greater_than", Self::LessThan => "less_than",
            Self::GreaterThanOrEqual => "greater_or_equal", Self::LessThanOrEqual => "less_or_equal",
        }
    }
    pub fn parse(s: Option<&str>) -> Result<Self, String> {
        match s.unwrap_or("").trim().to_ascii_lowercase().as_str() {
            "" | "equals" => Ok(Self::Equals),
            "not_equals" | "notequals" | "!=" => Ok(Self::NotEquals),
            "contains" => Ok(Self::Contains),
            "starts_with" | "startswith" => Ok(Self::StartsWith),
            "ends_with" | "endswith" => Ok(Self::EndsWith),
            "wildcard" => Ok(Self::Wildcard),
            "greater_than" | "greaterthan" | ">" => Ok(Self::GreaterThan),
            "less_than" | "lessthan" | "<" => Ok(Self::LessThan),
            "greater_or_equal" | "greater_equal" | ">=" => Ok(Self::GreaterThanOrEqual),
            "less_or_equal" | "less_equal" | "<=" => Ok(Self::LessThanOrEqual),
            other => Err(format!("Unknown search condition operator '{other}'")),
        }
    }
}

fn new_guid_string() -> String {
    // Time-based 128-bit value formatted as a GUID. Uniqueness is sufficient for round-trips.
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let v = nanos ^ ((std::process::id() as u128) << 64);
    format!("{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
        (v >> 96) as u32, (v >> 80) as u16, (v >> 64) as u16, (v >> 48) as u16, v & 0xFFFF_FFFF_FFFF)
}

/// A single criterion in a search set / appearance rule.
#[derive(Clone, Debug, PartialEq)]
pub struct SearchCondition {
    pub category: String,
    pub property: String,
    pub operator: SearchOperator,
    pub value: String,
    pub flags: Option<String>,
    pub internal_category: Option<String>,
    pub internal_property: Option<String>,
    pub value_type: String,
}
impl Default for SearchCondition {
    fn default() -> Self {
        Self { category: "Item".into(), property: "Name".into(), operator: SearchOperator::Equals,
               value: String::new(), flags: None, internal_category: None,
               internal_property: None, value_type: "wstring".into() }
    }
}
impl SearchCondition {
    pub fn new(category: impl Into<String>, property: impl Into<String>, op: SearchOperator, value: impl Into<String>) -> Self {
        Self { category: category.into(), property: property.into(), operator: op, value: value.into(), ..Default::default() }
    }

    /// Minimal scene-node projection: builtin name/class/id/guid plus arbitrary properties.
    pub fn evaluate(&self, node: &SearchNode) -> bool {
        let mut candidates: Vec<(String, bool)> = Vec::new();
        if self.category.eq_ignore_ascii_case("Item") {
            if self.property.eq_ignore_ascii_case("Name") { candidates.push((node.name.clone(), false)); }
            if self.property.eq_ignore_ascii_case("Class") || self.property.eq_ignore_ascii_case("Type") { candidates.push((node.class.clone(), false)); }
            if self.property.eq_ignore_ascii_case("Id") { candidates.push((node.id.to_string(), true)); }
            if self.property.eq_ignore_ascii_case("Guid") {
                if let Some(g) = &node.guid { candidates.push((g.clone(), false)); }
            }
        }
        for (cat, prop, val) in &node.properties {
            let cat_match = self.category.is_empty() || cat.eq_ignore_ascii_case(&self.category);
            if cat_match && prop.eq_ignore_ascii_case(&self.property) {
                candidates.push((val.clone(), false));
            }
        }
        let comparison = if self.operator == SearchOperator::NotEquals { SearchOperator::Equals } else { self.operator };
        let mut has_valid = false;
        for (candidate, is_numeric) in candidates {
            if is_numeric && self.value.parse::<f64>().ok().filter(|v| v.is_finite()).is_none() { continue; }
            has_valid = true;
            let matches = if is_numeric { match_numeric_str(&candidate, &self.value, comparison) }
                          else { match_str(&candidate, &self.value, comparison) };
            if matches { return self.operator != SearchOperator::NotEquals; }
        }
        self.operator == SearchOperator::NotEquals && has_valid
    }
}

#[derive(Clone, Debug, Default)]
pub struct SearchNode {
    pub name: String,
    pub class: String,
    pub id: i64,
    pub guid: Option<String>,
    /// (category, property, value) triples.
    pub properties: Vec<(String, String, String)>,
}

fn match_str(actual: &str, target: &str, op: SearchOperator) -> bool {
    let a = actual.to_ascii_lowercase();
    let t = target.to_ascii_lowercase();
    match op {
        SearchOperator::Equals => a == t,
        SearchOperator::NotEquals => a != t,
        SearchOperator::Contains => a.contains(&t),
        SearchOperator::StartsWith => a.starts_with(&t),
        SearchOperator::EndsWith => a.ends_with(&t),
        SearchOperator::Wildcard => matches_wildcard(&a, &t),
        SearchOperator::GreaterThan | SearchOperator::GreaterThanOrEqual
        | SearchOperator::LessThan | SearchOperator::LessThanOrEqual => match_numeric_str(actual, target, op),
    }
}
fn match_numeric(a: f64, target: &str, op: SearchOperator) -> bool {
    let b = match target.parse::<f64>() { Ok(v) => v, Err(_) => return false };
    match op {
        SearchOperator::Equals => (a - b).abs() < 1e-9,
        SearchOperator::NotEquals => (a - b).abs() >= 1e-9,
        SearchOperator::GreaterThan => a > b,
        SearchOperator::GreaterThanOrEqual => a >= b,
        SearchOperator::LessThan => a < b,
        SearchOperator::LessThanOrEqual => a <= b,
        _ => false,
    }
}
fn match_numeric_str(actual: &str, target: &str, op: SearchOperator) -> bool {
    match (actual.parse::<f64>(), target.parse::<f64>()) {
        (Ok(a), Ok(_)) => match_numeric(a, target, op),
        _ => false,
    }
}
fn matches_wildcard(text: &str, pattern: &str) -> bool {
    // Glob with * and ?, ASCII case-insensitive (callers lower-case inputs).
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut match_idx = 0usize;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) { pi += 1; ti += 1; }
        else if pi < p.len() && p[pi] == '*' { star = Some(pi); pi += 1; match_idx = ti; }
        else if let Some(s) = star { pi = s + 1; match_idx += 1; ti = match_idx; }
        else { return false; }
    }
    while pi < p.len() && p[pi] == '*' { pi += 1; }
    pi == p.len()
}

/// An item in the Navisworks Sets hierarchy.
#[derive(Clone, Debug, PartialEq)]
pub enum SetItem {
    Folder { name: String, guid: String, comment: Option<String>, children: Vec<SetItem> },
    Selection { name: String, guid: String, comment: Option<String>, node_ids: Vec<i64>, node_paths: Vec<String> },
    Search {
        name: String, guid: String, comment: Option<String>,
        conditions: Vec<SearchCondition>, match_all: bool,
    },
}
impl SetItem {
    pub fn name(&self) -> &str {
        match self {
            Self::Folder { name, .. } | Self::Selection { name, .. } | Self::Search { name, .. } => name,
        }
    }
    pub fn new_guid() -> String { new_guid_string() }
    pub fn selection(name: impl Into<String>, node_ids: Vec<i64>) -> Self {
        Self::Selection { name: name.into(), guid: Self::new_guid(), comment: None, node_ids, node_paths: Vec::new() }
    }
    pub fn search(name: impl Into<String>, conditions: Vec<SearchCondition>, match_all: bool) -> Self {
        Self::Search { name: name.into(), guid: Self::new_guid(), comment: None, conditions, match_all }
    }
    pub fn folder(name: impl Into<String>, children: Vec<SetItem>) -> Self {
        Self::Folder { name: name.into(), guid: Self::new_guid(), comment: None, children }
    }
    /// Whether a node matches this set (selection sets match by id/path via caller-provided identity).
    pub fn matches(&self, node: &SearchNode) -> bool {
        match self {
            Self::Search { conditions, match_all, .. } => {
                if conditions.is_empty() { return true; }
                if *match_all { conditions.iter().all(|c| c.evaluate(node)) }
                else { conditions.iter().any(|c| c.evaluate(node)) }
            }
            Self::Selection { node_ids, node_paths, .. } => {
                node_ids.contains(&node.id) || node.path().map_or(false, |p| node_paths.iter().any(|np| np.eq_ignore_ascii_case(p)))
            }
            Self::Folder { .. } => false,
        }
    }
}
impl SearchNode {
    pub fn path(&self) -> Option<&str> { self.properties.iter().find(|(k, _, _)| k.eq_ignore_ascii_case("__path")).map(|(_, _, v)| v.as_str()) }
}

const SCHEMA_LOCATION: &str = "http://download.autodesk.com/us/navisworks/schemas/nw-exchange-12.0.xsd";

/// Serializes sets to the Navisworks "Import/Export Selection Sets" XML structure.
pub fn to_xml(sets: &[SetItem]) -> String {
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<exchange xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\"");
    out.push_str(&format!(" xsi:noNamespaceSchemaLocation=\"{}\">\n", SCHEMA_LOCATION));
    out.push_str("  <selectionsets>\n");
    for item in sets { write_item(&mut out, item, 4); }
    out.push_str("  </selectionsets>\n</exchange>\n");
    out
}
fn write_item(out: &mut String, item: &SetItem, indent: usize) {
    let pad = " ".repeat(indent);
    match item {
        SetItem::Folder { name, guid, comment, children } => {
            out.push_str(&format!("{}<viewfolder name=\"{}\" guid=\"{}\">\n", pad, esc(name), esc(guid)));
            write_comment(out, comment, indent + 2);
            for c in children { write_item(out, c, indent + 2); }
            out.push_str(&format!("{}</viewfolder>\n", pad));
        }
        SetItem::Selection { name, guid, comment, node_ids, node_paths } => {
            out.push_str(&format!("{}<selectionset name=\"{}\" guid=\"{}\">\n", pad, esc(name), esc(guid)));
            write_comment(out, comment, indent + 2);
            if !node_ids.is_empty() || !node_paths.is_empty() {
                out.push_str(&format!("{}  <paths>\n", pad));
                for id in node_ids { out.push_str(&format!("{}    <path><node>{}</node></path>\n", pad, id)); }
                for p in node_paths { out.push_str(&format!("{}    <path><nodepath>{}</nodepath></path>\n", pad, esc(p))); }
                out.push_str(&format!("{}  </paths>\n", pad));
            }
            out.push_str(&format!("{}</selectionset>\n", pad));
        }
        SetItem::Search { name, guid, comment, conditions, match_all } => {
            out.push_str(&format!("{}<selectionset name=\"{}\" guid=\"{}\">\n", pad, esc(name), esc(guid)));
            write_comment(out, comment, indent + 2);
            out.push_str(&format!("{}  <findspec mode=\"{}\" disjoint=\"0\">\n", pad, if *match_all { "all" } else { "any" }));
            out.push_str(&format!("{}    <conditions>\n", pad));
            for c in conditions {
                let flags = c.flags.as_ref().map(|f| format!(" flags=\"{}\"", esc(f))).unwrap_or_default();
                out.push_str(&format!("{}      <condition test=\"{}\"{}>\n", pad, c.operator.format(), flags));
                // Navisworks / NwcIO canonical shape: <category><name internal="...">Item</name></category>.
                // Both <name> and <internal> are child elements; keep them consistent with the reader.
                let name_elem = |text: &str, internal: &Option<String>| -> String {
                    match internal {
                        Some(v) => format!("<name internal=\"{}\">{}</name>", esc(v), esc(text)),
                        None => format!("<name>{}</name>", esc(text)),
                    }
                };
                out.push_str(&format!("{}        <category>{}</category>\n", pad, name_elem(&c.category, &c.internal_category)));
                out.push_str(&format!("{}        <property>{}</property>\n", pad, name_elem(&c.property, &c.internal_property)));
                out.push_str(&format!("{}        <value><data type=\"{}\">{}</data></value>\n", pad, esc(&c.value_type), esc(&c.value)));
                out.push_str(&format!("{}      </condition>\n", pad));
            }
            out.push_str(&format!("{}    </conditions>\n", pad));
            out.push_str(&format!("{}  </findspec>\n", pad));
            out.push_str(&format!("{}</selectionset>\n", pad));
        }
    }
}
fn write_comment(out: &mut String, comment: &Option<String>, indent: usize) {
    if let Some(c) = comment {
        out.push_str(&format!("{}<comments><comment>{}</comment></comments>\n", " ".repeat(indent), esc(c)));
    }
}

/// Parses Navisworks selection-set XML.
pub fn from_xml(xml: &str) -> Result<Vec<SetItem>, String> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| e.to_string())?;
    let container = match doc.descendants().find(|n| n.has_tag_name("selectionsets")) {
        Some(n) => n, None => return Ok(Vec::new()),
    };
    let mut list = Vec::new();
    for elem in container.children().filter(|n| n.is_element()) {
        if let Some(item) = read_item(elem) { list.push(item); }
    }
    Ok(list)
}
fn read_item(elem: roxmltree::Node<'_, '_>) -> Option<SetItem> {
    let name = elem.attribute("name").unwrap_or("").to_string();
    let guid = elem.attribute("guid").map(|s| s.to_string()).unwrap_or_else(SetItem::new_guid);
    let comment = elem.children().find(|n| n.has_tag_name("comments"))
        .and_then(|c| c.children().find(|n| n.has_tag_name("comment")))
        .map(|c| c.text().unwrap_or("").to_string());
    let tag = elem.tag_name().name();
    if tag.eq_ignore_ascii_case("viewfolder") {
        let mut children = Vec::new();
        for child in elem.children().filter(|n| n.is_element()) {
            let ct = child.tag_name().name();
            if ct.eq_ignore_ascii_case("viewfolder") || ct.eq_ignore_ascii_case("selectionset") {
                if let Some(item) = read_item(child) { children.push(item); }
            }
        }
        return Some(SetItem::Folder { name, guid, comment, children });
    }
    if tag.eq_ignore_ascii_case("selectionset") {
        if let Some(findspec) = elem.children().find(|n| n.has_tag_name("findspec")) {
            let match_all = findspec.attribute("mode").unwrap_or("all").eq_ignore_ascii_case("all");
            let mut conditions = Vec::new();
            if let Some(conds) = findspec.children().find(|n| n.has_tag_name("conditions")) {
                for c in conds.children().filter(|n| n.has_tag_name("condition")) {
                    let category_elem = c.children().find(|n| n.has_tag_name("category")).and_then(|e| e.children().find(|n| n.has_tag_name("name")));
                    let property_elem = c.children().find(|n| n.has_tag_name("property")).and_then(|e| e.children().find(|n| n.has_tag_name("name")));
                    let data_elem = c.children().find(|n| n.has_tag_name("value")).and_then(|e| e.children().find(|n| n.has_tag_name("data")));
                    let mut cond = SearchCondition::new(
                        category_elem.map(|n| n.text().unwrap_or("Item")).unwrap_or("Item"),
                        property_elem.map(|n| n.text().unwrap_or("Name")).unwrap_or("Name"),
                        SearchOperator::parse(c.attribute("test")).unwrap_or(SearchOperator::Equals),
                        data_elem.map(|n| n.text().unwrap_or("")).unwrap_or(""),
                    );
                    cond.flags = c.attribute("flags").map(|s| s.to_string());
                    cond.internal_category = category_elem.and_then(|n| n.attribute("internal")).map(|s| s.to_string());
                    cond.internal_property = property_elem.and_then(|n| n.attribute("internal")).map(|s| s.to_string());
                    cond.value_type = data_elem.and_then(|n| n.attribute("type")).map(|s| s.to_string()).unwrap_or_else(|| "wstring".into());
                    conditions.push(cond);
                }
            }
            return Some(SetItem::Search { name, guid, comment, conditions, match_all });
        }
        let mut node_ids = Vec::new();
        let mut node_paths = Vec::new();
        if let Some(paths) = elem.children().find(|n| n.has_tag_name("paths")) {
            for p in paths.children().filter(|n| n.has_tag_name("path")) {
                if let Some(n) = p.children().find(|n| n.has_tag_name("node")) {
                    if let Ok(id) = n.text().unwrap_or("").parse::<i64>() { node_ids.push(id); }
                }
                if let Some(n) = p.children().find(|n| n.has_tag_name("nodepath")) {
                    node_paths.push(n.text().unwrap_or("").to_string());
                }
            }
        }
        return Some(SetItem::Selection { name, guid, comment, node_ids, node_paths });
    }
    None
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
        .replace('"', "&quot;").replace('\'', "&apos;")
}

/// Finds a set by name (case-insensitive) across the hierarchy.
pub fn find_set<'a>(sets: &'a [SetItem], name: &str) -> Option<&'a SetItem> {
    for item in sets {
        if item.name().eq_ignore_ascii_case(name) { return Some(item); }
        if let SetItem::Folder { children, .. } = item {
            if let Some(found) = find_set(children, name) { return Some(found); }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn operator_roundtrip() {
        for op in [SearchOperator::Equals, SearchOperator::NotEquals, SearchOperator::Contains,
                   SearchOperator::StartsWith, SearchOperator::EndsWith, SearchOperator::Wildcard,
                   SearchOperator::GreaterThan, SearchOperator::LessThan,
                   SearchOperator::GreaterThanOrEqual, SearchOperator::LessThanOrEqual] {
            assert_eq!(SearchOperator::parse(Some(op.format())).unwrap(), op);
        }
    }
    #[test]
    fn condition_evaluation() {
        let node = SearchNode { name: "Pipe-A".into(), class: "LcOaNode".into(), id: 42, guid: None,
            properties: vec![("Item".into(), "Status".into(), "Active".into())] };
        assert!(SearchCondition::new("Item", "Name", SearchOperator::Contains, "pipe").evaluate(&node));
        assert!(SearchCondition::new("Item", "Name", SearchOperator::Wildcard, "Pipe-*").evaluate(&node));
        assert!(SearchCondition::new("Item", "Id", SearchOperator::GreaterThan, "40").evaluate(&node));
        assert!(SearchCondition::new("Item", "Status", SearchOperator::Equals, "Active").evaluate(&node));
        assert!(!SearchCondition::new("Item", "Status", SearchOperator::NotEquals, "Active").evaluate(&node));
    }
    #[test]
    fn selection_set_xml_roundtrip() {
        let sets = vec![
            SetItem::selection("My Pipes", vec![42, 43]),
            SetItem::search("Active Pipes", vec![SearchCondition::new("Item", "Status", SearchOperator::Equals, "Active")], true),
            SetItem::folder("Root", vec![SetItem::selection("Nested", vec![])]),
        ];
        let xml = to_xml(&sets);
        let back = from_xml(&xml).unwrap();
        assert_eq!(back.len(), 3);
        assert_eq!(back[0].name(), "My Pipes");
        assert_eq!(back[1].name(), "Active Pipes");
        match &back[2] { SetItem::Folder { children, .. } => assert_eq!(children.len(), 1), _ => panic!("expected folder") }
        assert!(find_set(&back, "active pipes").is_some());
    }
    #[test]
    fn search_set_internal_names_survive_roundtrip() {
        let mut cond = SearchCondition::new("Element", "Material", SearchOperator::Equals, "Steel");
        cond.internal_category = Some("LcOaNode".into());
        cond.internal_property = Some("LcOaProperty".into());
        cond.value_type = "wstring".into();
        let xml = to_xml(&vec![SetItem::search("Steel", vec![cond], true)]);
        assert!(xml.contains("<category><name internal=\"LcOaNode\">Element</name></category>"), "canonical nested form expected:\n{xml}");
        let back = from_xml(&xml).unwrap();
        match back.first() {
            Some(SetItem::Search { conditions, .. }) => {
                let c = &conditions[0];
                assert_eq!(c.category, "Element");
                assert_eq!(c.property, "Material");
                assert_eq!(c.internal_category.as_deref(), Some("LcOaNode"));
                assert_eq!(c.internal_property.as_deref(), Some("LcOaProperty"));
            }
            _ => panic!("expected search set"),
        }
    }
}
