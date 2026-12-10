//! Spatial grid systems: axes, levels, intersections and grid-location labels.
//! Ported from NwcIO Compatibility `NwcGridSystem` / `NwcGridLine` /
//! `NwcGridIntersection`. Pure geometry + XML; no dependency on the C# document.
use crate::Vec3;

/// A straight spatial grid line (axis).
#[derive(Clone, Debug, PartialEq)]
pub struct GridLine {
    pub name: String,
    pub start: Vec3,
    pub end: Vec3,
    pub elevation: f64,
    pub system_name: Option<String>,
}
impl GridLine {
    pub fn new(name: impl Into<String>, start: Vec3, end: Vec3, elevation: f64, system: Option<String>) -> Self {
        Self { name: name.into(), start, end, elevation, system_name: system }
    }
    pub fn length(&self) -> f64 { (self.end - self.start).length() }
    pub fn direction(&self) -> Vec3 { (self.end - self.start).normalized() }

    /// Closest point on the (optionally clamped) line to a 3D point.
    pub fn closest_point(&self, point: Vec3, segment_only: bool) -> Vec3 {
        let v = self.end - self.start;
        let len_sq = v.length_squared();
        if len_sq < 1e-12 { return self.start; }
        let mut t = (point - self.start).dot(v) / len_sq;
        if segment_only { t = t.clamp(0.0, 1.0); }
        self.start + v * t
    }
    pub fn distance_to_point(&self, point: Vec3, segment_only: bool) -> f64 {
        (point - self.closest_point(point, segment_only)).length()
    }
    /// Horizontal (XY) distance, ignoring Z.
    pub fn distance_to_point_2d(&self, point: Vec3, segment_only: bool) -> f64 {
        let p2 = Vec3::new(point.x, point.y, 0.0);
        let s2 = Vec3::new(self.start.x, self.start.y, 0.0);
        let e2 = Vec3::new(self.end.x, self.end.y, 0.0);
        let v = e2 - s2;
        let len_sq = v.length_squared();
        if len_sq < 1e-12 { return (p2 - s2).length(); }
        let mut t = (p2 - s2).dot(v) / len_sq;
        if segment_only { t = t.clamp(0.0, 1.0); }
        (p2 - (s2 + v * t)).length()
    }
    /// Signed 2D offset (positive toward increasing grid coordinates).
    pub fn signed_distance_2d(&self, point: Vec3) -> f64 {
        let v = self.end - self.start;
        let len = (v.x * v.x + v.y * v.y).sqrt();
        if len < 1e-12 { return 0.0; }
        let (mut nx, mut ny) = if v.y.abs() >= v.x.abs() {
            (v.y / len, -v.x / len)
        } else {
            (-v.y / len, v.x / len)
        };
        if (v.y.abs() >= v.x.abs() && nx < 0.0) || (v.y.abs() < v.x.abs() && ny < 0.0) {
            nx = -nx; ny = -ny;
        }
        (point.x - self.start.x) * nx + (point.y - self.start.y) * ny
    }
    /// True when the XY point lies within `tol` of the *finite* axis segment.
    pub fn segment_contains_2d(&self, point: Vec3, tol: f64) -> bool {
        self.distance_to_point_2d(point, true) <= tol
    }
    /// XY-plane intersection with another grid line. The lines are treated as
    /// infinite; callers that need finite-segment semantics must check
    /// [`GridLine::segment_contains_2d`] on both axes.
    pub fn intersect_2d(&self, other: &GridLine) -> Option<Vec3> {
        let (x1, y1) = (self.start.x, self.start.y);
        let (x2, y2) = (self.end.x, self.end.y);
        let (x3, y3) = (other.start.x, other.start.y);
        let (x4, y4) = (other.end.x, other.end.y);
        let denom = (x1 - x2) * (y3 - y4) - (y1 - y2) * (x3 - x4);
        if denom.abs() < 1e-9 { return None; }
        let px = ((x1 * y2 - y1 * x2) * (x3 - x4) - (x1 - x2) * (x3 * y4 - y3 * x4)) / denom;
        let py = ((x1 * y2 - y1 * x2) * (y3 - y4) - (y1 - y2) * (x3 * y4 - y3 * x4)) / denom;
        Some(Vec3::new(px, py, (self.elevation + other.elevation) * 0.5))
    }
}

/// Intersection of two grid lines (e.g. "A / 1").
#[derive(Clone, Debug, PartialEq)]
pub struct GridIntersection {
    pub line1_name: String,
    pub line2_name: String,
    pub point: Vec3,
    pub system_name: Option<String>,
}
impl GridIntersection {
    pub fn elevation(&self) -> f64 { self.point.z }
    pub fn display_name(&self) -> String { format!("{} / {}", self.line1_name, self.line2_name) }
    pub fn distance_to_2d(&self, p: Vec3) -> f64 {
        ((p.x - self.point.x).powi(2) + (p.y - self.point.y).powi(2)).sqrt()
    }
}

