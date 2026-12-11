use super::sketch::{SketchConstraint, SketchConstraintKind, SketchDefinition, SketchEntity, SketchEntityGeometry, SketchPlane};
use super::feature::{ParameterUnit, ParameterValue};
use cadrum::{DVec3, Edge};

const MAX_PROFILE_ENTITIES: usize = 8192;
const MAX_COORDINATE: f64 = 1.0e6;
const ENDPOINT_TOLERANCE: f64 = 1.0e-7;
const GEOMETRY_EPSILON: f64 = 1.0e-9;

#[derive(Debug, Clone)]
pub struct EvaluatedLoop {
    pub entities: Vec<SketchEntityGeometry>,
    pub sampled: Vec<[f64; 2]>,
    pub signed_area: f64,
    pub nesting_depth: usize,
}

#[derive(Debug, Clone)]
pub struct EvaluatedProfile {
    /// One material outer boundary with zero or more direct inner holes.
    pub loops: Vec<EvaluatedLoop>,
    pub net_area: f64,
}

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
    Ok(SketchDefinition { plane: SketchPlane::GlobalXy, entities, constraints: Vec::new() })
}

/// Legacy accessor retained for rectangle/polyline callers.
pub fn polygon_points(sketch: &SketchDefinition) -> Result<Vec<[f64; 2]>, String> {
    let profile = evaluate_profile(sketch)?;
    if profile.loops.len() != 1 || profile.loops[0].entities.iter()
        .any(|entity| !matches!(entity, SketchEntityGeometry::Line { .. }))
    {
        return Err("当前草图不是单一纯直线轮廓".into());
    }
    Ok(profile.loops[0].entities.iter().map(|entity| {
        if let SketchEntityGeometry::Line { start, .. } = entity { *start } else { unreachable!() }
    }).collect())
}

