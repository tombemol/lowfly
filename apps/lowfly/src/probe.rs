//! Active model capability checks. Responses and transport errors are never echoed.
use reqwest::{Client, RequestBuilder, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, hash_map::DefaultHasher},
    hash::{Hash, Hasher},
    time::Duration,
};
use tokio::sync::Mutex;
use url::Url;

const STEP_TIMEOUT: Duration = Duration::from_secs(6);
const IMAGE: &str = "iVBORw0KGgoAAAANSUhEUgAAACAAAAAgCAIAAAD8GO2jAAAAGUlEQVR4nO3BMQEAAADCoPVP7WENoAAAAG4MIAABt9NlCQAAAABJRU5ErkJggg==";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolSupport {
    Native,
    TextFallback,
    None,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbedCapabilities {
    pub text: bool,
    pub vision: bool,
    pub tools: ToolSupport,
    pub json_mode: bool,
    pub model_found: Option<bool>,
    pub detail: String,
    pub remediation_pt_br: Option<String>,
}

/// Endpoint may be a base URL, /v1 URL, or chat endpoint. Credentials must
/// be supplied separately; URLs with userinfo, query strings or fragments are rejected.
pub struct ProbeTarget<'a> {
    pub endpoint: &'a str,
    pub model: &'a str,
    pub ollama: bool,
    pub api_key: Option<&'a str>,
}

#[derive(Default)]
pub struct ProbeCache {
    entries: Mutex<HashMap<ProbeCacheKey, ProbedCapabilities>>,
}

#[derive(PartialEq, Eq, Hash)]
struct ProbeCacheKey {
    endpoint: String,
    model: String,
    ollama: bool,
    credential_fingerprint: u64,
}

impl ProbeCacheKey {
    fn new(target: &ProbeTarget<'_>) -> Self {
        let mut hasher = DefaultHasher::new();
        target.api_key.hash(&mut hasher);
        Self {
            endpoint: target.endpoint.to_owned(),
            model: target.model.to_owned(),
            ollama: target.ollama,
            credential_fingerprint: hasher.finish(),
        }
    }
}

impl ProbeCache {
    pub fn new() -> Self {
        Self::default()
    }
    pub async fn clear(&self) {
        self.entries.lock().await.clear();
    }
    pub async fn probe(&self, client: &Client, target: &ProbeTarget<'_>) -> ProbedCapabilities {
        let key = ProbeCacheKey::new(target);
        // Hold the lock through probing so simultaneous requests do not duplicate inference.
        let mut entries = self.entries.lock().await;
        if let Some(value) = entries.get(&key) {
            return value.clone();
        }
        let value = probe_endpoint(client, target).await;
        if cacheable(&value) {
            entries.insert(key, value.clone());
        }
        value
    }
}

fn cacheable(result: &ProbedCapabilities) -> bool {
    result.text || result.model_found == Some(false)
}

