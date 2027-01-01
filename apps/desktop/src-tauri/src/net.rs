//! Network bridge: sockets and HTTP for the pages. Keys are filled in here, only for hosts allowed for the
//! provider, and are scrubbed from everything that goes back.
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    net::IpAddr,
    sync::{Arc, Mutex, atomic::{AtomicU32, Ordering}},
    time::Duration,
};
use tauri::{AppHandle, Manager, ipc::Channel};
use tokio::{sync::{Notify, OnceCell}, time::timeout};
use tokio_tungstenite::tungstenite::{
    self, Message,
    client::IntoClientRequest,
    http::{HeaderName, HeaderValue},
    protocol::{CloseFrame, WebSocketConfig, frame::coding::CloseCode},
};
use url::{Host, Url};

use crate::{Shell, config::provider_name, log, secrets};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const HTTP_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_MESSAGE: usize = 32 * 1024 * 1024;
const MAX_HTTP_BODY: usize = 16 * 1024 * 1024;
const WS_QUEUE_CAP: usize = 128;
const WS_PRIORITY_CAP: usize = 256;
const WS_WRITE_TIMEOUT: Duration = Duration::from_secs(15);
const REDACT_OVERLAP: usize = 64;

// ---------------------------------------------------------------- keys and hosts

/// Everything needed to fill "{{key:provider}}" for one request.
struct Filler<'a> {
    host: String,
    loopback: bool,
    endpoints: &'a BTreeMap<String, String>,
    lookup: &'a dyn Fn(&str) -> Option<String>,
    oauth_token: Option<&'a str>,
    used: Vec<String>,
}

fn host_of(url: &Url) -> Result<(String, bool, bool), String> {
    let (loopback, private) = match url.host() {
        Some(Host::Ipv4(ip)) => (ip.is_loopback(), is_private(IpAddr::V4(ip))),
        Some(Host::Ipv6(ip)) => (ip.is_loopback(), is_private(IpAddr::V6(ip))),
        Some(Host::Domain(name)) => {
            let local = name == "localhost" || name.ends_with(".localhost");
            (local, local || !name.contains('.') || name.ends_with(".local") || name.ends_with(".lan"))
        }
        None => return Err("O endereço não tem servidor.".into()),
    };
    Ok((url.host_str().unwrap_or_default().to_ascii_lowercase(), loopback, private))
}

fn ensure_local_only_target(raw_url: &str, local_only: bool) -> Result<(), String> {
    if !local_only {
        return Ok(());
    }
    let parsed = Url::parse(raw_url).map_err(|_| "Modo Somente local bloqueou um endereÃ§o invÃ¡lido.".to_owned())?;
    let (_, loopback, _) = host_of(&parsed)?;
    if loopback {
        Ok(())
    } else {
        Err("Modo Somente local bloqueou uma conexÃ£o fora deste computador.".into())
    }
}

fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local(),
    }
}

fn endpoint_host(endpoint: &str) -> Option<String> {
    let endpoint = endpoint.trim();
    let full = if endpoint.contains("://") { endpoint.to_owned() } else { format!("http://{endpoint}") };
    Some(Url::parse(&full).ok()?.host_str()?.to_ascii_lowercase())
}

fn host_allowed(
    provider: &str,
    host: &str,
    loopback: bool,
    endpoints: &BTreeMap<String, String>,
) -> bool {
    let official = match provider {
        "gemini" => host == "generativelanguage.googleapis.com",
        "openai" => host == "api.openai.com",
        "xai" => matches!(host, "api.grok.com" | "api.x.ai"),
        "anthropic" => host == "api.anthropic.com",
        "openrouter" => host == "openrouter.ai",
        "groq" => host == "api.groq.com",
        "ollama" => loopback,
        _ => false,
    };
    official || endpoints.get(provider).and_then(|e| endpoint_host(e)).is_some_and(|h| h == host)
}