pub fn evaluate_profile(sketch: &SketchDefinition) -> Result<EvaluatedProfile, String> {
    if matches!(&sketch.plane, SketchPlane::Datum(_)) {
        return Err("Sketch 引用的 Datum Plane 尚未解析；不能猜测其空间变换。".into());
    }
    sketch.validate()?;
    if sketch.entities.is_empty() {
        return Err("草图没有可用于拉伸的轮廓实体".into());
    }
    if sketch.entities.len() > MAX_PROFILE_ENTITIES {
        return Err(format!("轮廓实体数超过限制（{MAX_PROFILE_ENTITIES}）"));
    }

    let mut unused: Vec<SketchEntityGeometry> =
        sketch.entities.iter().map(|entity| entity.geometry.clone()).collect();
    let mut loops = Vec::new();

    // A full circle is already a closed topological wire.
    let mut index = 0;
    while index < unused.len() {
        if matches!(&unused[index], SketchEntityGeometry::Circle { .. }) {
            let circle = unused.remove(index);
            let sampled = sample_geometry(&circle)?;
            validate_sampled_loop(&sampled)?;
            let signed_area = match &circle {
                SketchEntityGeometry::Circle { radius, .. } => std::f64::consts::PI * radius_mm(radius)?.powi(2),
                _ => unreachable!(),
            };
            loops.push(EvaluatedLoop {
                entities: vec![circle], sampled, signed_area, nesting_depth: 0,
            });
        } else {
            index += 1;
        }
    }

    // Join line/arc segments into closed wires by geometric endpoint identity,
    // not by the order in which the entities happen to be stored.
    while !unused.is_empty() {
        let first = unused.remove(0);
        let (start, end) = endpoints(&first)?;
        let mut chain = vec![first];
        let loop_start = start;
        let mut current = end;
        let mut guard = 0usize;
        while !same_point(current, loop_start) {
            guard += 1;
            if guard > MAX_PROFILE_ENTITIES {
                return Err("轮廓连接关系异常，无法闭合".into());
            }
            let found = unused.iter().position(|candidate| {
                endpoints(candidate).is_ok_and(|(a, b)| same_point(a, current) || same_point(b, current))
            }).ok_or_else(|| format!(
                "轮廓端点 ({:.6},{:.6}) 未找到连接边；存在开口或断裂",
                current[0], current[1]
            ))?;
            let candidate = unused.remove(found);
            let (a, b) = endpoints(&candidate)?;
            let oriented = if same_point(a, current) {
                candidate
            } else if same_point(b, current) {
                reverse_geometry(candidate)?
            } else {
                unreachable!()
            };
            current = endpoints(&oriented)?.1;
            chain.push(oriented);
        }
        let sampled = sample_chain(&chain)?;
        validate_sampled_loop(&sampled)?;
        let signed_area = exact_chain_area(&chain)?;
        loops.push(EvaluatedLoop {
            entities: chain,
            signed_area,
            sampled,
            nesting_depth: 0,
        });
    }

    if loops.is_empty() {
        return Err("未识别到闭合轮廓".into());
    }

    // Any two wires must be disjoint: crossing or touching boundaries make
    // containment ambiguous and are rejected before OCCT face construction.
    for i in 0..loops.len() {
        for j in (i + 1)..loops.len() {
            if sampled_loops_intersect(&loops[i].sampled, &loops[j].sampled) {
                return Err(format!("闭合轮廓 {} 与轮廓 {} 相交或接触", i + 1, j + 1));
            }
        }
    }

    let nesting_depths: Vec<usize> = (0..loops.len()).map(|i| {
        let probe = loops[i].sampled[0];
        loops.iter().enumerate()
            .filter(|(j, other)| *j != i && point_in_polygon(probe, &other.sampled))
            .count()
    }).collect();
    for (loop_, depth) in loops.iter_mut().zip(nesting_depths) {
        loop_.nesting_depth = depth;
    }

    let outer_count = loops.iter().filter(|loop_| loop_.nesting_depth == 0).count();
    if outer_count != 1 {
        return Err(format!(
            "当前单一 Solid 拉伸要求恰好一个外轮廓；识别到 {outer_count} 个互不包含的外轮廓"
        ));
    }
    if loops.iter().any(|loop_| loop_.nesting_depth > 1) {
        return Err("暂不支持孔内岛状实体（第三层及更深嵌套）；请拆分为独立 Body".into());
    }

    // Put the outer wire first, followed by direct hole wires.
    loops.sort_by_key(|loop_| loop_.nesting_depth);
    let mut net_area = 0.0;
    for loop_ in &loops {
        let area = loop_.signed_area.abs();
        if loop_.nesting_depth == 0 { net_area += area; } else { net_area -= area; }
    }
    if !net_area.is_finite() || net_area <= GEOMETRY_EPSILON {
        return Err("扣除内孔后的有效截面积必须大于零".into());
    }
    Ok(EvaluatedProfile { loops, net_area })
}

/// Create exact OCCT edges with normalized wire orientation: outer CCW, holes CW.
pub fn build_profile_edges(profile: &EvaluatedProfile) -> Result<Vec<Edge>, String> {
    let mut result = Vec::new();
    for loop_ in &profile.loops {
        let want_positive = loop_.nesting_depth == 0;
        let reverse = (loop_.signed_area > 0.0) != want_positive;
        if loop_.entities.len() == 1 {
            if let SketchEntityGeometry::Circle { center, radius } = &loop_.entities[0] {
                let r = radius_mm(radius)?;
                let normal = if want_positive { DVec3::Z } else { -DVec3::Z };
                result.push(Edge::circle(r, normal)
                    .map_err(|error| format!("OCCT 圆边构造失败：{error:?}"))?
                    .translate(DVec3::new(center[0], center[1], 0.0)));
                continue;
            }
        }
        let entities: Vec<SketchEntityGeometry> = if reverse {
            loop_.entities.iter().rev().cloned().map(reverse_geometry).collect::<Result<_,_>>()?
        } else {
            loop_.entities.clone()
        };
        for entity in entities {
            let edge = match entity {
                SketchEntityGeometry::Line { start, end } => Edge::line(
                    DVec3::new(start[0], start[1], 0.0),
                    DVec3::new(end[0], end[1], 0.0),
                ),
                SketchEntityGeometry::Arc { center, radius, start_angle, end_angle } => {
                    let r = radius_mm(&radius)?;
                    let middle = (start_angle + end_angle) * 0.5;
                    let point = |angle: f64| DVec3::new(
                        center[0] + r * angle.cos(),
                        center[1] + r * angle.sin(), 0.0
                    );
                    Edge::arc_3pts(point(start_angle), point(middle), point(end_angle))
                }
                SketchEntityGeometry::Circle { .. } => {
                    return Err("圆形轮廓不能与线段/圆弧混接".into());
                }
                SketchEntityGeometry::Point { .. } => {
                    return Err("点实体不能构成可拉伸闭合轮廓".into());
                }
            }.map_err(|error| format!("OCCT 曲线边构造失败：{error:?}"))?;
            result.push(edge);
        }
    }
    Ok(result)
}