fn route(endpoint: &str, ollama: bool, suffix: &str) -> Option<Url> {
    let mut url = Url::parse(endpoint).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let path = url.path().trim_end_matches('/');
    let path = if ollama {
        path.strip_suffix("/api/chat")
            .or_else(|| path.strip_suffix("/api"))
            .unwrap_or(path)
    } else {
        path.strip_suffix("/chat/completions").unwrap_or(path)
    };
    let base = if !ollama && !path.ends_with("/v1") {
        format!("{path}/v1")
    } else {
        path.to_owned()
    };
    url.set_path(&format!("{base}/{suffix}"));
    Some(url)
}
fn auth(builder: RequestBuilder, key: Option<&str>) -> RequestBuilder {
    match key {
        Some(key) => builder.bearer_auth(key),
        None => builder,
    }
}
async fn send(builder: RequestBuilder, key: Option<&str>) -> Result<(StatusCode, Value), ()> {
    let response = auth(builder, key)
        .timeout(STEP_TIMEOUT)
        .send()
        .await
        .map_err(|_| ())?;
    let status = response.status();
    let body = response.json::<Value>().await.unwrap_or(Value::Null);
    Ok((status, body))
}
fn empty(detail: &str, fix: &str) -> ProbedCapabilities {
    ProbedCapabilities {
        text: false,
        vision: false,
        tools: ToolSupport::None,
        json_mode: false,
        model_found: None,
        detail: detail.into(),
        remediation_pt_br: Some(fix.into()),
    }
}
fn auth_failure(status: StatusCode) -> bool {
    matches!(status.as_u16(), 401 | 403)
}
fn model_matches(found: &str, wanted: &str, ollama: bool) -> bool {
    found == wanted || ollama && !wanted.contains(':') && found == format!("{wanted}:latest")
}
fn content(value: &Value, ollama: bool) -> &str {
    let message = if ollama {
        &value["message"]
    } else {
        &value["choices"][0]["message"]
    };
    message["content"].as_str().unwrap_or("")
}
fn tool_support(value: &Value, ollama: bool) -> ToolSupport {
    let message = if ollama {
        &value["message"]
    } else {
        &value["choices"][0]["message"]
    };
    if message["tool_calls"]
        .as_array()
        .is_some_and(|calls| calls.iter().any(|call| call["function"]["name"] == "ping"))
    {
        return ToolSupport::Native;
    }
    let text = content(value, ollama);
    if serde_json::from_str::<Value>(text).is_ok_and(|v| v.is_object() || v.is_array()) {
        ToolSupport::TextFallback
    } else {
        ToolSupport::None
    }
}
fn body(target: &ProbeTarget<'_>, mode: &str) -> Value {
    let mut message = json!({"role":"user", "content":"Reply with OK"});
    if mode == "vision" {
        message = if target.ollama {
            json!({"role":"user","content":"Describe this image briefly.","images":[IMAGE]})
        } else {
            json!({"role":"user","content":[{"type":"text","text":"Describe this image briefly."},{"type":"image_url","image_url":{"url":format!("data:image/png;base64,{IMAGE}")}}]})
        };
    }
    if mode == "tools" {
        message["content"] = json!("Call the ping tool with ok true.");
    }
    if mode == "json" {
        message["content"] = json!("Reply with a JSON object containing ok: true.");
    }
    let mut request = json!({"model":target.model,"messages":[message],"stream":false});
    if target.ollama {
        request["options"] = json!({"num_predict":16,"temperature":0});
        request["think"] = json!(false);
    } else {
        request["max_tokens"] = json!(16);
        request["temperature"] = json!(0);
    }
    if mode == "tools" {
        request["tools"] = json!([{"type":"function","function":{"name":"ping","description":"Confirm success","parameters":{"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"]}}}]);
    }
    if mode == "json" {
        if target.ollama {
            request["format"] = json!("json");
        } else {
            request["response_format"] = json!({"type":"json_object"});
        }
    }
    request
}