impl Filler<'_> {
    fn fill(&mut self, text: &str, encode: bool) -> Result<String, String> {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(start) = rest.find("{{") {
            let after = &rest[start + 2..];
            let Some(end) = after.find("}}") else {
                return Err("Marcador de chave incompleto.".into());
            };
            let token = &after[..end];
            if let Some(provider) = token.strip_prefix("key:") {
                if !host_allowed(provider, &self.host, self.loopback, self.endpoints) {
                    return Err(format!(
                        "A chave de {} não pode ser enviada para {}. Confira o endereço em Configurações.",
                        provider_name(provider),
                        self.host
                    ));
                }
                let key = (self.lookup)(provider).ok_or_else(|| secrets::missing(provider))?;
                let encoded: String = url::form_urlencoded::byte_serialize(key.as_bytes()).collect();
                out.push_str(&rest[..start]);
                out.push_str(if encode { &encoded } else { &key });
                self.used.extend([key, encoded]);
                rest = &after[end + 2..];
            } else if token == "oauth:chatgpt" {
                if self.host != "api.openai.com" {
                    return Err(format!(
                        "A sessão da conta ChatGPT só pode ser enviada para api.openai.com (não para {}).",
                        self.host
                    ));
                }
                let access = self
                    .oauth_token
                    .ok_or_else(|| "Entre com sua conta ChatGPT em Configurações > Modelo e chave.".to_owned())?;
                let encoded: String = url::form_urlencoded::byte_serialize(access.as_bytes()).collect();
                out.push_str(&rest[..start]);
                out.push_str(if encode { &encoded } else { access });
                self.used.extend([access.to_owned(), encoded]);
                rest = &after[end + 2..];
            } else {
                out.push_str(&rest[..start + 2]);
                rest = after;
            }
        }
        out.push_str(rest);
        Ok(out)
    }
}

/// A request with its keys in place. Never printed.
struct Prepared {
    url: Url,
    headers: Vec<(HeaderName, HeaderValue)>,
    protocols: Vec<String>,
    keys: Vec<String>,
}

fn prepare_with_oauth(
    raw_url: &str,
    headers: &BTreeMap<String, String>,
    protocols: &[String],
    schemes: [&str; 2],
    endpoints: &BTreeMap<String, String>,
    lookup: &dyn Fn(&str) -> Option<String>,
    oauth_token: Option<&str>,
) -> Result<Prepared, String> {
    let bad_url = |_| "O endereço do provedor é inválido. Confira em Configurações.".to_owned();
    // The host is decided before any key is filled in, and a key can not change it.
    let template = Url::parse(raw_url).map_err(bad_url)?;
    let (host, loopback, private) = host_of(&template)?;
    let [secure, plain] = schemes;
    if template.scheme() != secure && !(template.scheme() == plain && private) {
        return Err(format!("O endereço {host} precisa usar {secure}://."));
    }
    let mut filler = Filler { host: host.clone(), loopback, endpoints, lookup, oauth_token, used: vec![] };
    let url = Url::parse(&filler.fill(raw_url, true)?).map_err(bad_url)?;
    if url.host_str().map(str::to_ascii_lowercase) != Some(host) {
        return Err("O endereço do provedor é inválido.".into());
    }
    let headers = headers
        .iter()
        // The key of the user's own server is optional.
        .filter(|(_, value)| !value.contains("{{key:custom}}") || lookup("custom").is_some())
        .map(|(name, value)| {
            let bad = || format!("Cabeçalho inválido: {name}");
            let mut value = HeaderValue::from_str(&filler.fill(value, false)?).map_err(|_| bad())?;
            value.set_sensitive(true);
            Ok((HeaderName::from_bytes(name.as_bytes()).map_err(|_| bad())?, value))
        })
        .collect::<Result<_, String>>()?;
    let protocols = protocols.iter().map(|p| filler.fill(p, false)).collect::<Result<_, String>>()?;
    Ok(Prepared { url, headers, protocols, keys: filler.used })
}