/// Build the same exact OCCT profile edges in one of RAi's three
/// axis-aligned datum planes. Sketch coordinates remain local 2D values;
/// only this boundary maps them into world coordinates.
pub fn build_profile_edges_on_plane(
    profile: &EvaluatedProfile,
    plane: &SketchPlane,
) -> Result<Vec<Edge>, String> {
    let (u, v, normal) = match plane {
        SketchPlane::GlobalXy => (DVec3::X, DVec3::Y, DVec3::Z),
        SketchPlane::GlobalYz => (DVec3::Y, DVec3::Z, DVec3::X),
        SketchPlane::GlobalZx => (DVec3::Z, DVec3::X, DVec3::Y),
        SketchPlane::Datum(id) => return Err(format!("Datum Plane '{id}' 尚未解析。")),
    };
    let point = |p: [f64; 2]| u * p[0] + v * p[1];
    let mut result = Vec::new();
    for loop_ in &profile.loops {
        let want_positive = loop_.nesting_depth == 0;
        let reverse = (loop_.signed_area > 0.0) != want_positive;
        if loop_.entities.len() == 1 {
            if let SketchEntityGeometry::Circle { center, radius } = &loop_.entities[0] {
                let r = radius_mm(radius)?;
                result.push(Edge::circle(r, if want_positive { normal } else { -normal })
                    .map_err(|error| format!("OCCT 圆边构造失败：{error:?}"))?
                    .translate(point(*center)));
                continue;
            }
        }
        let entities: Vec<SketchEntityGeometry> = if reverse {
            loop_.entities.iter().rev().cloned().map(reverse_geometry).collect::<Result<_,_>>()?
        } else { loop_.entities.clone() };
        for entity in entities {
            let edge = match entity {
                SketchEntityGeometry::Line { start, end } =>
                    Edge::line(point(start), point(end)),
                SketchEntityGeometry::Arc { center, radius, start_angle, end_angle } => {
                    let r = radius_mm(&radius)?;
                    let sample = |angle: f64| point([
                        center[0] + r * angle.cos(),
                        center[1] + r * angle.sin(),
                    ]);
                    Edge::arc_3pts(sample(start_angle), sample((start_angle + end_angle) * 0.5), sample(end_angle))
                }
                SketchEntityGeometry::Circle { .. } =>
                    return Err("圆形轮廓不能与线段/圆弧混接".into()),
                SketchEntityGeometry::Point { .. } =>
                    return Err("点实体不能构成可拉伸闭合轮廓".into()),
            }.map_err(|error| format!("OCCT 平面轮廓边构造失败：{error:?}"))?;
            result.push(edge);
        }
    }
    Ok(result)
}