/// A named collection of grid axes/levels.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GridSystem {
    pub name: String,
    /// Unit symbol used in location labels (e.g. "m", "mm"); empty = " units".
    pub units: String,
    pub lines: Vec<GridLine>,
}
impl GridSystem {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into(), units: String::new(), lines: Vec::new() }
    }
    pub fn add_line(&mut self, line: GridLine) -> GridLine {
        self.lines.push(line.clone());
        line
    }
    pub fn add(&mut self, name: impl Into<String>, start: Vec3, end: Vec3, elevation: f64) -> GridLine {
        let system = self.name.clone();
        self.add_line(GridLine::new(name, start, end, elevation, Some(system)))
    }

    /// Pairwise XY crossings keyed by the original line indices. Filtering must
    /// use these indices, not the names: duplicate axis names are legal and a
    /// name-based re-lookup would validate against the wrong segment.
    fn line_pair_crossings(&self) -> Vec<(usize, usize, Vec3)> {
        let mut result = Vec::new();
        for i in 0..self.lines.len() {
            for j in (i + 1)..self.lines.len() {
                if let Some(pt) = self.lines[i].intersect_2d(&self.lines[j]) {
                    result.push((i, j, pt));
                }
            }
        }
        result
    }

    /// XY grid nodes: crossings that fall on **both finite axis segments**.
    /// Navisworks draws grid axes as finite segments between end bubbles, so a
    /// crossing of the extended lines outside the drawn axes is not a grid node.
    /// Use [`GridSystem::intersections_extended`] for infinite-line semantics.
    pub fn intersections(&self) -> Vec<GridIntersection> {
        self.line_pair_crossings().into_iter().filter_map(|(i, j, pt)| {
            let (l1, l2) = (&self.lines[i], &self.lines[j]);
            let tol = 1.0e-6 + 1.0e-6 * (l1.length() + l2.length());
            (l1.segment_contains_2d(pt, tol) && l2.segment_contains_2d(pt, tol)).then(|| GridIntersection {
                line1_name: l1.name.clone(), line2_name: l2.name.clone(),
                point: pt,
                system_name: l1.system_name.clone().or_else(|| Some(self.name.clone())),
            })
        }).collect()
    }

    /// Crossings of the extended (infinite) axis lines, regardless of whether
    /// they fall within the drawn segments.
    pub fn intersections_extended(&self) -> Vec<GridIntersection> {
        self.line_pair_crossings().into_iter().map(|(i, j, pt)| {
            let (l1, l2) = (&self.lines[i], &self.lines[j]);
            GridIntersection {
                line1_name: l1.name.clone(), line2_name: l2.name.clone(),
                point: pt,
                system_name: l1.system_name.clone().or_else(|| Some(self.name.clone())),
            }
        }).collect()
    }

    /// Nearest grid line by horizontal distance; returns (index, distance).
    pub fn nearest_grid(&self, point: Vec3, segment_only: bool) -> Option<(usize, f64)> {
        let mut best: Option<(usize, f64)> = None;
        for (i, line) in self.lines.iter().enumerate() {
            let d = line.distance_to_point_2d(point, segment_only);
            if best.map_or(true, |(_, bd)| d < bd) { best = Some((i, d)); }
        }
        best
    }

    /// Nearest intersection by horizontal distance; returns (intersection, distance).
    pub fn nearest_intersection(&self, point: Vec3) -> Option<(GridIntersection, f64)> {
        let mut best: Option<(GridIntersection, f64)> = None;
        for inter in self.intersections() {
            let d = inter.distance_to_2d(point);
            if best.as_ref().map_or(true, |(_, bd)| d < *bd) { best = Some((inter, d)); }
        }
        best
    }

    /// Human-readable grid location for a point, e.g. "A / 1" or "A (+1.20m) / 2 (-0.50m)".
    pub fn format_location(&self, point: Vec3, snap_tolerance: f64) -> String {
        if self.lines.is_empty() { return String::new(); }
        let suffix = if self.units.is_empty() { " units" } else { &self.units };
        if let Some((inter, _)) = self.nearest_intersection(point) {
            let l1 = self.lines.iter().find(|l| l.name.eq_ignore_ascii_case(&inter.line1_name));
            let l2 = self.lines.iter().find(|l| l.name.eq_ignore_ascii_case(&inter.line2_name));
            if let (Some(l1), Some(l2)) = (l1, l2) {
                let off1 = l1.signed_distance_2d(point);
                let off2 = l2.signed_distance_2d(point);
                let snap1 = off1.abs() <= snap_tolerance;
                let snap2 = off2.abs() <= snap_tolerance;
                if snap1 && snap2 { return format!("{} / {}", l1.name, l2.name); }
                let p1 = if snap1 { l1.name.clone() } else { format!("{} ({:+.2}{})", l1.name, off1, suffix) };
                let p2 = if snap2 { l2.name.clone() } else { format!("{} ({:+.2}{})", l2.name, off2, suffix) };
                return format!("{} / {}", p1, p2);
            }
            return inter.display_name();
        }
        if let Some((idx, _)) = self.nearest_grid(point, false) {
            let line = &self.lines[idx];
            let off = line.signed_distance_2d(point);
            if off.abs() <= snap_tolerance { return format!("Grid {}", line.name); }
            return format!("Grid {} ({:+.2}{})", line.name, off, suffix);
        }
        String::new()
    }

    /// Assigns grid-location labels to a set of clash points. Returns one label per point.
    pub fn assign_grid_locations(&self, points: &[Vec3]) -> Vec<String> {
        points.iter().map(|p| self.format_location(*p, 0.05)).collect()
    }

    /// Extracts grid lines from scene nodes whose class/name contains "Grid".
    /// Each node supplies a name and either a line mesh (first→last vertex) or a bounding box.
    pub fn extract_from_nodes(nodes: &[GridSourceNode]) -> Self {
        let mut system = GridSystem::new("Model Grids");
        for node in nodes {
            let is_grid = node.class.eq_ignore_ascii_case("Grid")
                || node.class.to_ascii_lowercase().contains("grid")
                || node.name.to_ascii_lowercase().starts_with("grid");
            if !is_grid { continue; }
            let mut name = node.name.clone();
            if name.to_ascii_lowercase().starts_with("grid") {
                name = name[4..].trim_matches(|c: char| c == ' ' || c == ':' || c == '-').to_string();
            }
            if let Some((start, end)) = node.line_endpoints {
                let elev = (start.z + end.z) * 0.5;
                system.add(name, start, end, elev);
            } else if let Some(bounds) = node.bounds {
                system.add(name, bounds.0, bounds.1, (bounds.0.z + bounds.1.z) * 0.5);
            }
        }
        system
    }

    /// Serializes to the Navisworks-style grid XML (`<exchange><grids><grid_system>…`).
    pub fn to_xml(&self) -> String {
        let mut out = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n");
        out.push_str("<exchange xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\n");
        out.push_str("  <grids>\n");
        let units_attr = if self.units.is_empty() { String::new() } else { format!(" units=\"{}\"", escape_xml(&self.units)) };
        out.push_str(&format!("    <grid_system name=\"{}\"{}>\n", escape_xml(&self.name), units_attr));
        for line in &self.lines {
            let sys_attr = line.system_name.as_ref()
                .map(|s| format!(" system=\"{}\"", escape_xml(s)))
                .unwrap_or_default();
            out.push_str(&format!("      <grid_line name=\"{}\" elevation=\"{:.4}\"{}>\n",
                escape_xml(&line.name), line.elevation, sys_attr));
            out.push_str(&format!("        <start x=\"{:.4}\" y=\"{:.4}\" z=\"{:.4}\" />\n", line.start.x, line.start.y, line.start.z));
            out.push_str(&format!("        <end x=\"{:.4}\" y=\"{:.4}\" z=\"{:.4}\" />\n", line.end.x, line.end.y, line.end.z));
            out.push_str("      </grid_line>\n");
        }
        out.push_str("    </grid_system>\n  </grids>\n</exchange>\n");
        out
    }

    /// Parses grid XML produced by `to_xml` (or NwcIO's SaveXml).
    pub fn from_xml(xml: &str) -> Result<Self, String> {
        let doc = roxmltree::Document::parse(xml).map_err(|e| e.to_string())?;
        let sys = doc.descendants().find(|n| n.has_tag_name("grid_system"));
        let mut system = GridSystem::new(
            sys.and_then(|n| n.attribute("name")).unwrap_or("Grids")
        );
        if let Some(u) = sys.and_then(|n| n.attribute("units")) { system.units = u.to_string(); }
        for elem in doc.descendants().filter(|n| n.has_tag_name("grid_line")) {
            let name = elem.attribute("name").unwrap_or("Grid").to_string();
            let elevation = elem.attribute("elevation").and_then(|v| v.parse().ok()).unwrap_or(0.0);
            let system_name = elem.attribute("system").map(|s| s.to_string());
            let point = |tag: &str| -> Vec3 {
                if let Some(e) = elem.children().find(|n| n.has_tag_name(tag)) {
                    let f = |a: &str| e.attribute(a).and_then(|v| v.parse().ok()).unwrap_or(0.0);
                    Vec3::new(f("x"), f("y"), f("z"))
                } else { Vec3::ZERO }
            };
            system.lines.push(GridLine::new(name, point("start"), point("end"), elevation, system_name));
        }
        Ok(system)
    }
}