fn prepare(
    raw_url: &str,
    headers: &BTreeMap<String, String>,
    protocols: &[String],
    schemes: [&str; 2],
    endpoints: &BTreeMap<String, String>,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Prepared, String> {
    prepare_with_oauth(raw_url, headers, protocols, schemes, endpoints, lookup, None)
}

fn redact(text: &str, keys: &[String]) -> String {
    keys.iter().filter(|k| !k.is_empty()).fold(text.to_owned(), |t, key| t.replace(key.as_str(), "***"))
}

fn prepare_for(
    app: &AppHandle,
    url: &str,
    headers: &BTreeMap<String, String>,
    protocols: &[String],
    schemes: [&str; 2],
) -> Result<Prepared, String> {
    let shell = app.state::<Shell>();
    let config = shell.config();
    ensure_local_only_target(url, config.local_only)?;
    prepare(url, headers, protocols, schemes, &config.endpoints, &|id| shell.secrets.get(id))
}

async fn prepare_for_http(
    app: &AppHandle,
    url: &str,
    headers: &BTreeMap<String, String>,
) -> Result<Prepared, String> {
    let config = app.state::<Shell>().config();
    ensure_local_only_target(url, config.local_only)?;
    let needs_oauth = url.contains("{{oauth:chatgpt}}") || headers.values().any(|v| v.contains("{{oauth:chatgpt}}"));
    let oauth_token = if needs_oauth {
        Some(app.state::<Shell>().oauth.valid_access_token().await?)
    } else {
        None
    };
    let shell = app.state::<Shell>();
    prepare_with_oauth(
        url,
        headers,
        &[],
        ["https", "http"],
        &config.endpoints,
        &|id| shell.secrets.get(id),
        oauth_token.as_deref(),
    )
}

// ---------------------------------------------------------------- state

#[derive(Default)]
pub struct Net {
    next: AtomicU32,
    sockets: Mutex<HashMap<u32, Arc<WsQueue>>>,
    streams: Mutex<HashMap<u32, Arc<Notify>>>,
    http: OnceCell<reqwest::Client>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WsKind {
    Video,
    Normal,
    Priority,
}

enum Out {
    Text(String),
    Close,
}

#[derive(Default)]
struct WsQueueState {
    priority: VecDeque<String>,
    normal: VecDeque<(WsKind, String)>,
    closing: bool,
}

#[derive(Default)]
struct WsQueue {
    state: Mutex<WsQueueState>,
    notify: Notify,
}

fn classify_ws_text(text: &str) -> WsKind {
    if text.contains("\"toolResponse\"")
        || text.contains("\"tool_response\"")
        || text.contains("\"functionResponses\"")
        || text.contains("\"function_response\"")
        || text.contains("\"function_call_output\"")
        || text.contains("\"tool_result\"")
    {
        return WsKind::Priority;
    }
    if text.contains("\"image/jpeg\"")
        || text.contains("\"image/png\"")
        || text.contains("\"image/webp\"")
        || text.contains("\"input_image\"")
        || (text.contains("\"realtimeInput\"") && text.contains("\"video\""))
    {
        return WsKind::Video;
    }
    WsKind::Normal
}

impl WsQueue {
    fn push(&self, text: String) -> Result<(), String> {
        let kind = classify_ws_text(&text);
        let mut state = lock(&self.state);
        if state.closing {
            return Err("A conexão já foi fechada.".into());
        }
        match kind {
            WsKind::Priority => {
                if state.priority.len() >= WS_PRIORITY_CAP {
                    return Err("A fila prioritária de envio está cheia.".into());
                }
                state.priority.push_back(text);
            }
            WsKind::Video => {
                if let Some(pos) = state.normal.iter().rposition(|(k, _)| *k == WsKind::Video) {
                    state.normal[pos].1 = text;
                } else if state.normal.len() < WS_QUEUE_CAP {
                    state.normal.push_back((WsKind::Video, text));
                } else {
                    return Err("A fila de envio está cheia. Aguarde a conexão responder.".into());
                }
            }
            WsKind::Normal => {
                if state.normal.len() >= WS_QUEUE_CAP {
                    if let Some(pos) = state.normal.iter().position(|(k, _)| *k == WsKind::Video) {
                        state.normal.remove(pos);
                    } else {
                        return Err("A fila de envio está cheia. Aguarde a conexão responder.".into());
                    }
                }
                state.normal.push_back((WsKind::Normal, text));
            }
        }
        drop(state);
        self.notify.notify_one();
        Ok(())
    }

    fn close(&self) {
        let mut state = lock(&self.state);
        state.closing = true;
        drop(state);
        self.notify.notify_waiters();
    }

    async fn wait_closing(&self) {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if lock(&self.state).closing {
                return;
            }
            notified.await;
        }
    }

    async fn next(&self) -> Out {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut state = lock(&self.state);
                if state.closing {
                    return Out::Close;
                }
                if let Some(text) = state.priority.pop_front() {
                    return Out::Text(text);
                }
                if let Some((_, text)) = state.normal.pop_front() {
                    return Out::Text(text);
                }
            }
            notified.await;
        }
    }
}

impl Net {
    fn id(&self) -> u32 {
        self.next.fetch_add(1, Ordering::Relaxed) + 1
    }

