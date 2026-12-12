//! OpenAI-compatible chat-completions transport for the native RAi agent.
//!
//! Credentials are read from the process environment and are never serialized,
//! logged, or persisted in design-session snapshots.
use reqwest::blocking::Client;
use serde_json::{json, Value};
use std::time::Duration;
use std::fmt;

use super::{native_agent_tool_schema, NativeAgentToolCall, NATIVE_AGENT_TOOL_NAMES};

#[derive(Clone, PartialEq, Eq)]
pub struct OpenAiCompatibleConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
}

impl fmt::Debug for OpenAiCompatibleConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("OpenAiCompatibleConfig")
            .field("base_url", &self.base_url)
            .field("api_key", &"[REDACTED]")
            .field("model", &self.model)
            .finish()
    }
}

impl OpenAiCompatibleConfig {
    pub fn from_env() -> Result<Self, String> {
        let base_url = std::env::var("RAI_AI_BASE_URL")
            .unwrap_or_else(|_| "https://api.openai.com/v1".into());
        let api_key = std::env::var("RAI_AI_API_KEY")
            .map_err(|_| "未配置 RAI_AI_API_KEY；请在启动 RAi 前设置模型 API 密钥。".to_string())?;
        let model = std::env::var("RAI_AI_MODEL")
            .map_err(|_| "未配置 RAI_AI_MODEL；请设置要调用的模型名称。".to_string())?;
        Self::new(base_url, api_key, model)
    }