/// Minimal scene-node projection used by `GridSystem::extract_from_nodes`.
#[derive(Clone, Debug)]
pub struct GridSourceNode {
    pub name: String,
    pub class: String,
    /// First and last vertex of a line mesh, if the node owns one.
    pub line_endpoints: Option<(Vec3, Vec3)>,
    /// World-space bounding-box min/max, if no line mesh is available.
    pub bounds: Option<(Vec3, Vec3)>,
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
        .replace('"', "&quot;").replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;
    fn system() -> GridSystem {
        let mut g = GridSystem::new("Test");
        g.units = "m".into();
        // two vertical (A,B) and two horizontal (1,2) axes
        g.add("A", Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.0, 10.0, 0.0), 0.0);
        g.add("B", Vec3::new(10.0, 0.0, 0.0), Vec3::new(10.0, 10.0, 0.0), 0.0);
        g.add("1", Vec3::new(0.0, 0.0, 0.0), Vec3::new(10.0, 0.0, 0.0), 0.0);
        g.add("2", Vec3::new(0.0, 10.0, 0.0), Vec3::new(10.0, 10.0, 0.0), 0.0);
        g
    }
    #[test]
    fn intersections_and_location() {
        let g = system();
        assert_eq!(g.intersections().len(), 4);
        // point exactly on A/1 intersection
        assert_eq!(g.format_location(Vec3::new(0.0, 0.0, 0.0), 0.05), "A / 1");
        // point on line A, away from intersections
        let loc = g.format_location(Vec3::new(0.0, 5.0, 0.0), 0.05);
        assert!(loc.starts_with("Grid A"), "got {loc}");
    }
    #[test]
    fn xml_roundtrip() {
        let g = system();
        let xml = g.to_xml();
        let back = GridSystem::from_xml(&xml).unwrap();
        assert_eq!(back.name, "Test");
        assert_eq!(back.lines.len(), 4);
        assert_eq!(back.lines[0].name, "A");
        assert!((back.lines[0].end.y - 10.0).abs() < 1e-6);
    }
    #[test]
    fn nearest_grid_and_offset() {
        let g = system();
        let (idx, dist) = g.nearest_grid(Vec3::new(1.0, 5.0, 0.0), false).unwrap();
        assert_eq!(g.lines[idx].name, "A");
        assert!((dist - 1.0).abs() < 1e-9);
    }
    #[test]
    fn extract_from_nodes() {
        let nodes = vec![
            GridSourceNode { name: "Grid C".into(), class: "LcOaNode".into(),
                line_endpoints: Some((Vec3::new(20.,0.,0.), Vec3::new(20.,10.,0.))), bounds: None },
            GridSourceNode { name: "Piping".into(), class: "Pipe".into(),
                line_endpoints: None, bounds: Some((Vec3::ZERO, Vec3::new(1.,1.,1.))) },
        ];
        let g = GridSystem::extract_from_nodes(&nodes);
        assert_eq!(g.lines.len(), 1);
        assert_eq!(g.lines[0].name, "C");
    }
    #[test]
    fn intersections_stay_within_finite_segments() {
        // Axis A and axis 3 do not touch: their extended lines cross at
        // (0, 20), outside both drawn segments.
        let mut g = GridSystem::new("Ext");
        g.add("A", Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.0, 10.0, 0.0), 0.0);
        g.add("3", Vec3::new(0.0, 20.0, 0.0), Vec3::new(10.0, 20.0, 0.0), 0.0);
        assert_eq!(g.intersections().len(), 0);
        assert_eq!(g.intersections_extended().len(), 1);
    }
    #[test]
    fn intersections_filter_uses_original_indices_for_duplicate_names() {
        // Duplicate axis names are legal. The second "A" contains the crossing
        // at (0, 5); a name-based re-lookup would validate against the first
        // (short) "A" and wrongly drop it.
        let mut g = GridSystem::new("Grids");
        g.add("A", Vec3::new(0.0, 0.0, 0.0), Vec3::new(0.0, 1.0, 0.0), 0.0);
        g.add("B", Vec3::new(-5.0, 5.0, 0.0), Vec3::new(5.0, 5.0, 0.0), 0.0);
        g.add("A", Vec3::new(0.0, 4.0, 0.0), Vec3::new(0.0, 6.0, 0.0), 0.0);
        let ix = g.intersections();
        // B × first "A" crosses at (0, 5) but outside its segment -> dropped.
        // B × second "A" crosses at (0, 5) within both segments -> kept.
        assert_eq!(ix.len(), 1);
        assert!((ix[0].point.x - 0.0).abs() < 1e-9);
        assert!((ix[0].point.y - 5.0).abs() < 1e-9);
        assert_eq!(ix[0].line1_name, "B");
        assert_eq!(ix[0].line2_name, "A");
    }
}
