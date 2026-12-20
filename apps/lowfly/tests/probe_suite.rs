use deskdive::probe::{ProbeCache, ProbeTarget, ToolSupport, probe_endpoint};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};

#[derive(Clone, Copy)]
enum Scenario {
    OllamaText,
    OllamaVision,
    MissingProjector,
    TextFallback,
    Auth,
    Credential,
    Transient,
}
struct Server {
    endpoint: String,
    requests: Arc<AtomicUsize>,
    task: JoinHandle<()>,
}
impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}
async fn server(scenario: Scenario) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    let task = tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let count = count.clone();
            tokio::spawn(async move {
                let mut bytes = Vec::new();
                let mut buf = [0; 4096];
                let (header_end, length) = loop {
                    let n = stream.read(&mut buf).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    bytes.extend_from_slice(&buf[..n]);
                    if let Some(pos) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                        let header = String::from_utf8_lossy(&bytes[..pos]);
                        let length = header
                            .lines()
                            .find_map(|line| {
                                line.split_once(':')
                                    .filter(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                                    .and_then(|(_, v)| v.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        break (pos + 4, length);
                    }
                };
                while bytes.len() < header_end + length {
                    let n = stream.read(&mut buf).await.unwrap();
                    if n == 0 {
                        return;
                    }
                    bytes.extend_from_slice(&buf[..n]);
                }
                count.fetch_add(1, Ordering::SeqCst);
                let header = String::from_utf8_lossy(&bytes[..header_end]);
                let path = header
                    .lines()
                    .next()
                    .unwrap()
                    .split_whitespace()
                    .nth(1)
                    .unwrap();
                let request: Value =
                    serde_json::from_slice(&bytes[header_end..header_end + length])
                        .unwrap_or(Value::Null);
                let ollama = matches!(scenario, Scenario::OllamaText | Scenario::OllamaVision);
                let authorization = header
                    .lines()
                    .find_map(|line| {
                        line.split_once(':')
                            .filter(|(name, _)| name.eq_ignore_ascii_case("authorization"))
                            .map(|(_, value)| value.trim().to_ascii_lowercase())
                    })
                    .unwrap_or_default();
                let vision = request["messages"][0]["images"].is_array()
                    || request["messages"][0]["content"].is_array();
                let (status, response) = if matches!(scenario, Scenario::Auth)
                    || matches!(scenario, Scenario::Credential)
                        && !matches!(authorization.as_str(), "bearer limited" | "bearer full")
                {
                    (401, json!({"error":"secret-key-must-not-leak"}))
                } else if matches!(scenario, Scenario::Transient)
                    && path == "/v1/chat/completions"
                    && count.load(Ordering::SeqCst) == 2
                {
                    (503, json!({"error":"temporarily unavailable"}))
                } else if matches!(scenario, Scenario::Credential)
                    && authorization == "bearer limited"
                    && vision
                {
                    (
                        400,
                        json!({"error":"vision unavailable for this credential"}),
                    )
                } else if path == "/api/tags" {
                    (200, json!({"models":[{"name":"demo:latest"}]}))
                } else if path == "/api/show" {
                    (
                        200,
                        if matches!(scenario, Scenario::OllamaVision) {
                            json!({"capabilities":["vision","tools"],"model_info":{"clip.vision":true}})
                        } else {
                            json!({"capabilities":["completion"]})
                        },
                    )
                } else if path == "/v1/models" {
                    (200, json!({"data":[{"id":"demo"}]}))
                } else {
                    if vision
                        && matches!(scenario, Scenario::OllamaText | Scenario::MissingProjector)
                    {
                        (400, json!({"error":"missing mmproj"}))
                    } else {
                        let tools = request["tools"].is_array();
                        let json_mode =
                            request["format"].is_string() || request["response_format"].is_object();
                        let mut message =
                            json!({"content":if json_mode { "{\"ok\":true}" } else { "OK" }});
                        if tools && matches!(scenario, Scenario::TextFallback) {
                            message["content"] =
                                json!("{\"name\":\"ping\",\"arguments\":{\"ok\":true}}");
                        } else if tools {
                            message["tool_calls"] =
                                json!([{"function":{"name":"ping","arguments":"{\"ok\":true}"}}]);
                        }
                        (
                            200,
                            if ollama {
                                json!({"message":message})
                            } else {
                                json!({"choices":[{"message":message}]})
                            },
                        )
                    }
                };
                let body = response.to_string();
                let response = format!(
                    "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    if status == 200 { "OK" } else { "Error" },
                    body.len()
                );
                stream.write_all(response.as_bytes()).await.unwrap();
            });
        }
    });
    Server {
        endpoint,
        requests,
        task,
    }
}
fn target(endpoint: &str, ollama: bool) -> ProbeTarget<'_> {
    ProbeTarget {
        endpoint,
        model: "demo",
        ollama,
        api_key: None,
    }
}