pub fn parse_profile_text(source: &str) -> Result<SketchDefinition, String> {
    let mut entities = Vec::new();
    let mut constraints = Vec::new();
    let mut legacy_points = Vec::new();
    let mut has_explicit = false;
    for (line_index, raw) in source.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') { continue; }
        let fields: Vec<_> = line.split(',').map(str::trim).collect();
        let kind = fields[0].to_ascii_uppercase();
        if kind == "K" {
            if !legacy_points.is_empty() {
                return Err(format!("第 {} 行：旧式顶点列表不能混用约束记录", line_index + 1));
            }
            has_explicit = true;
            let constraint_kind = match fields.get(1).map(|s| s.to_ascii_lowercase()).as_deref() {
                Some("coincident") => SketchConstraintKind::Coincident,
                Some("horizontal") => SketchConstraintKind::Horizontal,
                Some("vertical") => SketchConstraintKind::Vertical,
                Some("distance") => SketchConstraintKind::Distance,
                Some("radius") => SketchConstraintKind::Radius,
                Some("diameter") => SketchConstraintKind::Diameter,
                Some("angle") => SketchConstraintKind::Angle,
                Some("parallel") => SketchConstraintKind::Parallel,
                Some("perpendicular") => SketchConstraintKind::Perpendicular,
                Some("equal") => SketchConstraintKind::Equal,
                Some("tangent") => SketchConstraintKind::Tangent,
                Some("concentric") => SketchConstraintKind::Concentric,
                Some("fixed") => SketchConstraintKind::Fixed,
                _ => return Err(format!("第 {} 行：未知约束类型", line_index + 1)),
            };
            let arity = match constraint_kind {
                SketchConstraintKind::Horizontal | SketchConstraintKind::Vertical
                | SketchConstraintKind::Radius | SketchConstraintKind::Diameter
                | SketchConstraintKind::Fixed => 1,
                _ => 2,
            };
            let dimensional = matches!(constraint_kind,
                SketchConstraintKind::Distance | SketchConstraintKind::Radius
                | SketchConstraintKind::Diameter | SketchConstraintKind::Angle);
            let expected = 2 + arity + if dimensional { 1 } else { 0 };
            if fields.len() != expected && !(dimensional && fields.len() == expected + 1) {
                return Err(format!("第 {} 行：约束 K,类型,实体[,实体][,数值[,单位]] 参数数量不正确", line_index + 1));
            }
            let entity_start = 2;
            let entity_ids = fields[entity_start..entity_start + arity].iter().map(|s| (*s).to_string()).collect();
            let value = if dimensional {
                let number = parse_number(fields[entity_start + arity], line_index)?;
                let (number, unit) = if constraint_kind == SketchConstraintKind::Angle {
                    let unit = match fields.get(entity_start + arity + 1).map(|s| s.to_ascii_lowercase()).as_deref() {
                        None | Some("deg") | Some("degree") => ParameterUnit::Degree,
                        Some("rad") => ParameterUnit::Radian,
                        _ => return Err(format!("第 {} 行：角度单位仅支持 deg 或 rad", line_index + 1)),
                    };
                    (number, unit)
                } else {
                    let (scale, unit) = match fields.get(entity_start + arity + 1).map(|s| s.to_ascii_lowercase()).as_deref() {
                        None | Some("mm") => (1.0, ParameterUnit::Millimeter),
                        Some("cm") => (10.0, ParameterUnit::Millimeter),
                        Some("m") => (1000.0, ParameterUnit::Millimeter),
                        _ => return Err(format!("第 {} 行：长度单位仅支持 mm、cm 或 m", line_index + 1)),
                    };
                    (number * scale, unit)
                };
                Some(ParameterValue::Scalar { value: number, unit })
            } else { None };
            constraints.push(SketchConstraint {
                id: format!("constraint-{}", constraints.len() + 1),
                kind: constraint_kind,
                entities: entity_ids,
                value,
            });
            continue;
        }
        if fields.len() == 2 && !has_explicit {
            let x = parse_number(fields[0], line_index)?;
            let y = parse_number(fields[1], line_index)?;
            legacy_points.push([x, y]);
            continue;
        }
        if !legacy_points.is_empty() {
            return Err(format!("第 {} 行：不能混用旧式顶点列表与 L/A/C 曲线语法", line_index + 1));
        }
        has_explicit = true;
        let (entity_id, values) = match (kind.as_str(), fields.len()) {
            ("L", 5) | ("A", 6) | ("C", 4) =>
                (format!("profile-{}", entities.len() + 1), &fields[1..]),
            ("L", 6) | ("A", 7) | ("C", 5) =>
                (fields[1].to_string(), &fields[2..]),
            _ => return Err(format!(
                "第 {} 行语法错误：L[,id],x1,y1,x2,y2；A[,id],cx,cy,r,start度,end度；C[,id],cx,cy,r；K,约束类型,实体[,实体][,数值[,单位]]",
                line_index + 1
            )),
        };
        let geometry = match kind.as_str() {
            "L" => SketchEntityGeometry::Line {
                start: [parse_number(values[0], line_index)?, parse_number(values[1], line_index)?],
                end: [parse_number(values[2], line_index)?, parse_number(values[3], line_index)?],
            },
            "A" => {
                let center = [parse_number(values[0], line_index)?, parse_number(values[1], line_index)?];
                let radius = parse_number(values[2], line_index)?;
                let start = parse_number(values[3], line_index)?.to_radians();
                let end = parse_number(values[4], line_index)?.to_radians();
                SketchEntityGeometry::Arc {
                    center, radius: ParameterValue::Scalar { value: radius, unit: ParameterUnit::Millimeter },
                    start_angle: start, end_angle: end,
                }
            }
            "C" => {
                let center = [parse_number(values[0], line_index)?, parse_number(values[1], line_index)?];
                let radius = parse_number(values[2], line_index)?;
                SketchEntityGeometry::Circle {
                    center, radius: ParameterValue::Scalar { value: radius, unit: ParameterUnit::Millimeter },
                }
            }
            _ => unreachable!(),
        };
        entities.push(SketchEntity { id: entity_id, geometry });
    }
    if !legacy_points.is_empty() {
        return polygon_sketch(&legacy_points);
    }
    let sketch = SketchDefinition { plane: SketchPlane::GlobalXy, entities, constraints };
    sketch.validate()?;
    evaluate_profile(&sketch)?;
    Ok(sketch)
}