    async fn http(&self) -> Result<&reqwest::Client, String> {
        self.http
            .get_or_try_init(|| async {
                // A redirect to another host would take the key along, so only the same host is followed.
                let same_host = reqwest::redirect::Policy::custom(|attempt| {
                    let first = attempt.previous().first().and_then(|u| u.host_str().map(str::to_owned));
                    let same = attempt.url().host_str().map(str::to_owned) == first
                        && attempt.url().scheme() == "https";
                    if same && attempt.previous().len() < 5 {
                        attempt.follow()
                    } else {
                        attempt.stop()
                    }
                });
                reqwest::Client::builder()
                    .redirect(same_host)
                    .connect_timeout(CONNECT_TIMEOUT)
                    .tcp_nodelay(true)
                    .pool_idle_timeout(Duration::from_secs(90))
                    .user_agent("LowFly/2.0")
                    .build()
                    .map_err(|e| format!("Não consegui inicializar o cliente HTTP: {e}"))
            })
            .await
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------- websocket

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum WsEvent {
    Open,
    Message { text: String },
    Closed { code: u16, reason: String },
    Error { message: String, status: Option<u16> },
}

#[tauri::command]
pub async fn ws_open(
    app: AppHandle,
    url: String,
    headers: BTreeMap<String, String>,
    protocols: Vec<String>,
    on_event: Channel<WsEvent>,
) -> Result<u32, String> {
    let prepared = prepare_for(&app, &url, &headers, &protocols, ["wss", "ws"])?;
    let net = &app.state::<Shell>().net;
    let id = net.id();
    let queue = Arc::new(WsQueue::default());
    lock(&net.sockets).insert(id, queue.clone());
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        run_socket(prepared, queue, &|event| {
            let _ = on_event.send(event);
        })
        .await;
        lock(&handle.state::<Shell>().net.sockets).remove(&id);
    });
    Ok(id)
}

#[tauri::command]
pub fn ws_send(shell: tauri::State<'_, Shell>, id: u32, text: String) -> Result<(), String> {
    let queue = lock(&shell.net.sockets)
        .get(&id)
        .cloned()
        .ok_or("A conexão já foi fechada.")?;
    queue.push(text)
}

#[tauri::command]
pub fn ws_close(shell: tauri::State<'_, Shell>, id: u32) {
    if let Some(queue) = lock(&shell.net.sockets).get(&id).cloned() {
        queue.close();
    }
}