#[tokio::test]
async fn ollama_text_only_rejects_vision() {
    let s = server(Scenario::OllamaText).await;
    let result = probe_endpoint(&reqwest::Client::new(), &target(&s.endpoint, true)).await;
    assert_eq!(result.model_found, Some(true));
    assert!(result.text);
    assert!(!result.vision);
    assert!(result.remediation_pt_br.unwrap().contains("mmproj"));
}
#[tokio::test]
async fn ollama_vision_and_tools_pass() {
    let s = server(Scenario::OllamaVision).await;
    let result = probe_endpoint(&reqwest::Client::new(), &target(&s.endpoint, true)).await;
    assert!(result.text && result.vision && result.json_mode);
    assert_eq!(result.tools, ToolSupport::Native);
    assert!(
        result
            .detail
            .contains("metadados: visão=true, ferramentas=true")
    );
}
#[tokio::test]
async fn llama_missing_projector() {
    let s = server(Scenario::MissingProjector).await;
    let result = probe_endpoint(&reqwest::Client::new(), &target(&s.endpoint, false)).await;
    assert!(result.text);
    assert!(!result.vision);
    assert!(result.remediation_pt_br.unwrap().contains("mmproj"));
}
#[tokio::test]
async fn detects_text_tool_fallback() {
    let s = server(Scenario::TextFallback).await;
    let result = probe_endpoint(&reqwest::Client::new(), &target(&s.endpoint, false)).await;
    assert_eq!(result.tools, ToolSupport::TextFallback);
    assert!(result.json_mode);
}
#[tokio::test]
async fn authentication_error_does_not_expose_key() {
    let s = server(Scenario::Auth).await;
    let mut target = target(&s.endpoint, false);
    target.api_key = Some("secret-key-must-not-leak");
    let result = probe_endpoint(&reqwest::Client::new(), &target).await;
    assert!(result.detail.contains("401"));
    assert!(!format!("{result:?}").contains("secret-key-must-not-leak"));
    assert_eq!(s.requests.load(Ordering::SeqCst), 1);
}
#[tokio::test]
async fn cache_reuses_result_and_can_be_cleared() {
    let s = server(Scenario::OllamaVision).await;
    let client = reqwest::Client::new();
    let cache = ProbeCache::new();
    let target = target(&s.endpoint, true);
    let first = cache.probe(&client, &target).await;
    let calls = s.requests.load(Ordering::SeqCst);
    assert_eq!(first, cache.probe(&client, &target).await);
    assert_eq!(calls, s.requests.load(Ordering::SeqCst));
    cache.clear().await;
    cache.probe(&client, &target).await;
    assert_eq!(s.requests.load(Ordering::SeqCst), calls * 2);
}

#[tokio::test]
async fn cache_separates_provider_mode_and_credentials() {
    let s = server(Scenario::OllamaVision).await;
    let client = reqwest::Client::new();
    let cache = ProbeCache::new();
    let ollama = target(&s.endpoint, true);
    let first = cache.probe(&client, &ollama).await;
    assert!(first.text);
    let calls = s.requests.load(Ordering::SeqCst);
    let openai = target(&s.endpoint, false);
    let second = cache.probe(&client, &openai).await;
    assert!(!second.text);
    assert!(s.requests.load(Ordering::SeqCst) > calls);

    let s = server(Scenario::Credential).await;
    let client = reqwest::Client::new();
    let cache = ProbeCache::new();
    let mut limited = target(&s.endpoint, false);
    limited.api_key = Some("limited");
    let limited_result = cache.probe(&client, &limited).await;
    assert!(limited_result.text);
    assert!(!limited_result.vision);
    let calls = s.requests.load(Ordering::SeqCst);

    let mut full = target(&s.endpoint, false);
    full.api_key = Some("full");
    let full_result = cache.probe(&client, &full).await;
    assert!(full_result.text && full_result.vision);
    assert!(s.requests.load(Ordering::SeqCst) > calls);
}

#[tokio::test]
async fn cache_does_not_retain_authentication_or_transient_failures() {
    let s = server(Scenario::Auth).await;
    let client = reqwest::Client::new();
    let cache = ProbeCache::new();
    let mut auth_target = target(&s.endpoint, false);
    auth_target.api_key = Some("key");
    assert!(!cache.probe(&client, &auth_target).await.text);
    assert!(!cache.probe(&client, &auth_target).await.text);
    assert_eq!(s.requests.load(Ordering::SeqCst), 2);

    let s = server(Scenario::Transient).await;
    let cache = ProbeCache::new();
    let transient_target = target(&s.endpoint, false);
    assert!(!cache.probe(&client, &transient_target).await.text);
    assert!(cache.probe(&client, &transient_target).await.text);
    assert!(s.requests.load(Ordering::SeqCst) > 1);
}