pub fn profile_to_text(sketch: &SketchDefinition) -> Result<String, String> {
    let mut lines = Vec::new();
    for entity in &sketch.entities {
        let line = match &entity.geometry {
            SketchEntityGeometry::Line { start, end } =>
                format!("L,{},{},{},{},{}", entity.id, start[0], start[1], end[0], end[1]),
            SketchEntityGeometry::Circle { center, radius } =>
                format!("C,{},{},{},{}", entity.id, center[0], center[1], radius_mm(radius)?),
            SketchEntityGeometry::Arc { center, radius, start_angle, end_angle } =>
                format!("A,{},{},{},{},{},{}", entity.id, center[0], center[1], radius_mm(radius)?,
                    start_angle.to_degrees(), end_angle.to_degrees()),
            SketchEntityGeometry::Point { .. } =>
                return Err("草图含有点实体，无法序列化为闭合轮廓编辑文本".into()),
        };
        lines.push(line);
    }
    for constraint in &sketch.constraints {
        let kind = match constraint.kind {
            SketchConstraintKind::Coincident => "coincident",
            SketchConstraintKind::Horizontal => "horizontal",
            SketchConstraintKind::Vertical => "vertical",
            SketchConstraintKind::Distance => "distance",
            SketchConstraintKind::Radius => "radius",
            SketchConstraintKind::Diameter => "diameter",
            SketchConstraintKind::Angle => "angle",
            SketchConstraintKind::Parallel => "parallel",
            SketchConstraintKind::Perpendicular => "perpendicular",
            SketchConstraintKind::Equal => "equal",
            SketchConstraintKind::Tangent => "tangent",
            SketchConstraintKind::Concentric => "concentric",
            SketchConstraintKind::Fixed => "fixed",
        };
        let mut row = format!("K,{kind},{}", constraint.entities.join(","));
        if let Some(value) = &constraint.value {
            match value {
                ParameterValue::Scalar { value, unit } => {
                    let unit = match unit {
                        ParameterUnit::Millimeter => "mm",
                        ParameterUnit::Centimeter => "cm",
                        ParameterUnit::Meter => "m",
                        ParameterUnit::Degree => "deg",
                        ParameterUnit::Radian => "rad",
                        ParameterUnit::Unitless => return Err("约束值不能使用无单位参数".into()),
                    };
                    row.push_str(&format!(",{value},{unit}"));
                }
                _ => return Err("当前轮廓编辑器仅支持数值型驱动约束".into()),
            }
        }
        lines.push(row);
    }
    Ok(lines.join("\n"))
}