async fn run_socket(prepared: Prepared, queue: Arc<WsQueue>, emit: &(dyn Fn(WsEvent) + Sync)) {
    let Prepared { url, headers, protocols, keys } = prepared;
    let host = url.host_str().unwrap_or_default().to_owned();
    let fail = |message: String, status| emit(WsEvent::Error { message: redact(&message, &keys), status });
    let mut request = match url.as_str().into_client_request() {
        Ok(request) => request,
        Err(e) => return fail(format!("Endereço inválido: {e}"), None),
    };
    request.headers_mut().extend(headers);
    if !protocols.is_empty() {
        match HeaderValue::from_str(&protocols.join(", ")) {
            Ok(value) => {
                request.headers_mut().insert("Sec-WebSocket-Protocol", value);
            }
            Err(_) => return fail("Protocolo inválido.".into(), None),
        }
    }
    let config =
        WebSocketConfig::default().max_message_size(Some(MAX_MESSAGE)).max_frame_size(Some(MAX_MESSAGE));
    let connect = tokio_tungstenite::connect_async_with_config(request, Some(config), true);
    tokio::pin!(connect);
    let deadline = tokio::time::sleep(CONNECT_TIMEOUT);
    tokio::pin!(deadline);
    let stream = tokio::select! {
        result = &mut connect => match result {
            Ok((stream, _)) => stream,
            Err(tungstenite::Error::Http(response)) => {
                let status = response.status().as_u16();
                let body = response.body().as_deref().map(String::from_utf8_lossy).unwrap_or_default();
                // Redact before cutting, so a key on the edge is not half shown.
                let body: String = redact(body.trim(), &keys).chars().take(500).collect();
                log::warn(format!("websocket to {host} refused with HTTP {status}"));
                return fail(format!("O servidor recusou a conexão (HTTP {status}). {body}"), Some(status));
            }
            Err(e) => {
                let e = redact(&e.to_string(), &keys);
                log::warn(format!("websocket to {host} failed: {e}"));
                return fail(format!("Não consegui conectar a {host}. Confira a internet. ({e})"), None);
            }
        },
        () = &mut deadline => return fail(format!("{host} não respondeu a tempo. Tente de novo."), None),
        () = queue.wait_closing() => {
            return emit(WsEvent::Closed { code: 1000, reason: String::new() });
        }
    };
    emit(WsEvent::Open);
    let (mut sink, mut source) = stream.split();
    let write = async {
        while let Out::Text(text) = queue.next().await {
            match timeout(WS_WRITE_TIMEOUT, sink.send(Message::text(text))).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => return Err(e),
                Err(_) => return Err(tungstenite::Error::Io(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "write deadline exceeded",
                ))),
            }
        }
        let frame = CloseFrame { code: CloseCode::Normal, reason: "".into() };
        let _ = timeout(Duration::from_secs(2), sink.send(Message::Close(Some(frame)))).await;
        // Give the server a moment to answer the close; the reader ends the task when it does.
        tokio::time::sleep(Duration::from_secs(2)).await;
        Ok::<(), tungstenite::Error>(())
    };
    let read = async {
        while let Some(message) = source.next().await {
            match message? {
                Message::Text(text) => emit(WsEvent::Message { text: text.as_str().to_owned() }),
                Message::Binary(bytes) => {
                    emit(WsEvent::Message { text: String::from_utf8_lossy(&bytes).into_owned() });
                }
                Message::Close(frame) => {
                    return Ok(frame.map(|f| (u16::from(f.code), f.reason.as_str().to_owned())));
                }
                _ => {}
            }
        }
        Ok::<_, tungstenite::Error>(None)
    };
    tokio::pin!(write, read);
    let ended = tokio::select! {
        result = &mut read => result,
        result = &mut write => match result {
            Ok(()) => Ok(Some((1000, String::new()))),
            // The server's close frame explains more than our failed write.
            Err(e) => match timeout(Duration::from_millis(500), &mut read).await {
                Ok(Ok(Some(frame))) => Ok(Some(frame)),
                _ => Err(e),
            },
        },
    };
    let (code, reason) = match ended {
        Ok(frame) => frame.unwrap_or((1005, String::new())),
        Err(e) => (1006, e.to_string()),
    };
    let reason = redact(&reason, &keys);
    log::info(format!("websocket to {host} closed: {code} {reason}"));
    emit(WsEvent::Closed { code, reason });
}

// ---------------------------------------------------------------- http

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpRequest {
    url: String,
    method: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    body: Option<String>,
    body_base64: Option<String>,
    timeout_ms: Option<u64>,
}

