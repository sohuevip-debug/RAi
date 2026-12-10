use super::sketch::{SketchDefinition, SketchEntity, SketchEntityGeometry, SketchPlane};

const MAX_PROFILE_VERTICES: usize = 4096;
const MAX_COORDINATE: f64 = 1.0e6;

/// Build a single closed, straight-segment sketch loop. The final segment is
/// closed by connecting the last vertex to the first; callers do not repeat it.
pub fn polygon_sketch(points: &[[f64; 2]]) -> Result<SketchDefinition, String> {
    validate_polygon(points)?;
    let entities = (0..points.len())
        .map(|index| SketchEntity {
            id: format!("edge-{}", index + 1),
            geometry: SketchEntityGeometry::Line {
                start: points[index],
                end: points[(index + 1) % points.len()],
            },
        })
        .collect();
    Ok(SketchDefinition {
        plane: SketchPlane::GlobalXy,
        entities,
        constraints: Vec::new(),
    })
}

/// Recover an ordered closed polyline from line entities in sketch order.
pub fn polygon_points(sketch: &SketchDefinition) -> Result<Vec<[f64; 2]>, String> {
    if sketch.plane != SketchPlane::GlobalXy {
        return Err("当前轮廓拉伸仅支持全局 XY 草图平面".into());
    }
    if sketch.entities.len() < 3 {
        return Err("闭合轮廓至少需要 3 条边".into());
    }
    let mut points = Vec::with_capacity(sketch.entities.len());
    for entity in &sketch.entities {
        let SketchEntityGeometry::Line { start, end } = &entity.geometry else {
            return Err(format!("轮廓实体 '{}' 不是直线；圆弧/圆尚未接入轮廓求值器", entity.id));
        };
        points.push(*start);
        let _ = end;
    }
    for index in 0..sketch.entities.len() {
        let SketchEntityGeometry::Line { end, .. } = &sketch.entities[index].geometry else {
            unreachable!();
        };
        let SketchEntityGeometry::Line { start: next, .. } =
            &sketch.entities[(index + 1) % sketch.entities.len()].geometry
        else {
            unreachable!();
        };
        if end != next {
            return Err(format!("轮廓边 '{}' 与下一条边未首尾相接", sketch.entities[index].id));
        }
    }
    validate_polygon(&points)?;
    Ok(points)
}

/// Validate a simple, non-self-intersecting polygon and return its signed area.
pub fn validate_polygon(points: &[[f64; 2]]) -> Result<f64, String> {
    if points.len() < 3 {
        return Err("闭合轮廓至少需要 3 个顶点".into());
    }
    if points.len() > MAX_PROFILE_VERTICES {
        return Err(format!("轮廓顶点数超过限制（{MAX_PROFILE_VERTICES}）"));
    }
    for (index, point) in points.iter().enumerate() {
        if point.iter().any(|value| !value.is_finite() || value.abs() > MAX_COORDINATE) {
            return Err(format!("轮廓顶点 {} 坐标无效或超出建模范围", index + 1));
        }
        let next = points[(index + 1) % points.len()];
        if distance_squared(*point, next) <= 1.0e-20 {
            return Err(format!("轮廓第 {} 条边长度为零或过短", index + 1));
        }
    }

    let mut twice_area = 0.0;
    for index in 0..points.len() {
        let a = points[index];
        let b = points[(index + 1) % points.len()];
        twice_area += a[0] * b[1] - b[0] * a[1];
    }
    let area = twice_area * 0.5;
    if !area.is_finite() || area.abs() <= 1.0e-10 {
        return Err("轮廓面积为零或数值过小".into());
    }

    for first in 0..points.len() {
        let first_next = (first + 1) % points.len();
        for second in (first + 1)..points.len() {
            let second_next = (second + 1) % points.len();
            if first == second || first_next == second || second_next == first {
                continue;
            }
            if segments_intersect(
                points[first], points[first_next],
                points[second], points[second_next],
            ) {
                return Err(format!(
                    "轮廓边 {} 与边 {} 相交或接触；当前只接受简单单环轮廓",
                    first + 1, second + 1
                ));
            }
        }
    }
    Ok(area)
}

fn distance_squared(a: [f64; 2], b: [f64; 2]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    dx * dx + dy * dy
}

fn cross(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

fn on_segment(a: [f64; 2], b: [f64; 2], p: [f64; 2]) -> bool {
    const EPS: f64 = 1.0e-10;
    cross(a, b, p).abs() <= EPS
        && p[0] >= a[0].min(b[0]) - EPS && p[0] <= a[0].max(b[0]) + EPS
        && p[1] >= a[1].min(b[1]) - EPS && p[1] <= a[1].max(b[1]) + EPS
}

fn segments_intersect(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    const EPS: f64 = 1.0e-10;
    let ab_c = cross(a, b, c);
    let ab_d = cross(a, b, d);
    let cd_a = cross(c, d, a);
    let cd_b = cross(c, d, b);
    if ((ab_c > EPS && ab_d < -EPS) || (ab_c < -EPS && ab_d > EPS))
        && ((cd_a > EPS && cd_b < -EPS) || (cd_a < -EPS && cd_b > EPS))
    {
        return true;
    }
    (ab_c.abs() <= EPS && on_segment(a, b, c))
        || (ab_d.abs() <= EPS && on_segment(a, b, d))
        || (cd_a.abs() <= EPS && on_segment(c, d, a))
        || (cd_b.abs() <= EPS && on_segment(c, d, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_concave_polygon_in_either_winding() {
        let ccw = [[0.0, 0.0], [40.0, 0.0], [40.0, 15.0], [15.0, 15.0], [15.0, 35.0], [0.0, 35.0]];
        let mut cw = ccw.to_vec();
        cw.reverse();
        assert!((validate_polygon(&ccw).unwrap() - 1125.0).abs() < 1.0e-9);
        assert!((validate_polygon(&cw).unwrap() + 1125.0).abs() < 1.0e-9);
        let sketch = polygon_sketch(&ccw).unwrap();
        assert_eq!(polygon_points(&sketch).unwrap(), ccw);
    }

    #[test]
    fn rejects_self_intersection_and_zero_area() {
        let bow_tie = [[0.0, 0.0], [20.0, 20.0], [0.0, 20.0], [20.0, 0.0]];
        assert!(validate_polygon(&bow_tie).is_err());
        let flat = [[0.0, 0.0], [10.0, 0.0], [20.0, 0.0]];
        assert!(validate_polygon(&flat).is_err());
    }

    #[test]
    fn rejects_repeated_adjacent_vertex_and_open_entity_chain() {
        let repeated = [[0.0, 0.0], [10.0, 0.0], [10.0, 0.0], [0.0, 10.0]];
        assert!(validate_polygon(&repeated).is_err());
        let mut sketch = polygon_sketch(&[[0.0, 0.0], [10.0, 0.0], [0.0, 10.0]]).unwrap();
        if let SketchEntityGeometry::Line { end, .. } = &mut sketch.entities[0].geometry {
            *end = [9.0, 1.0];
        }
        assert!(polygon_points(&sketch).is_err());
    }
}