fn exact_chain_area(chain: &[SketchEntityGeometry]) -> Result<f64, String> {
    let mut twice_area = 0.0;
    for entity in chain {
        match entity {
            SketchEntityGeometry::Line { start, end } => {
                twice_area += start[0] * end[1] - end[0] * start[1];
            }
            SketchEntityGeometry::Arc { center, radius, start_angle, end_angle } => {
                let r = radius_mm(radius)?;
                twice_area += center[0] * r * (end_angle.sin() - start_angle.sin())
                    + center[1] * r * (start_angle.cos() - end_angle.cos())
                    + r * r * (end_angle - start_angle);
            }
            _ => return Err("轮廓环中存在不支持的几何实体".into()),
        }
    }
    let area = twice_area * 0.5;
    if !area.is_finite() || area.abs() <= GEOMETRY_EPSILON {
        return Err("轮廓精确面积为零或数值过小".into());
    }
    Ok(area)
}

pub fn validate_polygon(points: &[[f64; 2]]) -> Result<f64, String> {
    if points.len() < 3 { return Err("闭合轮廓至少需要 3 个顶点".into()); }
    if points.len() > MAX_PROFILE_ENTITIES { return Err(format!("轮廓顶点数超过限制（{MAX_PROFILE_ENTITIES}）")); }
    for (index, point) in points.iter().enumerate() {
        validate_point(point, index)?;
        if distance_squared(*point, points[(index + 1) % points.len()]) <= 1.0e-20 {
            return Err(format!("轮廓第 {} 条边长度为零或过短", index + 1));
        }
    }
    let area = sampled_area(points);
    if !area.is_finite() || area.abs() <= GEOMETRY_EPSILON { return Err("轮廓面积为零或数值过小".into()); }
    validate_sampled_loop(points)?;
    Ok(area)
}

fn parse_number(value: &str, line: usize) -> Result<f64, String> {
    let parsed = value.parse::<f64>().map_err(|_| format!("第 {} 行包含无效数字", line + 1))?;
    if !parsed.is_finite() || parsed.abs() > MAX_COORDINATE {
        return Err(format!("第 {} 行数值无效或超出 ±1,000,000 mm", line + 1));
    }
    Ok(parsed)
}

fn validate_point(point: &[f64; 2], index: usize) -> Result<(), String> {
    if point.iter().any(|value| !value.is_finite() || value.abs() > MAX_COORDINATE) {
        return Err(format!("轮廓坐标 {} 无效或超出建模范围", index + 1));
    }
    Ok(())
}

fn radius_mm(value: &ParameterValue) -> Result<f64, String> {
    match value {
        ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter }
            if value.is_finite() && *value > 0.0 && *value <= MAX_COORDINATE => Ok(*value),
        _ => Err("圆弧/圆半径必须是有效的正毫米参数".into()),
    }
}

fn endpoints(entity: &SketchEntityGeometry) -> Result<([f64; 2], [f64; 2]), String> {
    match entity {
        SketchEntityGeometry::Line { start, end } => Ok((*start, *end)),
        SketchEntityGeometry::Arc { center, radius, start_angle, end_angle } => {
            let r = radius_mm(radius)?;
            Ok((arc_point(*center, r, *start_angle), arc_point(*center, r, *end_angle)))
        }
        SketchEntityGeometry::Circle { .. } => Err("整圆不能作为开放链段".into()),
        SketchEntityGeometry::Point { .. } => Err("点实体不能构成轮廓边".into()),
    }
}

