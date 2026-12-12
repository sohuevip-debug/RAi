//! Provider-neutral, read-only dispatch surface for native CAD agent tools.
//!
//! The dispatcher can inspect the live RAi model, prepare inert edit proposals,
//! and request OCCT-backed validation. It never commits edits: approval and
//! execution remain explicit application/user actions through native APIs.
use crate::cad::NativeModelingSession;

use super::{
    NativeAgentBrief, NativeCadContextSnapshot, NativeFeatureEditBatch,
    NativeSketchConstraintProposal, NativeSketchGeometryProposal, NativeSketchCreationProposal, NativeValidationReport, validate_native_document,
};

/// Stable tool identifiers exposed to an LLM/provider adapter.
pub const NATIVE_AGENT_TOOL_NAMES: &[&str] = &[
    "inspect_native_model",
    "propose_feature_parameter_batch",
    "propose_sketch_constraint",
    "propose_sketch_geometry",
    "propose_create_sketch",
    "propose_sketch_solid_feature",
    "propose_topology_modifier",
    "propose_native_modeling_plan",
    "validate_native_document",
];

/// JSON Schema documents for adapters that support function/tool calling.
/// Schemas intentionally contain no arbitrary code, file, shell, or raw B-Rep inputs.
pub fn native_agent_tool_schema(name: &str) -> Option<&'static str> {
    match name {
        "inspect_native_model" => Some(r#"{"type":"object","properties":{},"required":[],"additionalProperties":false}"#),
        "propose_feature_parameter_batch" => Some(r#"{"type":"object","properties":{"changes":{"type":"array","minItems":1,"items":{"type":"object","properties":{"feature_id":{"type":"string","minLength":1},"field":{"type":"string","enum":["distance","angle","depth","diameter","spacing","radius","thickness"]},"expression":{"type":"string","minLength":1}},"required":["feature_id","field","expression"],"additionalProperties":false}}},"required":["changes"],"additionalProperties":false}"#),
        "propose_sketch_constraint" => Some(r#"{"type":"object","properties":{"feature_id":{"type":"string","minLength":1},"constraint_id":{"type":"string","minLength":1},"kind":{"type":"string","enum":["coincident","horizontal","vertical","distance","radius","diameter","angle","parallel","perpendicular","equal","tangent","concentric","fixed"]},"entities":{"type":"array","minItems":1,"maxItems":2,"items":{"type":"string","minLength":1}},"value":{"type":["number","null"]},"unit":{"type":["string","null"],"enum":["mm","cm","m","deg","rad",null]}},"required":["feature_id","constraint_id","kind","entities","value","unit"],"additionalProperties":false}"#),
        "propose_sketch_geometry" => Some(r#"{"type":"object","properties":{"feature_id":{"type":"string","minLength":1},"entities":{"type":"array","minItems":1,"maxItems":128,"items":{"type":"object","properties":{"id":{"type":"string","minLength":1},"kind":{"type":"string","enum":["point","line","circle","arc"]},"point":{"type":["array","null"],"items":{"type":"number"},"minItems":2,"maxItems":2},"start":{"type":["array","null"],"items":{"type":"number"},"minItems":2,"maxItems":2},"end":{"type":["array","null"],"items":{"type":"number"},"minItems":2,"maxItems":2},"center":{"type":["array","null"],"items":{"type":"number"},"minItems":2,"maxItems":2},"radius":{"type":["number","null"]},"start_angle":{"type":["number","null"]},"end_angle":{"type":["number","null"]}},"required":["id","kind","point","start","end","center","radius","start_angle","end_angle"],"additionalProperties":false}}},"required":["feature_id","entities"],"additionalProperties":false}"#),
        "propose_create_sketch" => Some(r#"{"type":"object","properties":{"body_id":{"type":"string","minLength":1},"feature_id":{"type":"string","minLength":1},"name":{"type":"string","minLength":1},"plane":{"type":"string","description":"global_xy/global_yz/global_zx or datum:<existing Datum Plane ID> returned by inspect_native_model","pattern":"^(global_xy|global_yz|global_zx|datum:[A-Za-z0-9_-]{1,128})$"},"entities":{"type":"array","minItems":1,"maxItems":128,"items":{"type":"object","properties":{"id":{"type":"string","minLength":1},"kind":{"type":"string","enum":["point","line","circle","arc"]},"point":{"type":["array","null"],"items":{"type":"number"},"minItems":2,"maxItems":2},"start":{"type":["array","null"],"items":{"type":"number"},"minItems":2,"maxItems":2},"end":{"type":["array","null"],"items":{"type":"number"},"minItems":2,"maxItems":2},"center":{"type":["array","null"],"items":{"type":"number"},"minItems":2,"maxItems":2},"radius":{"type":["number","null"]},"start_angle":{"type":["number","null"]},"end_angle":{"type":["number","null"]}},"required":["id","kind","point","start","end","center","radius","start_angle","end_angle"],"additionalProperties":false}}},"required":["body_id","feature_id","name","plane","entities"],"additionalProperties":false}"#),
        "propose_sketch_solid_feature" => Some(r#"{"type":"object","properties":{"body_id":{"type":"string","minLength":1},"sketch_feature_id":{"type":"string","minLength":1},"operation":{"type":"string","enum":["extrude","revolve","pocket","hole","counterbore","countersink"]},"value":{"type":"number"},"symmetric":{"type":"boolean"},"axis_origin":{"type":["array","null"],"items":{"type":"number"},"minItems":3,"maxItems":3},"axis_direction":{"type":["array","null"],"items":{"type":"number"},"minItems":3,"maxItems":3},"local_axis_origin":{"type":["array","null"],"items":{"type":"number"},"minItems":2,"maxItems":2},"local_axis_direction":{"type":["array","null"],"items":{"type":"number"},"minItems":2,"maxItems":2},"pocket_extent":{"type":["string","null"],"enum":["blind","through_all",null]}},"required":["body_id","sketch_feature_id","operation","value","symmetric","axis_origin","axis_direction","local_axis_origin","local_axis_direction","pocket_extent"],"additionalProperties":false}"#),
        "propose_topology_modifier" => Some(r#"{"type":"object","properties":{"body_id":{"type":"string","minLength":1},"source_feature_id":{"type":"string","minLength":1},"operation":{"type":"string","enum":["fillet","chamfer","shell"]},"references":{"type":"array","minItems":1,"maxItems":64,"items":{"type":"string","minLength":1,"maxLength":8192}},"value_mm":{"type":"number","exclusiveMinimum":0,"maximum":1000000}},"required":["body_id","source_feature_id","operation","references","value_mm"],"additionalProperties":false}"#),
        "propose_native_modeling_plan" => Some(r#"{"type":"object","properties":{"request_text":{"type":"string","minLength":1}},"required":["request_text"],"additionalProperties":false}"#),
        "validate_native_document" => Some(r#"{"type":"object","properties":{},"additionalProperties":false}"#),
        _ => None,
    }
}

/// Typed requests after provider JSON has been parsed and schema-checked.
#[derive(Debug, Clone, PartialEq)]
pub enum NativeAgentToolRequest {
    InspectNativeModel,
    ProposeFeatureParameterBatch { changes: Vec<(String, String, String)> },
    ProposeNativeModelingPlan { request_text: String },
    ProposeSketchConstraint { feature_id: String, constraint_id: String, kind: String, entities: Vec<String>, value: Option<f64>, unit: Option<String> },
    ProposeSketchGeometry { feature_id: String, entities: Vec<crate::cad::SketchEntity> },
    ProposeCreateSketch { body_id: String, feature_id: String, name: String, plane: String, entities: Vec<crate::cad::SketchEntity> },
    ProposeSketchSolidFeature { body_id: String, sketch_feature_id: String, operation: String, value: f64, symmetric: bool, axis: Option<crate::cad::AxisReference>, pocket_extent: Option<crate::cad::PocketExtent> },
    ProposeTopologyModifier { body_id: String, source_feature_id: String, operation: String, references: Vec<crate::cad::TopologyReference>, value_mm: f64 },
    ValidateNativeDocument,
}

/// Structured tool results. A feature batch is an inert proposal and is never
/// automatically approved or applied by this dispatcher.
#[derive(Debug, Clone, PartialEq)]
pub enum NativeAgentToolResponse {
    Context {
        brief: NativeAgentBrief,
        snapshot: NativeCadContextSnapshot,
    },
    FeatureBatchProposal(NativeFeatureEditBatch),
    SketchConstraintProposal(NativeSketchConstraintProposal),
    SketchGeometryProposal(NativeSketchGeometryProposal),
    SketchCreationProposal(NativeSketchCreationProposal),
    SketchSolidFeatureProposal(super::NativeSketchSolidProposal),
    TopologyModifierProposal(super::NativeTopologyModifierProposal),
    ModelingPlanProposal { plan: super::FeaturePlan, graph: super::NativePlanGraph },
    Validation(NativeValidationReport),
}

impl NativeAgentToolResponse {
    /// Convert native tool results into compact JSON suitable for a provider
    /// tool-result message. Geometry remains represented by metrics/evidence,
    /// never by a second serialized B-Rep payload.
    pub fn to_provider_json(&self) -> Result<String, String> {
        let value = match self {
            Self::Context { brief, .. } => serde_json::json!({
                "kind": "native_model_context",
                "document_id": brief.document_id,
                "document_name": brief.document_name,
                "revision": brief.revision,
                "length_unit": brief.length_unit,
                "body_count": brief.body_count,
                "active_body_ids": brief.active_body_ids,
                "feature_count": brief.feature_count,
                "sketch_count": brief.sketch_count,
                "named_parameter_count": brief.named_parameter_count,
                "blocking_issues": brief.has_blocking_issues(),
                "issues": brief.issues.iter().map(|issue| serde_json::json!({
                    "kind": format!("{:?}", issue.kind),
                    "subject_id": issue.subject_id,
                    "message": issue.message,
                })).collect::<Vec<_>>(),
                "context": brief.prompt_context,
            }),
            Self::FeatureBatchProposal(proposal) => serde_json::json!({
                "kind": "feature_parameter_batch_proposal",
                "document_id": proposal.document_id,
                "expected_revision": proposal.expected_revision,
                "changes": proposal.changes.iter().map(|(feature_id, field, expression)| serde_json::json!({
                    "feature_id": feature_id,
                    "field": field,
                    "expression": expression,
                })).collect::<Vec<_>>(),
                "impacted_feature_ids": proposal.impacted_feature_ids,
                "requires_user_approval": true,
                "approved": proposal.is_approved(),
                "applied": false,
            }),
            Self::SketchConstraintProposal(proposal) => serde_json::json!({
                "kind": "native_sketch_constraint_proposal",
                "document_id": proposal.document_id,
                "expected_revision": proposal.expected_revision,
                "feature_id": proposal.feature_id,
                "constraint_id": proposal.constraint_id,
                "constraint_kind": format!("{:?}", proposal.constraint.kind),
                "entity_ids": proposal.constraint.entities,
                "driving_value": proposal.constraint.value,
                "solver": format!("{:?}", proposal.solve_report),
                "requires_user_approval": true,
                "approved": proposal.is_approved(),
                "applied": false
            }),
            Self::SketchGeometryProposal(proposal) => serde_json::json!({
                "kind": "native_sketch_geometry_proposal",
                "document_id": proposal.document_id,
                "expected_revision": proposal.expected_revision,
                "feature_id": proposal.feature_id,
                "entities": proposal.entities,
                "solver": format!("{:?}", proposal.solve_report),
                "requires_user_approval": true,
                "approved": proposal.is_approved(),
                "applied": false
            }),
            Self::TopologyModifierProposal(proposal) => serde_json::json!({
                "kind": "native_topology_modifier_proposal",
                "document_id": proposal.document_id,
                "expected_revision": proposal.expected_revision,
                "body_id": proposal.body_id,
                "source_feature_id": proposal.source_feature_id,
                "operation": proposal.operation,
                "reference_count": proposal.references.len(),
                "references": proposal.references.iter().map(|reference| serde_json::json!({
                    "kind": format!("{:?}", reference.kind),
                    "source_feature_id": reference.source_feature.0,
                    "persistent_name": reference.persistent_name,
                })).collect::<Vec<_>>(),
                "value_mm": proposal.value_mm,
                "requires_user_approval": true,
                "approved": proposal.is_approved(),
                "applied": false
            }),
            Self::SketchSolidFeatureProposal(proposal) => serde_json::json!({
                "kind": "native_sketch_solid_feature_proposal",
                "document_id": proposal.document_id,
                "expected_revision": proposal.expected_revision,
                "body_id": proposal.body_id,
                "sketch_feature_id": proposal.sketch_feature_id,
                "operation": proposal.operation,
                "value": proposal.distance_or_angle,
                "requires_user_approval": true,
                "approved": proposal.is_approved(),
                "applied": false
            }),
            Self::SketchCreationProposal(proposal) => serde_json::json!({
                "kind": "native_sketch_creation_proposal",
                "document_id": proposal.document_id,
                "expected_revision": proposal.expected_revision,
                "body_id": proposal.body_id,
                "feature_id": proposal.feature_id,
                "name": proposal.name,
                "plane": format!("{:?}", proposal.sketch.plane),
                "entities": proposal.sketch.entities,
                "solver": format!("{:?}", proposal.solve_report),
                "requires_user_approval": true,
                "approved": proposal.is_approved(),
                "applied": false
            }),
            Self::ModelingPlanProposal { plan, graph } => serde_json::json!({
                "kind": "native_modeling_plan_proposal",
                "source_text": plan.request.source_text,
                "request": plan.request,
                "feature_steps": plan.feature_steps,
                "estimated_volume_mm3": plan.volume_mm3,
                "assumptions": plan.request.assumptions,
                "dependency_graph": graph.nodes.iter().map(|node| serde_json::json!({
                    "id": node.id, "operation": node.operation, "depends_on": node.depends_on
                })).collect::<Vec<_>>(),
                "requires_native_preview": true,
                "requires_user_design_approval": true,
                "applied": false
            }),
            Self::Validation(report) => serde_json::json!({
                "kind": "native_occt_validation",
                "passed": report.evidence.passed,
                "document_id": report.evidence.document_id,
                "document_revision": report.evidence.document_revision,
                "model_sha256": report.evidence.model_sha256,
                "validator": report.evidence.validator,
                "summary": report.evidence.summary,
                "body_count": report.body_count,
                "valid_body_count": report.valid_body_count,
                "total_volume_mm3": report.total_volume_mm3,
                "bodies": report.bodies.iter().map(|body| serde_json::json!({
                    "body_id": body.body_id,
                    "volume_mm3": body.volume_mm3,
                    "bounds_min_mm": body.bounds_min_mm,
                    "bounds_max_mm": body.bounds_max_mm,
                    "dimensions_mm": body.dimensions_mm,
                })).collect::<Vec<_>>(),
            }),
        };
        serde_json::to_string(&value).map_err(|error| format!("工具结果 JSON 序列化失败：{error}"))
    }
}

/// Parse an untrusted provider tool-call payload into the closed typed request set.
/// This is the enforcement layer; JSON Schema advertised to providers is advisory only.
pub fn parse_native_agent_tool_call(
    name: &str,
    arguments_json: &str,
) -> Result<NativeAgentToolRequest, String> {
    let value: serde_json::Value = serde_json::from_str(arguments_json)
        .map_err(|error| format!("工具参数不是有效 JSON：{error}"))?;
    let object = value.as_object()
        .ok_or_else(|| "工具参数根节点必须是 JSON object。".to_string())?;
    match name {
        "inspect_native_model" | "validate_native_document" => {
            if !object.is_empty() {
                return Err(format!("工具 '{}' 不接受任何参数。", name));
            }
            if name == "inspect_native_model" {
                Ok(NativeAgentToolRequest::InspectNativeModel)
            } else {
                Ok(NativeAgentToolRequest::ValidateNativeDocument)
            }
        }
        "propose_sketch_constraint" => {
            let allowed = ["feature_id", "constraint_id", "kind", "entities", "value", "unit"];
            if object.keys().any(|key| !allowed.contains(&key.as_str()))
                || !["feature_id", "constraint_id", "kind", "entities"].iter().all(|key| object.contains_key(*key)) {
                return Err("草图约束工具字段不合法；必须包含 feature_id、constraint_id、kind、entities。".into());
            }
            let string_field = |key: &str| -> Result<String, String> {
                object.get(key).and_then(serde_json::Value::as_str)
                    .filter(|value| !value.trim().is_empty())
                    .map(str::to_string)
                    .ok_or_else(|| format!("{key} 必须是非空字符串。"))
            };
            let feature_id = string_field("feature_id")?;
            let constraint_id = string_field("constraint_id")?;
            let kind = string_field("kind")?;
            let entities = object["entities"].as_array()
                .ok_or_else(|| "entities 必须是字符串数组。".to_string())?
                .iter().map(|item| item.as_str().filter(|value| !value.trim().is_empty())
                    .map(str::to_string).ok_or_else(|| "entities 中的每项都必须是非空字符串。".to_string()))
                .collect::<Result<Vec<_>, _>>()?;
            if entities.is_empty() || entities.len() > 2 {
                return Err("entities 必须包含 1 或 2 个实体 ID。".into());
            }
            if !matches!(kind.as_str(), "coincident"|"horizontal"|"vertical"|"distance"|"radius"|"diameter"|"angle"|"parallel"|"perpendicular"|"equal"|"tangent"|"concentric"|"fixed") {
                return Err(format!("不支持的草图约束类型：{kind}"));
            }
            let value = object.get("value").filter(|value| !value.is_null()).map(|value| value.as_f64()
                .filter(|value| value.is_finite())
                .ok_or_else(|| "value 必须是有限数值或 null。".to_string())).transpose()?;
            let unit = object.get("unit").filter(|value| !value.is_null()).map(|value| value.as_str()
                .map(str::to_string).ok_or_else(|| "unit 必须是字符串或 null。".to_string())).transpose()?;
            let dimensional = matches!(kind.as_str(), "distance"|"radius"|"diameter"|"angle");
            if dimensional != value.is_some() || dimensional != unit.is_some() {
                return Err("Distance/Radius/Diameter/Angle 必须同时提供 value 和 unit；其他约束不得提供。".into());
            }
            if let Some(unit) = &unit {
                let valid = if kind == "angle" { matches!(unit.as_str(), "deg"|"rad") }
                    else { matches!(unit.as_str(), "mm"|"cm"|"m") };
                if !valid { return Err(format!("约束类型 {kind} 不允许单位 {unit}。")); }
            }
            if matches!(kind.as_str(), "distance"|"radius"|"diameter")
                && value.is_some_and(|value| value <= 0.0) {
                return Err(format!("{kind} 约束值必须大于零。"));
            }
            Ok(NativeAgentToolRequest::ProposeSketchConstraint {
                feature_id, constraint_id, kind, entities, value, unit
            })
        }
        "propose_sketch_geometry" => {
            if object.len() != 2 || !object.contains_key("feature_id") || !object.contains_key("entities") {
                return Err("草图几何工具只接受 feature_id 和 entities。".into());
            }
            let feature_id = object["feature_id"].as_str()
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| "feature_id 必须是非空字符串。".to_string())?.to_string();
            let items = object["entities"].as_array()
                .ok_or_else(|| "entities 必须是数组。".to_string())?;
            if items.is_empty() || items.len() > 128 {
                return Err("entities 必须包含 1 到 128 项。".into());
            }
            let mut entities = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                let entry = item.as_object().ok_or_else(|| format!("entities[{index}] 必须是 object。"))?;
                let fields = ["id","kind","point","start","end","center","radius","start_angle","end_angle"];
                if entry.len() != fields.len() || fields.iter().any(|key| !entry.contains_key(*key)) {
                    return Err(format!("entities[{index}] 必须且只能包含 id/kind/point/start/end/center/radius/start_angle/end_angle。"));
                }
                let id = entry["id"].as_str().filter(|v| !v.trim().is_empty())
                    .ok_or_else(|| format!("entities[{index}].id 必须是非空字符串。"))?.to_string();
                let kind = entry["kind"].as_str().ok_or_else(|| format!("entities[{index}].kind 必须是字符串。"))?;
                let point = |key: &str| -> Result<Option<[f64;2]>, String> {
                    if entry[key].is_null() { return Ok(None); }
                    let values = entry[key].as_array().ok_or_else(|| format!("{key} 必须是二元坐标或 null。"))?;
                    if values.len()!=2 { return Err(format!("{key} 必须是二元坐标。")); }
                    let x=values[0].as_f64().filter(|v|v.is_finite()).ok_or_else(||format!("{key}[0] 必须是有限数值。"))?;
                    let y=values[1].as_f64().filter(|v|v.is_finite()).ok_or_else(||format!("{key}[1] 必须是有限数值。"))?;
                    Ok(Some([x,y]))
                };
                let scalar = |key: &str| -> Result<Option<f64>, String> {
                    if entry[key].is_null() { return Ok(None); }
                    entry[key].as_f64().filter(|v|v.is_finite()).map(Some)
                        .ok_or_else(||format!("{key} 必须是有限数值或 null。"))
                };
                let p=point("point")?; let start=point("start")?; let end=point("end")?; let center=point("center")?;
                let radius=scalar("radius")?; let start_angle=scalar("start_angle")?; let end_angle=scalar("end_angle")?;
                let geometry = match kind {
                    "point" if p.is_some() && start.is_none() && end.is_none() && center.is_none() && radius.is_none() && start_angle.is_none() && end_angle.is_none() =>
                        crate::cad::SketchEntityGeometry::Point { position:p.unwrap() },
                    "line" if p.is_none() && start.is_some() && end.is_some() && start != end && center.is_none() && radius.is_none() && start_angle.is_none() && end_angle.is_none() =>
                        crate::cad::SketchEntityGeometry::Line { start:start.unwrap(), end:end.unwrap() },
                    "circle" if p.is_none() && start.is_none() && end.is_none() && center.is_some() && radius.is_some_and(|v|v>0.0) && start_angle.is_none() && end_angle.is_none() =>
                        crate::cad::SketchEntityGeometry::Circle { center:center.unwrap(), radius:crate::cad::ParameterValue::Scalar { value:radius.unwrap(), unit:crate::cad::ParameterUnit::Millimeter } },
                    "arc" if p.is_none() && start.is_none() && end.is_none() && center.is_some() && radius.is_some_and(|v|v>0.0) && start_angle.is_some() && end_angle.is_some_and(|end| (end-start_angle.unwrap()).abs() > f64::EPSILON) =>
                        crate::cad::SketchEntityGeometry::Arc { center:center.unwrap(), radius:crate::cad::ParameterValue::Scalar { value:radius.unwrap(), unit:crate::cad::ParameterUnit::Millimeter }, start_angle:start_angle.unwrap(), end_angle:end_angle.unwrap() },
                    _ => return Err(format!("entities[{index}] 的 kind 与几何字段不匹配，或半径/角度无效。")),
                };
                entities.push(crate::cad::SketchEntity { id, geometry });
            }
            Ok(NativeAgentToolRequest::ProposeSketchGeometry { feature_id, entities })
        }
        "propose_create_sketch" => {
            if object.len() != 5 || !["body_id","feature_id","name","plane","entities"].iter().all(|key| object.contains_key(*key)) {
                return Err("新建 Sketch 工具只接受 body_id、feature_id、name、plane、entities。".into());
            }
            let read = |key: &str| -> Result<String, String> {
                object[key].as_str().filter(|v| !v.trim().is_empty())
                    .map(str::to_string).ok_or_else(|| format!("{key} 必须是非空字符串。"))
            };
            let body_id=read("body_id")?; let feature_id=read("feature_id")?;
            let name=read("name")?; let plane=read("plane")?;
            let valid_global = matches!(plane.as_str(), "global_xy"|"global_yz"|"global_zx");
            let valid_datum = plane.strip_prefix("datum:").is_some_and(|id| {
                !id.is_empty() && id.len() <= 128
                    && id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
            });
            if !valid_global && !valid_datum {
                return Err("plane 必须是 global_xy/global_yz/global_zx，或 datum:<inspect 返回的 Datum Plane ID>。".into());
            }
            let delegated = serde_json::json!({
                "feature_id": feature_id,
                "entities": object["entities"]
            }).to_string();
            let entities = match parse_native_agent_tool_call("propose_sketch_geometry", &delegated)? {
                NativeAgentToolRequest::ProposeSketchGeometry { entities, .. } => entities,
                _ => unreachable!("delegated sketch geometry parser returns its typed request"),
            };
            Ok(NativeAgentToolRequest::ProposeCreateSketch { body_id, feature_id, name, plane, entities })
        }
        "propose_sketch_solid_feature" => {
            let fields = ["body_id","sketch_feature_id","operation","value","symmetric","axis_origin","axis_direction","local_axis_origin","local_axis_direction","pocket_extent"];
            if object.len() != fields.len() || fields.iter().any(|key| !object.contains_key(*key)) {
                return Err("Sketch 实体特征工具字段不完整或包含未知字段。".into());
            }
            let string = |key: &str| object[key].as_str().filter(|v| !v.trim().is_empty())
                .map(str::to_string).ok_or_else(|| format!("{key} 必须是非空字符串。"));
            let body_id = string("body_id")?;
            let sketch_feature_id = string("sketch_feature_id")?;
            let operation = string("operation")?;
            if !matches!(operation.as_str(), "extrude"|"revolve"|"pocket"|"hole"|"counterbore"|"countersink") { return Err("operation 仅支持 extrude/revolve/pocket/hole/counterbore/countersink。".into()); }
            let value = object["value"].as_f64().filter(|v| v.is_finite() && *v > 0.0)
                .ok_or_else(|| "value 必须是有限正数。".to_string())?;
            let symmetric = object["symmetric"].as_bool().ok_or("symmetric 必须是布尔值。")?;
            let vector = |key: &str, n: usize| -> Result<Option<Vec<f64>>, String> {
                if object[key].is_null() { return Ok(None); }
                let values = object[key].as_array().ok_or_else(|| format!("{key} 必须是数组或 null。"))?;
                if values.len() != n { return Err(format!("{key} 必须包含 {n} 个数值。")); }
                values.iter().map(|v| v.as_f64().filter(|x| x.is_finite()).ok_or_else(|| format!("{key} 包含无效数值。"))).collect::<Result<Vec<_>,_>>().map(Some)
            };
            let origin = vector("axis_origin",3)?;
            let direction = vector("axis_direction",3)?;
            let local_origin = vector("local_axis_origin",2)?;
            let local_direction = vector("local_axis_direction",2)?;
            let axis = match (origin,direction,local_origin,local_direction) {
                (None,None,None,None) => None,
                (Some(o),Some(d),Some(lo),Some(ld)) => Some(crate::cad::AxisReference {
                    origin:[o[0],o[1],o[2]], direction:[d[0],d[1],d[2]],
                    sketch_local:Some(crate::cad::SketchLocalAxis { origin:[lo[0],lo[1]], direction:[ld[0],ld[1]] })
                }),
                _ => return Err("Revolve 轴必须同时提供世界轴和草图局部轴；其他操作不得提供轴。".into()),
            };
            let pocket_extent = match object["pocket_extent"].as_str() {
                None if object["pocket_extent"].is_null() => None,
                Some("blind") => Some(crate::cad::PocketExtent::Blind),
                Some("through_all") => Some(crate::cad::PocketExtent::ThroughAll),
                _ => return Err("pocket_extent 仅支持 blind/through_all/null。".into()),
            };
            match operation.as_str() {
                "revolve" if axis.is_none() => return Err("Revolve 必须提供轴。".into()),
                "extrude"|"revolve" if pocket_extent.is_some() => return Err("Extrude/Revolve 不接受 pocket_extent。".into()),
                "pocket" if axis.is_some() || pocket_extent.is_none() || symmetric => return Err("Pocket 不接受轴/symmetric，且必须提供 pocket_extent。".into()),
                "counterbore" if axis.is_some() || pocket_extent.is_some() || symmetric => return Err("Counterbore 不接受轴/symmetric/pocket_extent。".into()),
                "countersink" if axis.is_some() || pocket_extent.is_some() || symmetric => return Err("Countersink 不接受轴/symmetric/pocket_extent。".into()),
                "hole" if axis.is_some() || symmetric => return Err("Hole 不接受 axis 或 symmetric。".into()),
                "extrude"|"revolve" if symmetric && operation == "revolve" => return Err("Revolve 不接受 symmetric。".into()),
                _ => {}
            }
            Ok(NativeAgentToolRequest::ProposeSketchSolidFeature { body_id, sketch_feature_id, operation, value, symmetric, axis, pocket_extent })
        }
        "propose_topology_modifier" => {
            let fields = ["body_id","source_feature_id","operation","references","value_mm"];
            if object.len() != fields.len() || fields.iter().any(|key| !object.contains_key(*key)) {
                return Err("拓扑修改工具字段不完整或包含未知字段。".into());
            }
            let string = |key: &str| object[key].as_str().filter(|value| !value.trim().is_empty())
                .map(str::to_string).ok_or_else(|| format!("{key} 必须是非空字符串。"));
            let body_id = string("body_id")?;
            let source_feature_id = string("source_feature_id")?;
            let operation = string("operation")?;
            if !matches!(operation.as_str(), "fillet" | "chamfer" | "shell") {
                return Err("operation 仅支持 fillet/chamfer/shell。".into());
            }
            let value_mm = object["value_mm"].as_f64()
                .filter(|value| value.is_finite() && *value > 0.0 && *value <= 1.0e6)
                .ok_or("value_mm 必须是有限正数且不超过 1,000,000。")?;
            let items = object["references"].as_array().ok_or("references 必须是数组。")?;
            if items.is_empty() || items.len() > 64 { return Err("references 必须包含 1 至 64 个 Token。".into()); }
            let kind = if operation == "shell" { crate::cad::TopologyReferenceKind::Face } else { crate::cad::TopologyReferenceKind::Edge };
            let mut references = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                let persistent_name = item.as_str().filter(|value| !value.trim().is_empty() && value.len() <= 8192)
                    .ok_or_else(|| format!("references[{index}] 必须是 1 至 8192 字节的非空 Token。"))?;
                references.push(crate::cad::TopologyReference {
                    source_feature: crate::cad::FeatureId::new(source_feature_id.clone()),
                    kind,
                    persistent_name: persistent_name.to_string(),
                });
            }
            Ok(NativeAgentToolRequest::ProposeTopologyModifier { body_id, source_feature_id, operation, references, value_mm })
        }
        "propose_native_modeling_plan" => {
            if object.len() != 1 || !object.contains_key("request_text") {
                return Err("原生建模计划工具只接受 request_text 字段。".into());
            }
            let request_text = object["request_text"].as_str()
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| "request_text 必须是非空字符串。".to_string())?;
            if request_text.len() > 12_000 {
                return Err("request_text 超过 12,000 字节限制。".into());
            }
            Ok(NativeAgentToolRequest::ProposeNativeModelingPlan {
                request_text: request_text.to_string()
            })
        }
        "propose_feature_parameter_batch" => {
            if object.len() != 1 || !object.contains_key("changes") {
                return Err("批量修改工具只接受 changes 字段。".into());
            }
            let items = object["changes"].as_array()
                .ok_or_else(|| "changes 必须是数组。".to_string())?;
            if items.is_empty() {
                return Err("changes 至少需要一项修改。".into());
            }
            let mut changes = Vec::with_capacity(items.len());
            for (index, item) in items.iter().enumerate() {
                let entry = item.as_object()
                    .ok_or_else(|| format!("changes[{}] 必须是 object。", index))?;
                if entry.len() != 3
                    || !entry.contains_key("feature_id")
                    || !entry.contains_key("field")
                    || !entry.contains_key("expression") {
                    return Err(format!("changes[{}] 只接受 feature_id、field、expression。", index));
                }
                let feature_id = entry["feature_id"].as_str()
                    .filter(|value| !value.trim().is_empty())
                    .ok_or_else(|| format!("changes[{}].feature_id 必须是非空字符串。", index))?;
                let field = entry["field"].as_str()
                    .ok_or_else(|| format!("changes[{}].field 必须是字符串。", index))?;
                if !matches!(field, "distance" | "angle" | "depth" | "diameter" | "spacing" | "radius" | "thickness") {
                    return Err(format!("changes[{}].field '{}' 不在允许列表中。", index, field));
                }
                let expression = entry["expression"].as_str()
                    .filter(|value| !value.trim().is_empty())
                    .ok_or_else(|| format!("changes[{}].expression 必须是非空字符串。", index))?;
                changes.push((feature_id.to_string(), field.to_string(), expression.to_string()));
            }
            Ok(NativeAgentToolRequest::ProposeFeatureParameterBatch { changes })
        }
        _ => Err(format!("未知原生 CAD Agent 工具：'{}'。", name)),
    }
}

pub fn dispatch_native_agent_tool(
    session: &NativeModelingSession,
    request: NativeAgentToolRequest,
) -> Result<NativeAgentToolResponse, String> {
    match request {
        NativeAgentToolRequest::InspectNativeModel => {
            let snapshot = NativeCadContextSnapshot::capture(session)?;
            let brief = NativeAgentBrief::from_snapshot(&snapshot);
            Ok(NativeAgentToolResponse::Context { brief, snapshot })
        }
        NativeAgentToolRequest::ProposeFeatureParameterBatch { changes } => {
            let snapshot = NativeCadContextSnapshot::capture(session)?;
            let proposal = NativeFeatureEditBatch::new(&snapshot, changes)?;
            Ok(NativeAgentToolResponse::FeatureBatchProposal(proposal))
        }
        NativeAgentToolRequest::ProposeSketchConstraint { feature_id, constraint_id, kind, entities, value, unit } => {
            use crate::cad::{ParameterUnit, ParameterValue, SketchConstraint, SketchConstraintKind};
            let kind = match kind.as_str() {
                "coincident" => SketchConstraintKind::Coincident,
                "horizontal" => SketchConstraintKind::Horizontal,
                "vertical" => SketchConstraintKind::Vertical,
                "distance" => SketchConstraintKind::Distance,
                "radius" => SketchConstraintKind::Radius,
                "diameter" => SketchConstraintKind::Diameter,
                "angle" => SketchConstraintKind::Angle,
                "parallel" => SketchConstraintKind::Parallel,
                "perpendicular" => SketchConstraintKind::Perpendicular,
                "equal" => SketchConstraintKind::Equal,
                "tangent" => SketchConstraintKind::Tangent,
                "concentric" => SketchConstraintKind::Concentric,
                "fixed" => SketchConstraintKind::Fixed,
                _ => return Err(format!("不支持的草图约束类型：{kind}")),
            };
            let value = match (value, unit.as_deref()) {
                (Some(value), Some("mm")) => Some(ParameterValue::Scalar { value, unit: ParameterUnit::Millimeter }),
                (Some(value), Some("cm")) => Some(ParameterValue::Scalar { value, unit: ParameterUnit::Centimeter }),
                (Some(value), Some("m")) => Some(ParameterValue::Scalar { value, unit: ParameterUnit::Meter }),
                (Some(value), Some("deg")) => Some(ParameterValue::Scalar { value, unit: ParameterUnit::Degree }),
                (Some(value), Some("rad")) => Some(ParameterValue::Scalar { value, unit: ParameterUnit::Radian }),
                (None, None) => None,
                _ => return Err("草图约束尺寸值与单位不匹配。".into()),
            };
            let proposal = NativeSketchConstraintProposal::new(
                session,
                feature_id,
                SketchConstraint { id: constraint_id, kind, entities, value },
            )?;
            Ok(NativeAgentToolResponse::SketchConstraintProposal(proposal))
        }
        NativeAgentToolRequest::ProposeCreateSketch { body_id, feature_id, name, plane, entities } => {
            let plane = match plane.as_str() {
                "global_xy" => crate::cad::SketchPlane::GlobalXy,
                "global_yz" => crate::cad::SketchPlane::GlobalYz,
                "global_zx" => crate::cad::SketchPlane::GlobalZx,
                value if value.starts_with("datum:") => {
                    let id = &value[6..];
                    session.document.resolved_datum_plane(id)?;
                    crate::cad::SketchPlane::Datum(id.to_string())
                }
                _ => return Err(format!("不支持的 Sketch 基准平面：{plane}")),
            };
            let sketch = crate::cad::SketchDefinition { plane, entities, constraints: Vec::new() };
            let proposal = NativeSketchCreationProposal::new(session, body_id, feature_id, name, sketch)?;
            Ok(NativeAgentToolResponse::SketchCreationProposal(proposal))
        }
        NativeAgentToolRequest::ProposeSketchGeometry { feature_id, entities } => {
            let proposal = NativeSketchGeometryProposal::new(session, feature_id, entities)?;
            Ok(NativeAgentToolResponse::SketchGeometryProposal(proposal))
        }
        NativeAgentToolRequest::ProposeSketchSolidFeature { body_id, sketch_feature_id, operation, value, symmetric, axis, pocket_extent } => {
            let proposal = super::NativeSketchSolidProposal::new(session, body_id, sketch_feature_id, operation, value, symmetric, axis, pocket_extent)?;
            Ok(NativeAgentToolResponse::SketchSolidFeatureProposal(proposal))
        }
        NativeAgentToolRequest::ProposeTopologyModifier { body_id, source_feature_id, operation, references, value_mm } => {
            let proposal = super::NativeTopologyModifierProposal::new(session, body_id, source_feature_id, operation, references, value_mm)?;
            Ok(NativeAgentToolResponse::TopologyModifierProposal(proposal))
        }
        NativeAgentToolRequest::ProposeNativeModelingPlan { request_text } => {
            let plan = super::plan_from_text_with_selection(&request_text, &[])
                .map_err(|error| format!("RAi 原生建模计划解析失败：{error}"))?;
            let graph = super::NativePlanGraph::from_request(&plan.request, &plan.selected_topology)
                .map_err(|error| format!("原生 Feature 依赖图校验失败：{error}"))?;
            Ok(NativeAgentToolResponse::ModelingPlanProposal { plan, graph })
        }
        NativeAgentToolRequest::ValidateNativeDocument => {
            Ok(NativeAgentToolResponse::Validation(validate_native_document(session)?))
        }
    }
}


/// Upper bound for one model response. Prevents unbounded tool-call fan-out.
pub const MAX_NATIVE_AGENT_TOOL_CALLS_PER_TURN: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeAgentToolCall {
    pub id: String,
    pub name: String,
    pub arguments_json: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeAgentRunStatus {
    Completed,
    AwaitingUserApproval,
    Rejected,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NativeAgentToolResult {
    pub call_id: String,
    pub tool_name: String,
    pub response: Result<NativeAgentToolResponse, String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NativeAgentRun {
    pub document_id: String,
    pub document_revision: u64,
    pub status: NativeAgentRunStatus,
    pub results: Vec<NativeAgentToolResult>,
    /// Calls after the approval barrier are returned untouched for later continuation.
    pub deferred_calls: Vec<NativeAgentToolCall>,
}

impl NativeAgentRun {
    /// Provider-neutral tool-result envelopes plus turn-control metadata.
    pub fn to_provider_json(&self) -> Result<String, String> {
        let results = self.results.iter().map(|result| {
            let output = match &result.response {
                Ok(response) => {
                    let raw = response.to_provider_json()?;
                    serde_json::from_str::<serde_json::Value>(&raw)
                        .map_err(|error| format!("工具结果 JSON 无法解析：{error}"))?
                }
                Err(error) => serde_json::json!({ "error": error }),
            };
            Ok(serde_json::json!({
                "tool_call_id": result.call_id,
                "name": result.tool_name,
                "output": output,
            }))
        }).collect::<Result<Vec<_>, String>>()?;
        let deferred = self.deferred_calls.iter().map(|call| serde_json::json!({
            "id": call.id, "name": call.name, "arguments": call.arguments_json
        })).collect::<Vec<_>>();
        serde_json::to_string(&serde_json::json!({
            "document_id": self.document_id,
            "document_revision": self.document_revision,
            "status": format!("{:?}", self.status),
            "results": results,
            "deferred_calls": deferred,
            "approval_required": self.status == NativeAgentRunStatus::AwaitingUserApproval,
        })).map_err(|error| format!("Agent 回合结果 JSON 序列化失败：{error}"))
    }
}

/// Execute a bounded set of provider tool calls against one immutable document
/// revision. Read/validation tools can run in sequence; the first edit proposal
/// creates an approval barrier and defers all remaining calls.
pub fn execute_native_agent_turn(
    session: &NativeModelingSession,
    calls: Vec<NativeAgentToolCall>,
) -> Result<NativeAgentRun, String> {
    if calls.len() > MAX_NATIVE_AGENT_TOOL_CALLS_PER_TURN {
        return Err(format!(
            "单轮最多允许 {} 次原生 CAD 工具调用，收到 {} 次。",
            MAX_NATIVE_AGENT_TOOL_CALLS_PER_TURN, calls.len()
        ));
    }
    let document_id = session.document.id.clone();
    let document_revision = session.document.revision;
    let mut results = Vec::new();
    let mut deferred_calls = Vec::new();
    let mut status = NativeAgentRunStatus::Completed;
    let mut seen_call_ids = std::collections::BTreeSet::new();

    let mut calls = calls.into_iter();
    while let Some(call) = calls.next() {
        if call.id.trim().is_empty() {
            results.push(NativeAgentToolResult {
                call_id: call.id,
                tool_name: call.name,
                response: Err("工具调用 ID 不能为空。".into()),
            });
            continue;
        }
        if !seen_call_ids.insert(call.id.clone()) {
            results.push(NativeAgentToolResult {
                call_id: call.id,
                tool_name: call.name,
                response: Err("同一模型回合内的工具调用 ID 必须唯一。".into()),
            });
            continue;
        }
        let request = match parse_native_agent_tool_call(&call.name, &call.arguments_json) {
            Ok(request) => request,
            Err(error) => {
                results.push(NativeAgentToolResult {
                    call_id: call.id,
                    tool_name: call.name,
                    response: Err(error),
                });
                continue;
            }
        };
        let response = dispatch_native_agent_tool(session, request);
        let requires_approval = matches!(
            response,
            Ok(NativeAgentToolResponse::FeatureBatchProposal(_)
                | NativeAgentToolResponse::SketchConstraintProposal(_)
                | NativeAgentToolResponse::SketchGeometryProposal(_)
                | NativeAgentToolResponse::SketchCreationProposal(_)
                | NativeAgentToolResponse::SketchSolidFeatureProposal(_)
                | NativeAgentToolResponse::TopologyModifierProposal(_)
                | NativeAgentToolResponse::ModelingPlanProposal { .. })
        );
        results.push(NativeAgentToolResult {
            call_id: call.id,
            tool_name: call.name,
            response,
        });
        if requires_approval {
            status = NativeAgentRunStatus::AwaitingUserApproval;
            deferred_calls = calls.collect();
            break;
        }
    }

    Ok(NativeAgentRun {
        document_id,
        document_revision,
        status,
        results,
        deferred_calls,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_catalog_is_closed_and_schemas_reject_unknown_fields() {
        assert_eq!(NATIVE_AGENT_TOOL_NAMES.len(), 9);
        for name in NATIVE_AGENT_TOOL_NAMES {
            assert!(native_agent_tool_schema(name).is_some());
        }
        assert!(native_agent_tool_schema("run_shell").is_none());
        let empty_schema: serde_json::Value = serde_json::from_str(
            native_agent_tool_schema("inspect_native_model").unwrap()
        ).unwrap();
        assert_eq!(empty_schema["required"], serde_json::json!([]));
        let plan_schema: serde_json::Value = serde_json::from_str(
            native_agent_tool_schema("propose_native_modeling_plan").unwrap()
        ).unwrap();
        assert_eq!(plan_schema["required"], serde_json::json!(["request_text"]));
        assert_eq!(plan_schema["additionalProperties"], false);
        let geometry_schema: serde_json::Value = serde_json::from_str(
            native_agent_tool_schema("propose_sketch_geometry").unwrap()
        ).unwrap();
        assert_eq!(geometry_schema["additionalProperties"], false);
        assert_eq!(geometry_schema["required"], serde_json::json!(["feature_id","entities"]));
        assert_eq!(geometry_schema["properties"]["entities"]["maxItems"], 128);
        let sketch_schema: serde_json::Value = serde_json::from_str(
            native_agent_tool_schema("propose_sketch_constraint").unwrap()
        ).unwrap();
        assert_eq!(sketch_schema["additionalProperties"], false);
        assert_eq!(sketch_schema["required"], serde_json::json!(["feature_id","constraint_id","kind","entities","value","unit"]));
        let schema: serde_json::Value = serde_json::from_str(
            native_agent_tool_schema("propose_feature_parameter_batch").unwrap()
        ).unwrap();
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["properties"]["changes"]["items"]["additionalProperties"], false);
    }

    #[test]
    fn untrusted_tool_json_is_strictly_parsed() {
        let request = parse_native_agent_tool_call(
            "propose_feature_parameter_batch",
            r#"{"changes":[{"feature_id":"extrude","field":"distance","expression":"40 mm"}]}"#,
        ).unwrap();
        assert!(matches!(request, NativeAgentToolRequest::ProposeFeatureParameterBatch { .. }));
        assert!(parse_native_agent_tool_call("inspect_native_model", r#"{"unexpected":true}"#).is_err());
        assert!(parse_native_agent_tool_call(
            "propose_feature_parameter_batch",
            r#"{"changes":[{"feature_id":"x","field":"delete","expression":"1"}]}"#,
        ).is_err());
        assert!(parse_native_agent_tool_call("execute_code", "{}").is_err());
    }

    #[test]
    fn sketch_constraint_tool_parses_typed_and_dimensional_constraints() {
        let dimensional = parse_native_agent_tool_call(
            "propose_sketch_constraint",
            r#"{"feature_id":"sketch-1","constraint_id":"width-1","kind":"distance","entities":["line-1","line-2"],"value":25.0,"unit":"mm"}"#,
        ).unwrap();
        assert!(matches!(dimensional, NativeAgentToolRequest::ProposeSketchConstraint {
            kind, value: Some(25.0), unit: Some(ref unit), ..
        } if kind == "distance" && unit == "mm"));
        let geometric = parse_native_agent_tool_call(
            "propose_sketch_constraint",
            r#"{"feature_id":"sketch-1","constraint_id":"horizontal-1","kind":"horizontal","entities":["line-1"],"value":null,"unit":null}"#,
        ).unwrap();
        assert!(matches!(geometric, NativeAgentToolRequest::ProposeSketchConstraint {
            kind, value: None, unit: None, ..
        } if kind == "horizontal"));
    }

    #[test]
    fn sketch_constraint_tool_rejects_invalid_units_and_extra_fields() {
        assert!(parse_native_agent_tool_call(
            "propose_sketch_constraint",
            r#"{"feature_id":"s","constraint_id":"c","kind":"angle","entities":["a","b"],"value":90.0,"unit":"mm"}"#,
        ).is_err());
        assert!(parse_native_agent_tool_call(
            "propose_sketch_constraint",
            r#"{"feature_id":"s","constraint_id":"c","kind":"horizontal","entities":["a"],"value":null,"unit":null,"force":true}"#,
        ).is_err());
        assert!(parse_native_agent_tool_call(
            "propose_sketch_constraint",
            r#"{"feature_id":"s","constraint_id":"c","kind":"radius","entities":["circle"],"value":-2.0,"unit":"mm"}"#,
        ).is_err());
    }


    #[test]
    fn sketch_solid_feature_tool_parses_extrude_revolve_and_pocket_contracts() {
        let extrude = parse_native_agent_tool_call(
            "propose_sketch_solid_feature",
            r#"{"body_id":"body-1","sketch_feature_id":"sketch-1","operation":"extrude","value":25.0,"symmetric":false,"axis_origin":null,"axis_direction":null,"local_axis_origin":null,"local_axis_direction":null,"pocket_extent":null}"#,
        ).unwrap();
        assert!(matches!(extrude, NativeAgentToolRequest::ProposeSketchSolidFeature {
            operation, value: 25.0, axis: None, pocket_extent: None, ..
        } if operation == "extrude"));

        let revolve = parse_native_agent_tool_call(
            "propose_sketch_solid_feature",
            r#"{"body_id":"body-1","sketch_feature_id":"sketch-1","operation":"revolve","value":180.0,"symmetric":false,"axis_origin":[0.0,0.0,0.0],"axis_direction":[0.0,1.0,0.0],"local_axis_origin":[0.0,0.0],"local_axis_direction":[0.0,1.0],"pocket_extent":null}"#,
        ).unwrap();
        assert!(matches!(revolve, NativeAgentToolRequest::ProposeSketchSolidFeature {
            operation, value: 180.0, axis: Some(_), ..
        } if operation == "revolve"));

        let pocket = parse_native_agent_tool_call(
            "propose_sketch_solid_feature",
            r#"{"body_id":"body-1","sketch_feature_id":"sketch-1","operation":"pocket","value":8.0,"symmetric":false,"axis_origin":null,"axis_direction":null,"local_axis_origin":null,"local_axis_direction":null,"pocket_extent":"through_all"}"#,
        ).unwrap();
        assert!(matches!(pocket, NativeAgentToolRequest::ProposeSketchSolidFeature {
            operation, pocket_extent: Some(crate::cad::PocketExtent::ThroughAll), ..
        } if operation == "pocket"));
    }

    #[test]
    fn sketch_solid_feature_tool_rejects_incomplete_axis_and_unknown_fields() {
        assert!(parse_native_agent_tool_call(
            "propose_sketch_solid_feature",
            r#"{"body_id":"b","sketch_feature_id":"s","operation":"revolve","value":90.0,"symmetric":false,"axis_origin":[0.0,0.0,0.0],"axis_direction":null,"local_axis_origin":[0.0,0.0],"local_axis_direction":[0.0,1.0],"pocket_extent":null}"#,
        ).is_err());
        assert!(parse_native_agent_tool_call(
            "propose_sketch_solid_feature",
            r#"{"body_id":"b","sketch_feature_id":"s","operation":"extrude","value":10.0,"symmetric":false,"axis_origin":null,"axis_direction":null,"local_axis_origin":null,"local_axis_direction":null,"pocket_extent":null,"force":true}"#,
        ).is_err());
    }

    #[test]
    fn create_sketch_tool_reuses_strict_geometry_parser_and_checks_plane() {
        let request = parse_native_agent_tool_call(
            "propose_create_sketch",
            r#"{"body_id":"body-1","feature_id":"sketch-1","name":"Profile","plane":"global_xy","entities":[{"id":"p1","kind":"point","point":[0.0,0.0],"start":null,"end":null,"center":null,"radius":null,"start_angle":null,"end_angle":null}]}"#,
        ).unwrap();
        assert!(matches!(request, NativeAgentToolRequest::ProposeCreateSketch {
            body_id, feature_id, plane, entities, ..
        } if body_id == "body-1" && feature_id == "sketch-1" && plane == "global_xy" && entities.len() == 1));
        assert!(parse_native_agent_tool_call(
            "propose_create_sketch",
            r#"{"body_id":"body-1","feature_id":"sketch-1","name":"Profile","plane":"freeform","entities":[]}"#,
        ).is_err());
    }

    #[test]
    fn sketch_geometry_tool_parses_point_line_circle_and_arc_batches() {
        let request = parse_native_agent_tool_call(
            "propose_sketch_geometry",
            r#"{"feature_id":"sketch-1","entities":[
                {"id":"p1","kind":"point","point":[0.0,0.0],"start":null,"end":null,"center":null,"radius":null,"start_angle":null,"end_angle":null},
                {"id":"l1","kind":"line","point":null,"start":[0.0,0.0],"end":[40.0,0.0],"center":null,"radius":null,"start_angle":null,"end_angle":null},
                {"id":"c1","kind":"circle","point":null,"start":null,"end":null,"center":[20.0,20.0],"radius":5.0,"start_angle":null,"end_angle":null},
                {"id":"a1","kind":"arc","point":null,"start":null,"end":null,"center":[40.0,20.0],"radius":8.0,"start_angle":0.0,"end_angle":1.57}
            ]}"#,
        ).unwrap();
        match request {
            NativeAgentToolRequest::ProposeSketchGeometry { feature_id, entities } => {
                assert_eq!(feature_id, "sketch-1");
                assert_eq!(entities.len(), 4);
            }
            other => panic!("unexpected request: {other:?}"),
        }
    }

    #[test]
    fn sketch_geometry_tool_rejects_malformed_geometry_and_unknown_fields() {
        assert!(parse_native_agent_tool_call(
            "propose_sketch_geometry",
            r#"{"feature_id":"s","entities":[{"id":"c","kind":"circle","point":null,"start":null,"end":null,"center":[0.0,0.0],"radius":-1.0,"start_angle":null,"end_angle":null}]}"#,
        ).is_err());
        assert!(parse_native_agent_tool_call(
            "propose_sketch_geometry",
            r#"{"feature_id":"s","entities":[{"id":"l","kind":"line","point":null,"start":[0.0,0.0],"end":[0.0,0.0],"center":null,"radius":null,"start_angle":null,"end_angle":null}]}"#,
        ).is_err());
        assert!(parse_native_agent_tool_call(
            "propose_sketch_geometry",
            r#"{"feature_id":"s","entities":[{"id":"p","kind":"point","point":[0.0,0.0],"start":null,"end":null,"center":null,"radius":null,"start_angle":null,"end_angle":null,"code":"bad"}]}"#,
        ).is_err());
    }

    #[test]
    fn parses_native_modeling_plan_request_text() {
        let request = parse_native_agent_tool_call(
            "propose_native_modeling_plan",
            r#"{"request_text":"长方体 宽=80mm 高=60mm 深=20mm"}"#
        ).unwrap();
        assert_eq!(
            request,
            NativeAgentToolRequest::ProposeNativeModelingPlan {
                request_text: "长方体 宽=80mm 高=60mm 深=20mm".into()
            }
        );
    }

    #[test]
    fn rejects_extra_fields_and_oversized_native_modeling_plan() {
        assert!(parse_native_agent_tool_call(
            "propose_native_modeling_plan",
            r#"{"request_text":"长方体 宽=80mm 高=60mm 深=20mm","units":"mm"}"#
        ).is_err());
        let request = format!(r#"{{"request_text":"{}"}}"#, "x".repeat(12_001));
        assert!(parse_native_agent_tool_call("propose_native_modeling_plan", &request).is_err());
    }

    #[test]
    fn run_result_is_provider_serializable_and_reports_approval_barrier() {
        let run = NativeAgentRun {
            document_id: "doc".into(),
            document_revision: 3,
            status: NativeAgentRunStatus::AwaitingUserApproval,
            results: vec![],
            deferred_calls: vec![NativeAgentToolCall {
                id: "next".into(), name: "validate_native_document".into(),
                arguments_json: "{}".into(),
            }],
        };
        let json: serde_json::Value = serde_json::from_str(&run.to_provider_json().unwrap()).unwrap();
        assert_eq!(json["approval_required"], true);
        assert_eq!(json["deferred_calls"][0]["id"], "next");
        assert_eq!(json["document_revision"], 3);
    }

    #[test]
    fn native_modeling_plan_dispatch_returns_validated_plan_without_mutating_document() {
        let session = NativeModelingSession::new();
        let revision = session.document.revision;
        let response = dispatch_native_agent_tool(
            &session,
            NativeAgentToolRequest::ProposeNativeModelingPlan {
                request_text: "长方体 宽=80mm 高=60mm 深=20mm".into(),
            },
        ).unwrap();
        match response {
            NativeAgentToolResponse::ModelingPlanProposal { plan, graph } => {
                assert_eq!(plan.request.source_text, "长方体 宽=80mm 高=60mm 深=20mm");
                assert_eq!(graph.nodes.len(), 2);
                let json: serde_json::Value = serde_json::from_str(
                    &NativeAgentToolResponse::ModelingPlanProposal { plan, graph }
                        .to_provider_json().unwrap()
                ).unwrap();
                assert_eq!(json["requires_native_preview"], true);
                assert_eq!(json["applied"], false);
            }
            other => panic!("unexpected response: {other:?}"),
        }
        assert_eq!(session.document.revision, revision);
    }

    #[test]
    fn native_modeling_plan_stops_agent_turn_at_user_approval_barrier() {
        let session = NativeModelingSession::new();
        let revision = session.document.revision;
        let run = execute_native_agent_turn(
            &session,
            vec![NativeAgentToolCall {
                id: "plan-1".into(),
                name: "propose_native_modeling_plan".into(),
                arguments_json: r#"{"request_text":"长方体 宽=80mm 高=60mm 深=20mm"}"#.into(),
            }],
        ).unwrap();
        assert_eq!(run.status, NativeAgentRunStatus::AwaitingUserApproval);
        assert_eq!(session.document.revision, revision);
        assert!(matches!(
            run.results.first().map(|result| &result.response),
            Some(Ok(NativeAgentToolResponse::ModelingPlanProposal { .. }))
        ));
        let json: serde_json::Value = serde_json::from_str(&run.to_provider_json().unwrap()).unwrap();
        assert_eq!(json["approval_required"], true);
    }

    #[test]
    fn agent_turn_enforces_tool_call_budget_before_dispatch() {
        let session = NativeModelingSession::new();
        let calls = (0..=MAX_NATIVE_AGENT_TOOL_CALLS_PER_TURN).map(|index| {
            NativeAgentToolCall {
                id: format!("call-{index}"),
                name: "inspect_native_model".into(),
                arguments_json: "{}".into(),
            }
        }).collect();
        assert!(execute_native_agent_turn(&session, calls).is_err());
    }

    #[test]
    fn tool_requests_are_explicit_and_closed() {
        let request = NativeAgentToolRequest::ProposeFeatureParameterBatch {
            changes: vec![("extrude".into(), "distance".into(), "40 mm".into())],
        };
        assert!(matches!(request, NativeAgentToolRequest::ProposeFeatureParameterBatch { .. }));
    }

    #[test]
    fn sketch_solid_feature_dispatch_is_inert_and_returns_approval_proposal() {
        let mut session = NativeModelingSession::new();
        let body = session.create_body("dispatch-body", "Dispatch Body").unwrap();
        let sketch_id = crate::cad::FeatureId::new("dispatch-sketch");
        let sketch = crate::cad::parse_profile_text(
            "L,0,0,20,0\nL,20,0,20,10\nL,20,10,0,10\nL,0,10,0,0"
        ).unwrap();
        session.create_sketch_on_body(&body, sketch_id.clone(), "Profile", sketch).unwrap();
        let revision = session.document.revision;
        let response = dispatch_native_agent_tool(
            &session,
            NativeAgentToolRequest::ProposeSketchSolidFeature {
                body_id: body.0.clone(),
                sketch_feature_id: sketch_id.0.clone(),
                operation: "extrude".into(),
                value: 15.0,
                symmetric: false,
                axis: None,
                pocket_extent: None,
            },
        ).unwrap();
        match response {
            NativeAgentToolResponse::SketchSolidFeatureProposal(proposal) => {
                assert!(!proposal.is_approved());
                let json: serde_json::Value = serde_json::from_str(
                    &NativeAgentToolResponse::SketchSolidFeatureProposal(proposal)
                        .to_provider_json().unwrap()
                ).unwrap();
                assert_eq!(json["requires_user_approval"], true);
                assert_eq!(json["applied"], false);
            }
            other => panic!("unexpected response: {other:?}"),
        }
        assert_eq!(session.document.revision, revision);
        assert!(session.document.bodies[&body].tip.is_none());
    }

    #[test]
    fn sketch_solid_feature_stops_agent_turn_before_later_mutations() {
        let mut session = NativeModelingSession::new();
        let body = session.create_body("barrier-body", "Barrier Body").unwrap();
        let sketch_id = crate::cad::FeatureId::new("barrier-sketch");
        let sketch = crate::cad::parse_profile_text(
            "L,0,0,20,0\nL,20,0,20,10\nL,20,10,0,10\nL,0,10,0,0"
        ).unwrap();
        session.create_sketch_on_body(&body, sketch_id.clone(), "Profile", sketch).unwrap();
        let revision = session.document.revision;
        let arguments = serde_json::json!({
            "body_id": body.0,
            "sketch_feature_id": sketch_id.0,
            "operation": "extrude",
            "value": 15.0,
            "symmetric": false,
            "axis_origin": null,
            "axis_direction": null,
            "local_axis_origin": null,
            "local_axis_direction": null,
            "pocket_extent": null
        }).to_string();
        let run = execute_native_agent_turn(
            &session,
            vec![
                NativeAgentToolCall {
                    id: "solid-1".into(),
                    name: "propose_sketch_solid_feature".into(),
                    arguments_json: arguments,
                },
                NativeAgentToolCall {
                    id: "inspect-after".into(),
                    name: "inspect_native_model".into(),
                    arguments_json: "{}".into(),
                },
            ],
        ).unwrap();
        assert_eq!(run.status, NativeAgentRunStatus::AwaitingUserApproval);
        assert_eq!(run.results.len(), 1);
        assert_eq!(run.deferred_calls.len(), 1);
        assert_eq!(run.deferred_calls[0].id, "inspect-after");
        assert_eq!(session.document.revision, revision);
        assert!(session.document.bodies[&body].tip.is_none());
    }


    #[test]
    fn create_sketch_tool_accepts_existing_datum_plane_reference() {
        let mut session = NativeModelingSession::new();
        let body = session.create_body("agent-datum-body", "Agent Datum Body").unwrap();
        session.create_datum_plane(crate::cad::DatumPlane {
            id: "agent-offset-plane".into(),
            name: "Agent Offset Plane".into(),
            origin: [0.0, 0.0, 40.0],
            u_axis: [1.0, 0.0, 0.0],
            v_axis: [0.0, 1.0, 0.0],
        }).unwrap();
        let arguments = serde_json::json!({
            "body_id": body.0,
            "feature_id": "agent-datum-sketch",
            "name": "Datum Profile",
            "plane": "datum:agent-offset-plane",
            "entities": [{
                "id": "origin",
                "kind": "point",
                "point": [0.0, 0.0],
                "start": null,
                "end": null,
                "center": null,
                "radius": null,
                "start_angle": null,
                "end_angle": null
            }]
        }).to_string();
        let request = parse_native_agent_tool_call("propose_create_sketch", &arguments).unwrap();
        let response = dispatch_native_agent_tool(&session, request).unwrap();
        match response {
            NativeAgentToolResponse::SketchCreationProposal(proposal) => {
                assert!(!proposal.is_approved());
                assert!(matches!(&proposal.sketch.plane,
                    crate::cad::SketchPlane::Datum(id) if id == "agent-offset-plane"));
            }
            other => panic!("unexpected response: {other:?}"),
        }
    }

    #[test]
    fn topology_modifier_parser_assigns_face_tokens_only_to_shell() {
        let face = parse_native_agent_tool_call("propose_topology_modifier", &serde_json::json!({
            "body_id": "body-1",
            "source_feature_id": "tip-1",
            "operation": "shell",
            "references": ["face:v2:opaque"],
            "value_mm": 1.5
        }).to_string()).unwrap();
        match face {
            NativeAgentToolRequest::ProposeTopologyModifier { operation, references, .. } => {
                assert_eq!(operation, "shell");
                assert_eq!(references.len(), 1);
                assert_eq!(references[0].kind, crate::cad::TopologyReferenceKind::Face);
                assert_eq!(references[0].source_feature.0, "tip-1");
            }
            other => panic!("unexpected request: {other:?}"),
        }
        let edge = parse_native_agent_tool_call("propose_topology_modifier", &serde_json::json!({
            "body_id": "body-1",
            "source_feature_id": "tip-1",
            "operation": "chamfer",
            "references": ["edge:v2:opaque"],
            "value_mm": 0.8
        }).to_string()).unwrap();
        assert!(matches!(edge,
            NativeAgentToolRequest::ProposeTopologyModifier { references, .. }
                if references[0].kind == crate::cad::TopologyReferenceKind::Edge));
    }

    #[test]
    fn topology_modifier_tool_parses_persistent_edge_tokens_and_enforces_approval_barrier() {
        let mut session = NativeModelingSession::new();
        let body = session.create_body("topology-tool-body", "Topology Tool Body").unwrap();
        let sketch_id = crate::cad::FeatureId::new("topology-tool-sketch");
        let sketch = crate::cad::parse_profile_text(
            "L,0,0,20,0\nL,20,0,20,10\nL,20,10,0,10\nL,0,10,0,0"
        ).unwrap();
        session.create_sketch_on_body(&body, sketch_id.clone(), "Profile", sketch).unwrap();
        session.create_extrude_from_sketch_feature(&body, &sketch_id, 12.0, false).unwrap();
        let source = session.document.bodies[&body].tip.clone().unwrap();
        let solid = session.current_body_solid(&body).unwrap();
        let reference = crate::cad::capture_edge_reference(source.clone(), solid.iter_edge().next().unwrap()).unwrap();
        let arguments = serde_json::json!({
            "body_id": body.0,
            "source_feature_id": source.0,
            "operation": "fillet",
            "references": [reference.persistent_name],
            "value_mm": 1.0
        }).to_string();
        let run = execute_native_agent_turn(&session, vec![
            NativeAgentToolCall { id: "topology-1".into(), name: "propose_topology_modifier".into(), arguments_json: arguments },
            NativeAgentToolCall { id: "inspect-deferred".into(), name: "inspect_native_model".into(), arguments_json: "{}".into() },
        ]).unwrap();
        assert_eq!(run.status, NativeAgentRunStatus::AwaitingUserApproval);
        assert_eq!(run.results.len(), 1);
        assert_eq!(run.deferred_calls.len(), 1);
        assert!(matches!(&run.results[0].response,
            Ok(NativeAgentToolResponse::TopologyModifierProposal(proposal)) if !proposal.is_approved()));
    }

    #[test]
    fn hole_tool_schema_and_parser_require_explicit_extent() {
        let schema: serde_json::Value = serde_json::from_str(
            native_agent_tool_schema("propose_sketch_solid_feature").unwrap()
        ).unwrap();
        assert!(schema["properties"]["operation"]["enum"].as_array().unwrap()
            .iter().any(|value| value == "hole"));
        let request = parse_native_agent_tool_call(
            "propose_sketch_solid_feature",
            r#"{"body_id":"body-main","sketch_feature_id":"hole-circle","operation":"hole","value":8.0,"symmetric":false,"axis_origin":null,"axis_direction":null,"local_axis_origin":null,"local_axis_direction":null,"pocket_extent":"blind"}"#,
        ).unwrap();
        assert!(matches!(request, NativeAgentToolRequest::ProposeSketchSolidFeature {
            operation, value, symmetric: false, axis: None,
            pocket_extent: Some(crate::cad::PocketExtent::Blind), ..
        } if operation == "hole" && value == 8.0));
        assert!(parse_native_agent_tool_call(
            "propose_sketch_solid_feature",
            r#"{"body_id":"body-main","sketch_feature_id":"hole-circle","operation":"hole","value":8.0,"symmetric":false,"axis_origin":null,"axis_direction":null,"local_axis_origin":null,"local_axis_direction":null,"pocket_extent":null}"#,
        ).is_err());
    }

    #[test]
    fn countersink_tool_schema_and_parser_accept_conical_hole_parameters() {
        let schema: serde_json::Value = serde_json::from_str(
            native_agent_tool_schema("propose_sketch_solid_feature").unwrap()
        ).unwrap();
        assert!(schema["properties"]["operation"]["enum"].as_array().unwrap()
            .iter().any(|value| value == "countersink"));
        let request = parse_native_agent_tool_call(
            "propose_sketch_solid_feature",
            r#"{"body_id":"body-main","sketch_feature_id":"countersink-diameter","operation":"countersink","value":90.0,"symmetric":false,"axis_origin":null,"axis_direction":null,"local_axis_origin":null,"local_axis_direction":null,"pocket_extent":null}"#,
        ).unwrap();
        assert!(matches!(request, NativeAgentToolRequest::ProposeSketchSolidFeature {
            operation, value, symmetric: false, axis: None, pocket_extent: None, ..
        } if operation == "countersink" && value == 90.0));
        assert!(parse_native_agent_tool_call(
            "propose_sketch_solid_feature",
            r#"{"body_id":"body-main","sketch_feature_id":"countersink-diameter","operation":"countersink","value":90.0,"symmetric":false,"axis_origin":null,"axis_direction":null,"local_axis_origin":null,"local_axis_direction":null,"pocket_extent":"blind"}"#,
        ).is_err());
    }

    #[test]
    fn counterbore_tool_accepts_only_a_single_circle_sketch_operation_shape() {
        let schema: serde_json::Value = serde_json::from_str(
            native_agent_tool_schema("propose_sketch_solid_feature").unwrap()
        ).unwrap();
        assert!(schema["properties"]["operation"]["enum"].as_array().unwrap()
            .iter().any(|value| value == "counterbore"));
        let request = parse_native_agent_tool_call(
            "propose_sketch_solid_feature",
            r#"{"body_id":"body-main","sketch_feature_id":"counterbore-circle","operation":"counterbore","value":3.0,"symmetric":false,"axis_origin":null,"axis_direction":null,"local_axis_origin":null,"local_axis_direction":null,"pocket_extent":null}"#,
        ).unwrap();
        assert!(matches!(request, NativeAgentToolRequest::ProposeSketchSolidFeature {
            operation, value: 3.0, symmetric: false, axis: None, pocket_extent: None, ..
        } if operation == "counterbore"));
        assert!(parse_native_agent_tool_call(
            "propose_sketch_solid_feature",
            r#"{"body_id":"body-main","sketch_feature_id":"counterbore-circle","operation":"counterbore","value":3.0,"symmetric":false,"axis_origin":null,"axis_direction":null,"local_axis_origin":null,"local_axis_direction":null,"pocket_extent":"blind"}"#,
        ).is_err());
    }


}