pub async fn probe_endpoint(client: &Client, target: &ProbeTarget<'_>) -> ProbedCapabilities {
    let Some(list_url) = route(
        target.endpoint,
        target.ollama,
        if target.ollama { "api/tags" } else { "models" },
    ) else {
        return empty(
            "Endpoint inválido.",
            "Configure um endpoint HTTP(S) sem credenciais na URL.",
        );
    };
    let Some(chat_url) = route(
        target.endpoint,
        target.ollama,
        if target.ollama {
            "api/chat"
        } else {
            "chat/completions"
        },
    ) else {
        unreachable!()
    };
    let mut result = empty(
        "Servidor indisponível.",
        "Confira o servidor e o endpoint configurado.",
    );
    let Ok((status, listing)) = send(client.get(list_url), target.api_key).await else {
        return result;
    };
    if auth_failure(status) {
        return empty(
            "Falha de autenticação (HTTP 401/403).",
            "Confira a chave de API e as permissões do provedor.",
        );
    }
    if status.is_success() {
        let list = if target.ollama {
            listing["models"].as_array()
        } else {
            listing["data"].as_array()
        };
        result.model_found = list.map(|models| {
            models.iter().any(|m| {
                let name = if target.ollama {
                    m["name"].as_str().or_else(|| m["model"].as_str())
                } else {
                    m["id"].as_str()
                };
                name.is_some_and(|name| model_matches(name, target.model, target.ollama))
            })
        });
        if result.model_found == Some(false) {
            let fix = if target.ollama
                && target
                    .model
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_.:/".contains(c))
            {
                format!("Baixe o modelo com ollama pull {}.", target.model)
            } else {
                "Confira o modelo configurado e os modelos disponíveis no servidor.".into()
            };
            result.detail = "Modelo não encontrado no servidor.".into();
            result.remediation_pt_br = Some(fix);
            return result;
        }
    }
    let mut advertised_vision = false;
    let mut advertised_tools = false;
    if target.ollama {
        // Metadata is advisory; the actual inference tests below decide support.
        if let Some(show) = route(target.endpoint, true, "api/show")
            && let Ok((status, metadata)) = send(
                client.post(show).json(&json!({"model":target.model})),
                target.api_key,
            )
            .await
            && status.is_success()
        {
            let capabilities = metadata["capabilities"].as_array();
            advertised_vision = capabilities
                .is_some_and(|items| items.iter().any(|item| item.as_str() == Some("vision")));
            advertised_tools = capabilities
                .is_some_and(|items| items.iter().any(|item| item.as_str() == Some("tools")));
            let projector =
                format!("{} {}", metadata["details"], metadata["model_info"]).to_lowercase();
            advertised_vision |= ["clip", "qwen2vl", "qwen3vl"]
                .iter()
                .any(|name| projector.contains(name));
        }
    }
    let Ok((status, response)) = send(
        client.post(chat_url.clone()).json(&body(target, "text")),
        target.api_key,
    )
    .await
    else {
        return result;
    };
    if auth_failure(status) {
        result.detail = "Falha de autenticação (HTTP 401/403).".into();
        result.remediation_pt_br =
            Some("Confira a chave de API e as permissões do provedor.".into());
        return result;
    }
    result.text = status.is_success() && !content(&response, target.ollama).trim().is_empty();
    if !result.text {
        result.detail = format!("Teste de texto falhou (HTTP {}).", status.as_u16());
        result.remediation_pt_br = Some("Confira o modelo e a memória disponível; na RX 580, reduza vision_max_edge para 768 se houver falta de VRAM (OOM).".into());
        return result;
    }
    let vision = send(
        client.post(chat_url.clone()).json(&body(target, "vision")),
        target.api_key,
    )
    .await;
    result.vision = vision.is_ok_and(|(status, response)| {
        status.is_success() && !content(&response, target.ollama).trim().is_empty()
    });
    if let Ok((status, response)) = send(
        client.post(chat_url.clone()).json(&body(target, "tools")),
        target.api_key,
    )
    .await
        && status.is_success()
    {
        result.tools = tool_support(&response, target.ollama);
    }
    if let Ok((status, response)) = send(
        client.post(chat_url).json(&body(target, "json")),
        target.api_key,
    )
    .await
        && status.is_success()
    {
        result.json_mode = serde_json::from_str::<Value>(content(&response, target.ollama))
            .is_ok_and(|v| v.is_object());
    }
    let mut issues = Vec::new();
    if !result.vision {
        issues.push("Para visão, selecione um modelo multimodal e carregue o projetor mmproj; na RX 580, reduza vision_max_edge para 768 em caso de OOM.");
    }
    if result.tools == ToolSupport::None {
        issues.push("Selecione um modelo com suporte a ferramentas ou configure uma alternativa compatível.");
    }
    result.detail = format!(
        "texto={}, visão={}, ferramentas={:?}, JSON={}",
        result.text, result.vision, result.tools, result.json_mode
    );
    if target.ollama {
        result.detail.push_str(&format!(
            "; metadados: vis?o={advertised_vision}, ferramentas={advertised_tools}"
        ));
    }
    result.remediation_pt_br = (!issues.is_empty()).then(|| issues.join(" "));
    result
}