fn arc_point(center: [f64; 2], radius: f64, angle: f64) -> [f64; 2] {
    [center[0] + radius * angle.cos(), center[1] + radius * angle.sin()]
}

fn reverse_geometry(entity: SketchEntityGeometry) -> Result<SketchEntityGeometry, String> {
    Ok(match entity {
        SketchEntityGeometry::Line { start, end } => SketchEntityGeometry::Line { start: end, end: start },
        SketchEntityGeometry::Arc { center, radius, start_angle, end_angle } =>
            SketchEntityGeometry::Arc { center, radius, start_angle: end_angle, end_angle: start_angle },
        other => other,
    })
}

fn sample_geometry(entity: &SketchEntityGeometry) -> Result<Vec<[f64; 2]>, String> {
    match entity {
        SketchEntityGeometry::Circle { center, radius } => {
            let r = radius_mm(radius)?;
            Ok((0..128).map(|i| {
                let a = std::f64::consts::TAU * i as f64 / 128.0;
                arc_point(*center, r, a)
            }).collect())
        }
        SketchEntityGeometry::Arc { center, radius, start_angle, end_angle } => {
            let r = radius_mm(radius)?;
            let sweep = end_angle - start_angle;
            if !sweep.is_finite() || sweep.abs() <= 1.0e-10 || sweep.abs() >= std::f64::consts::TAU - 1.0e-10 {
                return Err("圆弧角度范围必须大于零且小于 360 度".into());
            }
            let steps = (sweep.abs().to_degrees() / 4.0).ceil().max(2.0) as usize;
            Ok((0..=steps).map(|i| {
                let a = start_angle + sweep * i as f64 / steps as f64;
                arc_point(*center, r, a)
            }).collect())
        }
        SketchEntityGeometry::Line { start, end } => Ok(vec![*start, *end]),
        SketchEntityGeometry::Point { .. } => Err("点实体不能构成轮廓边".into()),
    }
}

fn sample_chain(chain: &[SketchEntityGeometry]) -> Result<Vec<[f64; 2]>, String> {
    let mut points = Vec::new();
    for entity in chain {
        let mut sampled = sample_geometry(entity)?;
        if !points.is_empty() { sampled.remove(0); }
        points.extend(sampled);
    }
    if points.len() > 1 && same_point(points[0], *points.last().unwrap()) { points.pop(); }
    Ok(points)
}

fn validate_sampled_loop(points: &[[f64; 2]]) -> Result<(), String> {
    if points.len() < 3 { return Err("闭合轮廓至少需要三个有效采样点".into()); }
    for (i, point) in points.iter().enumerate() {
        if !point.iter().all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE) {
            return Err(format!("轮廓采样点 {} 坐标无效", i + 1));
        }
        if distance_squared(*point, points[(i + 1) % points.len()]) <= 1.0e-20 {
            return Err("轮廓包含零长度或重复相邻点".into());
        }
    }
    let area = sampled_area(points);
    if !area.is_finite() || area.abs() <= GEOMETRY_EPSILON { return Err("轮廓面积为零或数值过小".into()); }
    for i in 0..points.len() {
        let i2 = (i + 1) % points.len();
        for j in (i + 1)..points.len() {
            let j2 = (j + 1) % points.len();
            if i == j || i2 == j || j2 == i { continue; }
            if segments_intersect(points[i], points[i2], points[j], points[j2]) {
                return Err(format!("轮廓边 {} 与边 {} 相交或接触", i + 1, j + 1));
            }
        }
    }
    Ok(())
}

fn sampled_loops_intersect(a: &[[f64; 2]], b: &[[f64; 2]]) -> bool {
    for i in 0..a.len() {
        for j in 0..b.len() {
            if segments_intersect(a[i], a[(i + 1) % a.len()], b[j], b[(j + 1) % b.len()]) { return true; }
        }
    }
    false
}