#[derive(Serialize)]
pub struct HttpResponse {
    status: u16,
    headers: BTreeMap<String, String>,
    body: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum HttpChunk {
    Head { status: u16 },
    Chunk { text: String },
    End,
    Error { message: String },
}

fn http_error(e: reqwest::Error, keys: &[String]) -> String {
    let host = e.url().and_then(|u| u.host_str()).unwrap_or("o servidor").to_owned();
    let what = if e.is_timeout() {
        format!("{host} não respondeu a tempo. Tente de novo.")
    } else if e.is_connect() {
        format!("Não consegui conectar a {host}. Confira a internet ou se o servidor está ligado.")
    } else {
        format!("A conexão com {host} falhou. Tente de novo.")
    };
    let what = redact(&what, keys);
    log::warn(format!("http: {what} {}", redact(&e.without_url().to_string(), keys)));
    what
}

/// Audio and other binary bodies cross the bridge as base64 (header `x-lowfly-body: base64`).
fn is_binary(headers: &reqwest::header::HeaderMap) -> bool {
    let kind = headers.get("content-type").and_then(|v| v.to_str().ok()).unwrap_or_default();
    ["audio/", "image/", "video/", "application/octet-stream"].iter().any(|p| kind.starts_with(p))
}

async fn build(app: &AppHandle, req: HttpRequest) -> Result<(reqwest::RequestBuilder, Vec<String>), String> {
    let prepared = prepare_for_http(app, &req.url, &req.headers).await?;
    let method = match req.method.as_deref().unwrap_or("GET") {
        "GET" => reqwest::Method::GET,
        "POST" => reqwest::Method::POST,
        "DELETE" => reqwest::Method::DELETE,
        other => return Err(format!("Método não suportado: {other}")),
    };
    let shell = app.state::<Shell>();
    let client = shell.net.http().await?;
    let mut builder = client.request(method, prepared.url);
    for (name, value) in prepared.headers {
        builder = builder.header(name, value);
    }
    if let Some(body) = req.body_base64 {
        builder = builder.body(BASE64.decode(body).map_err(|_| "Corpo da requisição inválido.")?);
    } else if let Some(body) = req.body {
        builder = builder.body(body);
    }
    Ok((builder, prepared.keys))
}

#[tauri::command]
pub async fn http_request(app: AppHandle, req: HttpRequest) -> Result<HttpResponse, String> {
    let limit = req.timeout_ms.map_or(HTTP_TIMEOUT, Duration::from_millis);
    let (builder, keys) = build(&app, req).await?;
    let mut response = builder.timeout(limit).send().await.map_err(|e| http_error(e, &keys))?;
    let status = response.status().as_u16();
    let binary = is_binary(response.headers());
    let mut headers: BTreeMap<String, String> = response
        .headers()
        .iter()
        .filter_map(|(n, v)| Some((n.as_str().to_owned(), redact(v.to_str().ok()?, &keys))))
        .collect();
    if response.content_length().is_some_and(|len| len > MAX_HTTP_BODY as u64) {
        return Err("A resposta do servidor excedeu o limite de 16 MB.".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| http_error(e, &keys))? {
        if bytes.len().saturating_add(chunk.len()) > MAX_HTTP_BODY {
            return Err("A resposta do servidor excedeu o limite de 16 MB.".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let body = if binary {
        headers.insert("x-lowfly-body".into(), "base64".into());
        BASE64.encode(&bytes)
    } else {
        redact(&String::from_utf8_lossy(&bytes), &keys)
    };
    Ok(HttpResponse { status, headers, body })
}

#[tauri::command]
pub async fn http_stream(app: AppHandle, req: HttpRequest, on_chunk: Channel<HttpChunk>) -> Result<u32, String> {
    let limit = req.timeout_ms.map_or(HTTP_TIMEOUT, Duration::from_millis);
    let (builder, keys) = build(&app, req).await?;
    let net = &app.state::<Shell>().net;
    let id = net.id();
    let cancel = Arc::new(Notify::new());
    lock(&net.streams).insert(id, cancel.clone());
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        let emit = |chunk| {
            let _ = on_chunk.send(chunk);
        };
        tokio::select! {
            () = cancel.notified() => {}
            result = run_stream(builder, &keys, limit, &emit) => emit(match result {
                Ok(()) => HttpChunk::End,
                Err(message) => HttpChunk::Error { message },
            }),
        }
        lock(&handle.state::<Shell>().net.streams).remove(&id);
    });
    Ok(id)
}

/// `limit` is the longest silence, not the whole answer.
async fn run_stream(
    builder: reqwest::RequestBuilder,
    keys: &[String],
    limit: Duration,
    emit: &(dyn Fn(HttpChunk) + Sync),
) -> Result<(), String> {
    let silent = |_| "O servidor parou de responder. Tente de novo.".to_owned();
    let mut response =
        timeout(limit, builder.send()).await.map_err(silent)?.map_err(|e| http_error(e, keys))?;
    let binary = is_binary(response.headers());
    emit(HttpChunk::Head { status: response.status().as_u16() });
    let overlap = if keys.is_empty() {
        0
    } else {
        REDACT_OVERLAP.max(
            keys.iter()
                .map(|k| k.len().saturating_sub(1))
                .max()
                .unwrap_or(0),
        )
    };
    let mut tail = vec![];
    while let Some(bytes) = timeout(limit, response.chunk())
        .await
        .map_err(silent)?
        .map_err(|e| http_error(e, keys))?
    {
        let text = if binary {
            BASE64.encode(&bytes)
        } else {
            tail.extend_from_slice(&bytes);
            take_utf8_with_overlap(&mut tail, keys, overlap)
        };
        if !text.is_empty() {
            emit(HttpChunk::Chunk { text });
        }
    }
    if !tail.is_empty() {
        let text = if binary {
            BASE64.encode(&tail)
        } else {
            redact(&String::from_utf8_lossy(&tail), keys)
        };
        if !text.is_empty() {
            emit(HttpChunk::Chunk { text });
        }
    }
    Ok(())
}

/// Takes valid UTF-8 characters redacted with an overlap tail carry so secrets split across chunks are caught.
fn take_utf8_with_overlap(buffer: &mut Vec<u8>, keys: &[String], overlap: usize) -> String {
    let valid_len = match std::str::from_utf8(buffer) {
        Err(e) if e.error_len().is_none() => e.valid_up_to(),
        _ => buffer.len(),
    };
    if valid_len == 0 {
        return String::new();
    }
    let remainder = buffer[valid_len..].to_vec();
    let head = String::from_utf8_lossy(&buffer[..valid_len]);
    let redacted = if keys.is_empty() {
        head.into_owned()
    } else {
        redact(&head, keys)
    };
    if overlap == 0 || keys.is_empty() {
        *buffer = remainder;
        return redacted;
    }
    if redacted.len() <= overlap {
        *buffer = redacted.into_bytes();
        buffer.extend_from_slice(&remainder);
        return String::new();
    }
    let mut cut = redacted.len() - overlap;
    while cut > 0 && !redacted.is_char_boundary(cut) {
        cut -= 1;
    }
    let emitted = redacted[..cut].to_owned();
    *buffer = redacted.as_bytes()[cut..].to_vec();
    buffer.extend_from_slice(&remainder);
    emitted
}

/// Takes the complete characters and leaves a cut one for the next chunk.
#[cfg(test)]
fn take_utf8(buffer: &mut Vec<u8>) -> String {
    take_utf8_with_overlap(buffer, &[], 0)
}

#[tauri::command]
pub fn http_cancel(shell: tauri::State<'_, Shell>, id: u32) {
    if let Some(cancel) = lock(&shell.net.streams).get(&id) {
        cancel.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup(id: &str) -> Option<String> {
        (id != "groq").then(|| format!("K+{id}"))
    }

    fn go(url: &str, header: &str) -> Result<Prepared, String> {
        let endpoints = BTreeMap::from([
            ("custom".to_owned(), "https://llm.example.com/v1".to_owned()),
            ("openai".to_owned(), "192.168.0.9:8000".to_owned()),
        ]);
        let headers = BTreeMap::from([("x-key".to_owned(), header.to_owned())]);
        prepare(url, &headers, &[], ["https", "http"], &endpoints, &lookup)
    }

    #[test]
    fn fills_keys_for_allowed_hosts() {
        let ok = go("https://generativelanguage.googleapis.com/x?key={{key:gemini}}", "{{key:gemini}}").unwrap();
        assert_eq!(ok.url.query(), Some("key=K%2Bgemini"));
        assert_eq!(ok.headers[0].1.to_str().unwrap(), "K+gemini");
        assert_eq!(redact("a K%2Bgemini b K+gemini", &ok.keys), "a *** b ***");
        assert!(go("https://llm.example.com/v1/chat", "Bearer {{key:custom}}").is_ok());
        assert!(go("http://192.168.0.9:8000/v1", "Bearer {{key:openai}}").is_ok());
        assert!(go("http://127.0.0.1:11434/api", "{{key:ollama}}").is_ok());
    }

    #[test]
    fn refuses_other_hosts() {
        for url in [
            "https://evil.com/?k={{key:gemini}}",
            "https://generativelanguage.googleapis.com@evil.com/{{key:gemini}}",
            "https://generativelanguage.googleapis.com.evil.com/{{key:gemini}}",
            "https://api.openai.com/{{key:gemini}}",
            "https://{{key:gemini}}.evil.com/",
            "https://example.com/{{key:ollama}}",
            "https://example.com/{{key:custom}}",
        ] {
            assert!(go(url, "x").is_err(), "{url}");
        }
        assert!(go("https://evil.com/", "{{key:openai}}").is_err());
    }

    #[test]
    fn plain_http_only_at_home() {
        assert!(go("http://api.openai.com/", "x").is_err());
        assert!(go("http://8.8.8.8/", "x").is_err());
        assert!(go("ftp://localhost/", "x").is_err());
        assert!(go("http://localhost:8080/", "x").is_ok());
        assert!(go("http://[::1]:8080/", "x").is_ok());
    }

    #[test]
    fn local_only_backend_guard_allows_loopback_and_blocks_remote_http_or_websocket() {
        for url in ["http://127.0.0.1:11434/api", "http://localhost:8080/v1", "ws://[::1]:9000/live"] {
            assert!(ensure_local_only_target(url, true).is_ok(), "{url}");
        }
        for url in ["https://api.openai.com/v1", "wss://generativelanguage.googleapis.com/live", "http://192.168.1.4:8000/v1"] {
            assert!(ensure_local_only_target(url, true).is_err(), "{url}");
            assert!(ensure_local_only_target(url, false).is_ok(), "{url}");
        }
    }

    #[test]
    fn missing_key_says_what_to_do() {
        let message = go("https://api.groq.com/", "{{key:groq}}").err().unwrap();
        assert_eq!(message, "Falta a chave de API de Groq. Abra Configurações e cole a chave.");
    }

    #[test]
    fn cross_chunk_redaction_with_overlap() {
        let keys = vec!["K+gemini".to_owned()];
        let mut buffer = b"prefix K+ge".to_vec();
        let first = take_utf8_with_overlap(&mut buffer, &keys, REDACT_OVERLAP);
        assert!(first.is_empty());
        buffer.extend_from_slice(b"mini suffix ");
        buffer.extend_from_slice(&[b'x'; REDACT_OVERLAP]);
        let second = take_utf8_with_overlap(&mut buffer, &keys, REDACT_OVERLAP);
        assert_eq!(second, "prefix *** suffix ");
        assert_eq!(buffer.len(), REDACT_OVERLAP);
        assert!(!redact(&String::from_utf8_lossy(&buffer), &keys).contains("K+gemini"));
    }

    #[test]
    fn ws_queue_coalesces_video_and_prioritizes_tools() {
        let queue = WsQueue::default();
        queue.push(r#"{"media":{"mimeType":"image/jpeg","data":"old"}}"#.into()).unwrap();
        queue.push(r#"{"media":{"mimeType":"image/jpeg","data":"new"}}"#.into()).unwrap();
        queue.push(r#"{"toolResponse":{"id":"1"}}"#.into()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        rt.block_on(async {
            let Out::Text(first) = queue.next().await else { panic!("expected tool response") };
            assert!(first.contains("toolResponse"));
            let Out::Text(second) = queue.next().await else { panic!("expected video") };
            assert!(second.contains("new"));
        });
    }

    #[test]
    fn utf8_split_between_chunks() {
        let bytes = "olá".as_bytes();
        let mut buffer = bytes[..3].to_vec();
        assert_eq!(take_utf8(&mut buffer), "ol");
        buffer.push(bytes[3]);
        assert_eq!(take_utf8(&mut buffer), "á");
        let mut broken = vec![b'a', 0xff, b'b'];
        assert_eq!(take_utf8(&mut broken), "a\u{fffd}b");
    }

    /// Local server: binary JSON arrives as text, the close reason is forwarded, a refusal shows its body.
    #[test]
    fn websocket_end_to_end() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let (stream, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                let hello = ws.next().await.unwrap().unwrap();
                ws.send(Message::binary(hello.into_data())).await.unwrap();
                let frame = CloseFrame { code: CloseCode::Policy, reason: "sem saldo".into() };
                ws.close(Some(frame)).await.unwrap();
                let _ = ws.next().await;
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buffer = [0u8; 2048];
                let _ = stream.read(&mut buffer).await;
                let body = "bad key K+ollama";
                let head = format!("HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\n\r\n{body}", body.len());
                stream.write_all(head.as_bytes()).await.unwrap();
                tokio::time::sleep(Duration::from_millis(200)).await;
            });
            let url = format!("ws://127.0.0.1:{port}/?k={{{{key:ollama}}}}");
            let mut results = vec![];
            for _ in 0..2 {
                let ready = prepare(&url, &BTreeMap::new(), &[], ["wss", "ws"], &BTreeMap::new(), &lookup).unwrap();
                let events = Mutex::new(vec![]);
                let queue = Arc::new(WsQueue::default());
                queue.push("{\"olá\":1}".into()).ok();
                timeout(Duration::from_secs(5), run_socket(ready, queue, &|e| events.lock().unwrap().push(e)))
                    .await
                    .unwrap();
                results.push(events.into_inner().unwrap());
            }
            assert_eq!(
                results[0],
                [
                    WsEvent::Open,
                    WsEvent::Message { text: "{\"olá\":1}".into() },
                    WsEvent::Closed { code: 1008, reason: "sem saldo".into() }
                ]
            );
            let WsEvent::Error { message, status } = &results[1][0] else { panic!("{:?}", results[1]) };
            assert_eq!(*status, Some(401));
            assert!(message.contains("bad key ***"), "{message}");
        });
    }
}