    pub fn new(base_url: String, api_key: String, model: String) -> Result<Self, String> {
        let base_url = base_url.trim().trim_end_matches('/').to_string();
        let parsed = reqwest::Url::parse(&base_url)
            .map_err(|_| "模型服务地址不是有效 URL。".to_string())?;
        let local_http = parsed.scheme() == "http"
            && matches!(parsed.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
        if parsed.scheme() != "https" && !local_http {
            return Err("模型服务地址必须使用 HTTPS；仅 localhost 可使用 HTTP。".into());
        }
        if !parsed.username().is_empty() || parsed.password().is_some()
            || parsed.query().is_some() || parsed.fragment().is_some() {
            return Err("模型服务地址不得包含用户凭据、查询参数或片段。".into());
        }
        if api_key.trim().is_empty() {
            return Err("模型 API 密钥不能为空。".into());
        }
        if model.trim().is_empty() {
            return Err("模型名称不能为空。".into());
        }
        Ok(Self { base_url, api_key, model: model.trim().to_string() })
    }

    fn endpoint(&self) -> String {
        if self.base_url.ends_with("/chat/completions") {
            self.base_url.clone()
        } else {
            format!("{}/chat/completions", self.base_url)
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProviderToolCall {
    pub id: String,
    pub name: String,
    pub arguments_json: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProviderTurn {
    /// Preserve the provider's assistant message verbatim for the next tool-result round.
    pub assistant_message: Value,
    pub content: Option<String>,
    pub tool_calls: Vec<ProviderToolCall>,
    pub finish_reason: Option<String>,
}

impl ProviderTurn {
    pub fn native_tool_calls(&self) -> Vec<NativeAgentToolCall> {
        self.tool_calls.iter().map(|call| NativeAgentToolCall {
            id: call.id.clone(),
            name: call.name.clone(),
            arguments_json: call.arguments_json.clone(),
        }).collect()
    }
}

pub struct OpenAiCompatibleClient {
    config: OpenAiCompatibleConfig,
    http: Client,
}

impl OpenAiCompatibleClient {
    pub fn new(config: OpenAiCompatibleConfig) -> Result<Self, String> {
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(90))
            .user_agent(concat!("RAi/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|error| format!("无法初始化模型 HTTP 客户端：{error}"))?;
        Ok(Self { config, http })
    }

    /// Submit the existing conversation to an OpenAI-compatible Chat Completions API.
    /// Only the closed native CAD tool catalog is exposed; no shell/file/code tools exist.
    pub fn complete(&self, messages: &[Value]) -> Result<ProviderTurn, String> {
        if messages.is_empty() {
            return Err("模型请求至少需要一条消息。".into());
        }
        let tools = NATIVE_AGENT_TOOL_NAMES.iter().map(|name| {
            let parameters: Value = serde_json::from_str(
                native_agent_tool_schema(name).expect("tool catalog and schema must stay aligned")
            ).expect("built-in native tool schema must be valid JSON");
            json!({
                "type": "function",
                "function": {
                    "name": name,
                    "description": native_tool_description(name),
                    "parameters": parameters,
                    "strict": true
                }
            })
        }).collect::<Vec<_>>();
        let response = self.http.post(self.config.endpoint())
            .bearer_auth(&self.config.api_key)
            .json(&json!({
                "model": self.config.model,
                "messages": messages,
                "tools": tools,
                "tool_choice": "auto",
                "parallel_tool_calls": false,
                "temperature": 0.2
            }))
            .send()
            .map_err(|error| format!("模型服务请求失败：{error}"))?
            .error_for_status()
            .map_err(|error| format!("模型服务返回 HTTP 错误：{error}"))?
            .json::<Value>()
            .map_err(|error| format!("模型服务响应不是有效 JSON：{error}"))?;

        let message = response.pointer("/choices/0/message")
            .cloned()
            .ok_or_else(|| "模型响应缺少 choices[0].message。".to_string())?;
        let content = message.get("content").and_then(Value::as_str).map(str::to_string);
        let mut tool_calls = Vec::new();
        if let Some(items) = message.get("tool_calls").and_then(Value::as_array) {
            for (index, item) in items.iter().enumerate() {
                let id = item.get("id").and_then(Value::as_str)
                    .ok_or_else(|| format!("模型工具调用 {} 缺少 id。", index))?;
                let function = item.get("function")
                    .ok_or_else(|| format!("模型工具调用 {} 缺少 function。", index))?;
                let name = function.get("name").and_then(Value::as_str)
                    .ok_or_else(|| format!("模型工具调用 {} 缺少 function.name。", index))?;
                let arguments_json = match function.get("arguments") {
                    Some(Value::String(value)) => value.clone(),
                    Some(value) => value.to_string(),
                    None => return Err(format!("模型工具调用 {} 缺少 arguments。", index)),
                };
                if !NATIVE_AGENT_TOOL_NAMES.contains(&name) {
                    return Err(format!("模型请求了未开放的工具：{name}"));
                }
                tool_calls.push(ProviderToolCall {
                    id: id.to_string(),
                    name: name.to_string(),
                    arguments_json,
                });
            }
        }
        let finish_reason = response.pointer("/choices/0/finish_reason")
            .and_then(Value::as_str).map(str::to_string);
        Ok(ProviderTurn { assistant_message: message, content, tool_calls, finish_reason })
    }
}

fn native_tool_description(name: &str) -> &'static str {
    match name {
        "inspect_native_model" => "读取当前 RAi 原生文档、Body、Feature Tree、草图与参数上下文；不修改模型。",
        "propose_feature_parameter_batch" => "提出一组原生特征参数表达式修改；只生成待审批提案，不应用修改。",
        "propose_sketch_constraint" => "对 inspect_native_model 返回的现有 Sketch feature_id 和实体 ID 提出一个带类型与尺寸单位的约束；RAi 在草图副本上运行现有求解器，返回待审批提案，不修改文档。",
        "propose_sketch_geometry" => "向现有 Sketch 添加点、线、圆或圆弧；坐标和半径单位为 mm，必须先 inspect_native_model 并使用真实 Sketch feature_id。RAi 校验完整几何并运行求解器，只返回待审批提案。",
        "propose_create_sketch" => "在 inspect_native_model 返回的真实 Body 上新建原生 Sketch Feature；指定唯一 feature_id、名称及 global_xy/global_yz/global_zx 或 datum:<真实 Datum Plane ID> 基准面，并提供 1–128 个点/线/圆/圆弧。RAi 运行原生求解器并返回待审批提案，不自动创建实体。",
        "propose_sketch_solid_feature" => "使用 inspect_native_model 返回的真实 Body ID 和 Sketch Feature ID，提出 Extrude、Revolve 或 Pocket 原生实体特征。value 单位为 mm（Extrude/Pocket）或度（Revolve）；Revolve 必须给出世界轴和草图局部轴；Pocket 必须选择 blind 或 through_all。仅返回版本绑定的待审批提案，批准后调用 RAi 原生建模 API 和 OCCT。",
        "propose_native_modeling_plan" => "根据 RAi 支持的严格中文建模语法提出新建原生特征计划；必须给所有尺寸标注 mm/cm/m，工具只解析并校验计划，不创建或提交几何。",
        "validate_native_document" => "使用 RAi 当前 OCCT 几何求值器验证原生文档实体并返回几何证据。",
        _ => "Unavailable native CAD tool.",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_rejects_insecure_remote_endpoint() {
        let result = OpenAiCompatibleConfig::new(
            "http://example.com/v1".into(), "secret".into(), "model".into()
        );
        assert!(result.is_err());
    }

    #[test]
    fn config_rejects_localhost_prefix_spoofing() {
        let result = OpenAiCompatibleConfig::new(
            "http://localhost.attacker.example/v1".into(), "secret".into(), "model".into()
        );
        assert!(result.is_err());
    }

    #[test]
    fn debug_output_redacts_api_key() {
        let config = OpenAiCompatibleConfig::new(
            "https://api.example.com/v1".into(), "top-secret-token".into(), "model".into()
        ).unwrap();
        let debug = format!("{:?}", config);
        assert!(!debug.contains("top-secret-token"));
        assert!(debug.contains("REDACTED"));
    }

    #[test]
    fn config_allows_local_compatible_server() {
        let config = OpenAiCompatibleConfig::new(
            "http://127.0.0.1:1234/v1/".into(), "local".into(), "qwen".into()
        ).unwrap();
        assert_eq!(config.endpoint(), "http://127.0.0.1:1234/v1/chat/completions");
    }

    #[test]
    fn parses_provider_tool_call_shape_without_network() {
        let message = json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [{
                "id": "call_1",
                "type": "function",
                "function": {
                    "name": "inspect_native_model",
                    "arguments": "{}"
                }
            }]
        });
        let call = ProviderToolCall {
            id: message["tool_calls"][0]["id"].as_str().unwrap().into(),
            name: message["tool_calls"][0]["function"]["name"].as_str().unwrap().into(),
            arguments_json: message["tool_calls"][0]["function"]["arguments"].as_str().unwrap().into(),
        };
        assert_eq!(call.name, "inspect_native_model");
        assert_eq!(call.arguments_json, "{}");
    }
}