fn point_in_polygon(point: [f64; 2], polygon: &[[f64; 2]]) -> bool {
    let mut inside = false;
    let mut j = polygon.len() - 1;
    for i in 0..polygon.len() {
        let a = polygon[i];
        let b = polygon[j];
        if on_segment(a, b, point) { return false; }
        if (a[1] > point[1]) != (b[1] > point[1])
            && point[0] < (b[0] - a[0]) * (point[1] - a[1]) / (b[1] - a[1]) + a[0] {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn sampled_area(points: &[[f64; 2]]) -> f64 {
    (0..points.len()).map(|i| {
        let a = points[i];
        let b = points[(i + 1) % points.len()];
        a[0] * b[1] - b[0] * a[1]
    }).sum::<f64>() * 0.5
}

fn same_point(a: [f64; 2], b: [f64; 2]) -> bool {
    distance_squared(a, b) <= ENDPOINT_TOLERANCE * ENDPOINT_TOLERANCE
}
fn distance_squared(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)
}
fn cross(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}
fn on_segment(a: [f64; 2], b: [f64; 2], p: [f64; 2]) -> bool {
    const EPS: f64 = 1.0e-8;
    cross(a, b, p).abs() <= EPS
        && p[0] >= a[0].min(b[0]) - EPS && p[0] <= a[0].max(b[0]) + EPS
        && p[1] >= a[1].min(b[1]) - EPS && p[1] <= a[1].max(b[1]) + EPS
}
fn segments_intersect(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    const EPS: f64 = 1.0e-8;
    let (ab_c, ab_d, cd_a, cd_b) = (cross(a,b,c), cross(a,b,d), cross(c,d,a), cross(c,d,b));
    if ((ab_c > EPS && ab_d < -EPS) || (ab_c < -EPS && ab_d > EPS))
        && ((cd_a > EPS && cd_b < -EPS) || (cd_a < -EPS && cd_b > EPS)) { return true; }
    (ab_c.abs() <= EPS && on_segment(a,b,c))
        || (ab_d.abs() <= EPS && on_segment(a,b,d))
        || (cd_a.abs() <= EPS && on_segment(c,d,a))
        || (cd_b.abs() <= EPS && on_segment(c,d,b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_circle_hole_and_checks_net_area() {
        let sketch = parse_profile_text("L,0,0,100,0\nL,100,0,100,100\nL,100,100,0,100\nL,0,100,0,0\nC,50,50,10").unwrap();
        let profile = evaluate_profile(&sketch).unwrap();
        assert_eq!(profile.loops.len(), 2);
        assert_eq!(profile.loops[0].nesting_depth, 0);
        assert_eq!(profile.loops[1].nesting_depth, 1);
        assert!((profile.net_area - (10_000.0 - std::f64::consts::PI * 100.0)).abs() < 1.0);
        assert_eq!(build_profile_edges(&profile).unwrap().len(), 5);
    }

    #[test]
    fn joins_arc_and_lines_into_one_closed_wire() {
        let sketch = parse_profile_text(
            "L,0,0,40,0\nL,40,0,40,20\nA,20,20,20,0,180\nL,0,20,0,0"
        ).unwrap();
        let profile = evaluate_profile(&sketch).unwrap();
        assert_eq!(profile.loops.len(), 1);
        assert!(profile.net_area > 0.0);
        assert_eq!(build_profile_edges(&profile).unwrap().len(), 4);
    }

    #[test]
    fn rejects_open_touching_and_disconnected_outer_loops() {
        assert!(parse_profile_text("L,0,0,10,0\nL,10,0,10,10").is_err());
        assert!(parse_profile_text("L,0,0,10,0\nL,10,0,10,10\nL,10,10,0,10\nL,0,10,0,0\nC,10,5,2").is_err());
        assert!(parse_profile_text(
            "L,0,0,10,0\nL,10,0,10,10\nL,10,10,0,10\nL,0,10,0,0\nL,20,0,30,0\nL,30,0,30,10\nL,30,10,20,10\nL,20,10,20,0"
        ).is_err());
    }

    #[test]
    fn legacy_polyline_text_remains_supported() {
        let sketch = parse_profile_text("0,0\n30,0\n30,20\n0,20").unwrap();
        assert_eq!(polygon_points(&sketch).unwrap().len(), 4);
    }
}
