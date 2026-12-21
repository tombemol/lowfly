use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream, ToSocketAddrs},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use tauri::{Manager, RunEvent};

const PROCESS_POLL: Duration = Duration::from_millis(25);
const WORKER_CONNECT_TIMEOUT: Duration = Duration::from_millis(200);
static DAEMON_STARTING: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WorkerStatus {
    name: String,
    endpoint: String,
    state: String,
    latency_ms: Option<u64>,
    binary_exists: bool,
    model_exists: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderInfo {
    name: String,
    kind: String,
    model: Option<String>,
    endpoint: Option<String>,
    language: Option<String>,
    credential_name: Option<String>,
    credential_configured: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RecentTurn {
    role: String,
    text: String,
    timestamp: Option<String>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct LogNotice {
    level: String,
    text: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DashboardState {
    lowfly_available: bool,
    config_exists: bool,
    daemon_running: bool,
    daemon_starting: bool,
    session_state: String,
    execution_mode: String,
    muted: bool,
    active_route: Option<String>,
    hud_anchor: String,
    hud_style: String,
    locale: String,
    providers: Vec<ProviderInfo>,
    workers: Vec<WorkerStatus>,
    credentials: Vec<String>,
    history: Vec<RecentTurn>,
    notices: Vec<LogNotice>,
    runtime_dir: String,
    available_whisper_models: Vec<String>,
    selected_whisper_model: Option<String>,
    whisper_binary_exists: bool,
    whisper_model_exists: bool,
    llama_binary_exists: bool,
    llama_model_exists: bool,
    config_path: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct OllamaModel {
    name: String,
    size_bytes: Option<u64>,
}

struct ProcessResult {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

pub fn run() {
    let port_file = desktop_port_file();
    if focus_existing_instance(&port_file) {
        return;
    }

    let listener = bind_desktop_listener(&port_file);
    let cleanup_file = port_file.clone();
    let listener_port = listener
        .as_ref()
        .and_then(|(listener, _)| listener.local_addr().ok().map(|a| a.port()));

    tauri::Builder::default()
        .setup(move |app| {
            if let Some((listener, port_file)) = listener {
                let handle = app.handle().clone();
                thread::spawn(move || desktop_listener_loop(listener, port_file, handle));
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_dashboard_state,
            start_daemon,
            stop_daemon,
            pause_session,
            resume_session,
            toggle_mute,
            send_text_command,
            run_doctor,
            list_ollama_models,
            save_local_rx580_config,
            save_api_provider_config,
            save_ui_safety_settings,
            clean_partial_recordings,
            create_desktop_shortcut,
        ])
        .build(tauri::generate_context!())
        .expect("falha ao iniciar o LowFly Desktop")
        .run(move |_app, event| {
            if matches!(event, RunEvent::Exit)
                && let Some(port) = listener_port
                && fs::read_to_string(&cleanup_file)
                    .ok()
                    .and_then(|value| value.trim().parse::<u16>().ok())
                    == Some(port)
            {
                let _ = fs::remove_file(&cleanup_file);
            }
        });
}

fn home_dir() -> Option<PathBuf> {
    env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(PathBuf::from))
}

fn config_dir() -> PathBuf {
    env::var_os("LOWFLY_HOME")
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|home| home.join(".config").join("lowfly")))
        .unwrap_or_else(|| PathBuf::from(".config").join("lowfly"))
}

fn desktop_port_file() -> PathBuf {
    config_dir().join("run").join("desktop-ui.port")
}

fn focus_existing_instance(port_file: &Path) -> bool {
    let Some(port) = fs::read_to_string(port_file)
        .ok()
        .and_then(|value| value.trim().parse::<u16>().ok())
    else {
        return false;
    };
    let Ok(mut stream) = TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(400),
    ) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    if stream.write_all(b"SHOW\n").is_err() {
        return false;
    }
    let mut response = [0_u8; 16];
    stream
        .read(&mut response)
        .is_ok_and(|count| response[..count].starts_with(b"OK"))
}

fn bind_desktop_listener(port_file: &Path) -> Option<(TcpListener, PathBuf)> {
    let listener = TcpListener::bind("127.0.0.1:0").ok()?;
    let port = listener.local_addr().ok()?.port();
    let parent = port_file.parent()?;
    fs::create_dir_all(parent).ok()?;
    fs::write(port_file, format!("{port}\n")).ok()?;
    Some((listener, port_file.to_path_buf()))
}

fn desktop_listener_loop(listener: TcpListener, _port_file: PathBuf, app: tauri::AppHandle) {
    for incoming in listener.incoming() {
        let Ok(mut stream) = incoming else { continue };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let mut line = String::new();
        let is_show = BufReader::new(&mut stream)
            .read_line(&mut line)
            .is_ok_and(|_| line.trim() == "SHOW");
        if is_show {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
            let _ = stream.write_all(b"OK\n");
        } else {
            let _ = stream.write_all(b"NO\n");
        }
    }
}

fn lowfly_binary() -> Option<PathBuf> {
    if let Some(path) = env::var_os("LOWFLY_BIN").map(PathBuf::from)
        && path.is_file()
    {
        return Some(path);
    }
    let executable = env::current_exe().ok()?;
    if let Some(parent) = executable.parent() {
        let sibling = parent.join("lowfly.exe");
        if sibling.is_file() {
            return Some(sibling);
        }
    }
    for ancestor in executable.ancestors() {
        for profile in ["release", "debug"] {
            let candidate = ancestor
                .join("apps")
                .join("lowfly")
                .join("target")
                .join(profile)
                .join("lowfly.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn runtime_dir() -> PathBuf {
    if let Some(path) = env::var_os("LOWFLY_RUNTIME_DIR").map(PathBuf::from) {
        return path;
    }
    let preferred = PathBuf::from(r"E:\lowfly-runtime");
    if preferred.is_dir() {
        preferred
    } else {
        config_dir().join("runtime")
    }
}

fn config_path() -> PathBuf {
    if let Some(path) = env::var_os("LOWFLY_CONFIG").map(PathBuf::from) {
        return path;
    }
    let preferred = config_dir().join("lowfly.toml");
    if preferred.is_file() {
        return preferred;
    }
    preferred
}

fn make_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    command
}

fn run_process(
    mut command: Command,
    timeout: Duration,
    stdin_data: Option<&[u8]>,
) -> Result<ProcessResult, String> {
    command
        .stdin(if stdin_data.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| format!("Não foi possível iniciar o processo: {error}"))?;
    if let Some(input) = stdin_data
        && let Some(mut stdin) = child.stdin.take()
    {
        stdin
            .write_all(input)
            .map_err(|error| format!("Não foi possível enviar a entrada protegida: {error}"))?;
    }
    let stdout = child
        .stdout
        .take()
        .ok_or("Saída do processo indisponível")?;
    let stderr = child
        .stderr
        .take()
        .ok_or("Erros do processo indisponíveis")?;
    let stdout_reader = thread::spawn(move || read_capped(stdout, 2 * 1024 * 1024));
    let stderr_reader = thread::spawn(move || read_capped(stderr, 64 * 1024));
    let status = wait_with_timeout(&mut child, timeout)?;
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    Ok(ProcessResult {
        status,
        stdout,
        stderr,
    })
}

fn read_capped(mut reader: impl Read, limit: usize) -> Vec<u8> {
    let mut output = Vec::new();
    let mut buffer = [0_u8; 8192];
    while let Ok(count) = reader.read(&mut buffer) {
        if count == 0 {
            break;
        }
        let available = limit.saturating_sub(output.len());
        output.extend_from_slice(&buffer[..count.min(available)]);
    }
    output
}

fn wait_with_timeout(child: &mut Child, timeout: Duration) -> Result<ExitStatus, String> {
    let started = Instant::now();
    loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|error| format!("Não foi possível consultar o processo: {error}"))?
        {
            return Ok(status);
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err("O comando LowFly excedeu o tempo limite.".into());
        }
        thread::sleep(PROCESS_POLL);
    }
}

fn run_cli(
    args: &[&str],
    timeout: Duration,
    stdin_data: Option<&[u8]>,
) -> Result<ProcessResult, String> {
    let binary = lowfly_binary().ok_or_else(|| "Não encontrei lowfly.exe. Defina LOWFLY_BIN ou instale o executável ao lado do LowFly Desktop.".to_string())?;
    let mut command = make_command(binary);
    command
        .arg("--config")
        .arg(config_path())
        .arg("--locale")
        .arg("pt-BR")
        .arg("--json")
        .args(args);
    run_process(command, timeout, stdin_data)
}

fn result_json(result: &ProcessResult) -> Option<Value> {
    serde_json::from_slice(&result.stdout).ok()
}

fn command_message(result: &ProcessResult) -> String {
    let stderr = String::from_utf8_lossy(&result.stderr).trim().to_owned();
    if !stderr.is_empty() {
        return stderr.chars().take(600).collect();
    }
    String::from_utf8_lossy(&result.stdout)
        .trim()
        .chars()
        .take(600)
        .collect()
}

fn run_cli_success(args: &[&str], timeout: Duration) -> Result<ProcessResult, String> {
    let result = run_cli(args, timeout, None)?;
    if result.status.success() {
        Ok(result)
    } else {
        Err(command_message(&result).if_empty("O comando LowFly não foi concluído."))
    }
}

trait EmptyFallback {
    fn if_empty(self, fallback: &str) -> String;
}

impl EmptyFallback for String {
    fn if_empty(self, fallback: &str) -> String {
        if self.is_empty() {
            fallback.into()
        } else {
            self
        }
    }
}

fn value_string(value: Option<&Value>, fallback: &str) -> String {
    value.and_then(Value::as_str).unwrap_or(fallback).to_owned()
}

fn parse_toml_sections(source: &str) -> BTreeMap<String, BTreeMap<String, String>> {
    let mut sections = BTreeMap::<String, BTreeMap<String, String>>::new();
    let mut current = String::new();
    for line in source.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            current = line[1..line.len() - 1].trim().to_owned();
            sections.entry(current.clone()).or_default();
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            let value = value.trim();
            sections
                .entry(current.clone())
                .or_default()
                .insert(key.trim().to_owned(), toml_value(value));
        }
    }
    sections
}

fn toml_value(value: &str) -> String {
    let without_comment = strip_toml_comment(value).trim();
    if (without_comment.starts_with('"') && without_comment.ends_with('"'))
        || (without_comment.starts_with('\'') && without_comment.ends_with('\''))
    {
        without_comment[1..without_comment.len() - 1].to_owned()
    } else {
        without_comment.to_owned()
    }
}

fn strip_toml_comment(value: &str) -> &str {
    let mut quote = None;
    let mut escaped = false;
    for (index, character) in value.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' if quote == Some('"') => escaped = true,
            '"' if quote.is_none() => quote = Some('"'),
            '\'' if quote.is_none() => quote = Some('\''),
            '"' | '\'' if quote == Some(character) => quote = None,
            '#' if quote.is_none() => return &value[..index],
            _ => {}
        }
    }
    value
}

fn config_text() -> String {
    fs::read_to_string(config_path()).unwrap_or_default()
}

fn config_value<'a>(
    sections: &'a BTreeMap<String, BTreeMap<String, String>>,
    section: &str,
    key: &str,
) -> Option<&'a str> {
    sections.get(section)?.get(key).map(String::as_str)
}

fn clean_endpoint(value: &str) -> String {
    let value = value.split('?').next().unwrap_or(value);
    let Some((scheme, rest)) = value.split_once("://") else {
        return value.to_owned();
    };
    let authority_end = rest.find('/').unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let host = authority.rsplit('@').next().unwrap_or(authority);
    format!("{scheme}://{host}{}", &rest[authority_end..])
}

fn credential_names() -> Vec<String> {
    let Ok(output) = run_cli(&["credential", "list"], Duration::from_secs(2), None) else {
        return Vec::new();
    };
    let Some(value) = result_json(&output) else {
        return Vec::new();
    };
    let values = value
        .get("credentials")
        .and_then(Value::as_array)
        .or_else(|| value.as_array());
    values
        .into_iter()
        .flatten()
        .filter_map(|item| {
            item.as_str()
                .map(str::to_owned)
                .or_else(|| item.get("name").and_then(Value::as_str).map(str::to_owned))
        })
        .collect()
}

fn providers_from_config(
    sections: &BTreeMap<String, BTreeMap<String, String>>,
    credentials: &[String],
) -> Vec<ProviderInfo> {
    sections
        .iter()
        .filter_map(|(section, values)| {
            let name = section.strip_prefix("providers.")?;
            let kind = values
                .get("kind")
                .cloned()
                .unwrap_or_else(|| "desconhecido".into());
            let credential_name = values
                .get("api_key_env")
                .or_else(|| values.get("credential_name"))
                .cloned();
            let credential_configured = credential_name.as_ref().is_some_and(|key| {
                credentials
                    .iter()
                    .any(|credential| credential.eq_ignore_ascii_case(key))
                    || env::var(key).is_ok_and(|value| !value.is_empty())
            });
            Some(ProviderInfo {
                name: name.to_owned(),
                kind,
                model: values.get("model").cloned(),
                endpoint: values
                    .get("endpoint")
                    .map(|endpoint| clean_endpoint(endpoint)),
                language: values.get("language").cloned(),
                credential_name,
                credential_configured,
            })
        })
        .collect()
}

fn worker_status(name: &str, endpoint: &str, binary: &Path, model: &Path) -> WorkerStatus {
    let (state, latency_ms) = match probe_endpoint(endpoint) {
        Some(latency) => ("pronto".to_owned(), Some(latency)),
        None if binary.is_file() && model.is_file() => ("iniciando".to_owned(), None),
        None => ("offline".to_owned(), None),
    };
    WorkerStatus {
        name: name.into(),
        endpoint: endpoint.into(),
        state,
        latency_ms,
        binary_exists: binary.is_file(),
        model_exists: model.is_file(),
    }
}

fn configured_runtime_path(
    runtime: &Path,
    sections: &BTreeMap<String, BTreeMap<String, String>>,
    section: &str,
    key: &str,
    fallbacks: &[&str],
) -> PathBuf {
    let configured = config_value(sections, section, key).map(PathBuf::from);
    match configured {
        Some(path) if path.is_absolute() => path,
        Some(path) => runtime.join(path),
        None => fallbacks
            .iter()
            .map(|relative| runtime.join(relative))
            .find(|candidate| candidate.is_file())
            .unwrap_or_else(|| runtime.join(fallbacks[0])),
    }
}

fn find_runtime_models(runtime: &Path, extension: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for dir in [
        runtime.to_path_buf(),
        runtime.join("models"),
        runtime.join("whisper"),
        runtime.join("llama").join("models"),
    ] {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
                continue;
            };
            if extension.eq_ignore_ascii_case("gguf")
                && name.to_ascii_lowercase().starts_with("mmproj")
            {
                continue;
            }
            if path
                .extension()
                .and_then(|value| value.to_str())
                .is_some_and(|value| value.eq_ignore_ascii_case(extension))
            {
                paths.push(path);
            }
        }
    }
    paths.sort();
    paths.dedup();
    if extension.eq_ignore_ascii_case("bin") {
        let preferred = [
            "ggml-large-v3-turbo-q5_0.bin",
            "ggml-small-q5_1.bin",
            "ggml-base-q5_1.bin",
        ];
        paths.sort_by_key(|path| {
            let name = path
                .file_name()
                .and_then(|v| v.to_str())
                .unwrap_or_default();
            preferred
                .iter()
                .position(|p| p.eq_ignore_ascii_case(name))
                .unwrap_or(preferred.len())
        });
    }
    paths
}

fn find_runtime_model(runtime: &Path, extension: &str) -> Option<PathBuf> {
    find_runtime_models(runtime, extension).into_iter().next()
}

fn resolve_whisper_model_path(runtime: &Path, name: &str) -> Option<PathBuf> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let direct = PathBuf::from(trimmed);
    if direct.is_absolute() && direct.is_file() {
        return Some(direct);
    }
    for base in [runtime.join("models"), runtime.to_path_buf(), runtime.join("whisper")] {
        let candidate = base.join(trimmed);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn probe_endpoint(url: &str) -> Option<u64> {
    let rest = url.strip_prefix("http://")?;
    let (authority, path) = match rest.split_once('/') {
        Some((host, path)) => (host, format!("/{path}")),
        None => (rest, "/health".to_owned()),
    };
    let address = authority.to_socket_addrs().ok()?.next()?;
    let started = Instant::now();
    let mut stream = TcpStream::connect_timeout(&address, WORKER_CONNECT_TIMEOUT).ok()?;
    stream.set_read_timeout(Some(WORKER_CONNECT_TIMEOUT)).ok()?;
    stream
        .set_write_timeout(Some(WORKER_CONNECT_TIMEOUT))
        .ok()?;
    let request = format!("GET {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).ok()?;
    let mut status = String::new();
    BufReader::new(stream).read_line(&mut status).ok()?;
    if !(status.contains(" 200 ") || status.ends_with(" 200")) {
        return None;
    }
    Some(started.elapsed().as_millis().min(u64::MAX as u128) as u64)
}

fn recent_history(directory: &Path) -> Vec<RecentTurn> {
    let mut files = fs::read_dir(directory)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("history-") && name.ends_with(".jsonl"))
        })
        .collect::<Vec<_>>();
    files.sort();
    let mut turns = Vec::new();
    for path in files.into_iter().rev().take(5).rev() {
        let Ok(content) = fs::read_to_string(path) else {
            continue;
        };
        let lines = content.lines().rev().take(30).collect::<Vec<_>>();
        for line in lines.into_iter().rev() {
            let Ok(value) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if let Some(turn) = turn_from_value(&value) {
                turns.push(turn);
            }
        }
    }
    turns
        .into_iter()
        .rev()
        .take(20)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

fn turn_from_value(value: &Value) -> Option<RecentTurn> {
    let (role, text) = if let (Some(role), Some(text)) = (
        value
            .get("role")
            .or_else(|| value.get("speaker"))
            .and_then(Value::as_str),
        value
            .get("text")
            .or_else(|| value.get("content"))
            .or_else(|| value.get("message"))
            .and_then(Value::as_str),
    ) {
        (role.to_owned(), text.to_owned())
    } else {
        let state = value.get("state").and_then(Value::as_str)?;
        let turn = value
            .get("turn_id")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        let elapsed = value
            .get("elapsed_ms")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        let action_count = value
            .get("steps")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        (
            "Sessão".into(),
            format!("Turno {turn} · {state} · {action_count} ação(ões) · {elapsed} ms"),
        )
    };
    if text.trim().is_empty() {
        return None;
    }
    let timestamp = value
        .get("timestamp")
        .or_else(|| value.get("createdAt"))
        .or_else(|| value.get("created_at"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            value
                .get("timestamp_ms")
                .and_then(Value::as_u64)
                .map(|milliseconds| milliseconds.to_string())
        });
    Some(RecentTurn {
        role,
        text: text.chars().take(1200).collect(),
        timestamp,
    })
}

fn recent_notices(path: &Path) -> Vec<LogNotice> {
    let Ok(content) = fs::read_to_string(path) else {
        return Vec::new();
    };
    content
        .lines()
        .rev()
        .filter_map(|line| {
            let lower = line.to_ascii_lowercase();
            let level = if lower.contains("error") || lower.contains(" erro") {
                "erro"
            } else if lower.contains("warn") || lower.contains("aviso") {
                "aviso"
            } else {
                return None;
            };
            Some(LogNotice {
                level: level.into(),
                text: line.chars().take(500).collect(),
            })
        })
        .take(12)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

fn unwrap_status_payload(value: &Value) -> &Value {
    value.get("status").unwrap_or(value)
}

fn status_parts<'a>(
    session_json: Option<&'a Value>,
    daemon_json: Option<&'a Value>,
) -> (&'a Value, Option<&'a Value>, Option<String>) {
    let session_root = session_json.map(unwrap_status_payload);
    let daemon_root = daemon_json.map(unwrap_status_payload);
    let session_obj = session_root
        .and_then(|value| value.get("session"))
        .unwrap_or_else(|| session_root.unwrap_or(&Value::Null));
    let settings = session_root
        .and_then(|value| value.get("settings"))
        .or_else(|| daemon_root.and_then(|value| value.get("settings")));
    let route = session_root
        .and_then(|value| {
            value
                .get("activeRoute")
                .or_else(|| value.get("active_route"))
        })
        .or_else(|| {
            daemon_root.and_then(|value| {
                value
                    .get("activeRoute")
                    .or_else(|| value.get("active_route"))
            })
        })
        .and_then(Value::as_str)
        .map(str::to_owned);
    (session_obj, settings, route)
}

fn dashboard_state() -> DashboardState {
    let binary = lowfly_binary();
    let config = config_path();
    let runtime = runtime_dir();
    let raw_config = fs::read_to_string(&config).unwrap_or_default();
    let sections = parse_toml_sections(&raw_config);
    let credentials = credential_names();
    let daemon_result = run_cli(&["daemon", "status"], Duration::from_millis(900), None).ok();
    let session_result = run_cli(&["session", "status"], Duration::from_millis(900), None).ok();
    let daemon_json = daemon_result.as_ref().and_then(result_json);
    let session_json = session_result
        .as_ref()
        .and_then(result_json)
        .or_else(|| daemon_json.clone());
    let running = daemon_result
        .as_ref()
        .is_some_and(|result| result.status.success());
    let (session_obj, settings, route) =
        status_parts(session_json.as_ref(), daemon_json.as_ref());
    let route = route.or_else(|| config_value(&sections, "routing", "brain").map(str::to_owned));
    let providers = providers_from_config(&sections, &credentials);
    let whisper_binary = configured_runtime_path(
        &runtime,
        &sections,
        "sidecars",
        "whisper_server",
        &["whisper/whisper-server.exe", "whisper-server.exe"],
    );
    let whisper_candidates = find_runtime_models(&runtime, "bin");
    let available_whisper_models = whisper_candidates
        .iter()
        .filter_map(|path| path.file_name().and_then(|v| v.to_str()).map(str::to_owned))
        .collect::<Vec<_>>();
    let whisper_model = configured_runtime_path(
        &runtime,
        &sections,
        "sidecars",
        "whisper_model",
        &[
            "models/ggml-large-v3-turbo-q5_0.bin",
            "models/ggml-small-q5_1.bin",
            "models/ggml-base-q5_1.bin",
            "ggml-small-q5_1.bin",
        ],
    );
    let whisper_model = if whisper_model.is_file() {
        whisper_model
    } else {
        whisper_candidates.into_iter().next().unwrap_or(whisper_model)
    };
    let selected_whisper_model = whisper_model
        .is_file()
        .then(|| {
            whisper_model
                .file_name()
                .and_then(|v| v.to_str())
                .map(str::to_owned)
        })
        .flatten();
    let llama_binary = configured_runtime_path(
        &runtime,
        &sections,
        "sidecars",
        "llama_server",
        &["llama/llama-server.exe", "llama-server.exe"],
    );
    let llama_model = configured_runtime_path(
        &runtime,
        &sections,
        "sidecars",
        "llama_model",
        &[
            "llama/models/Qwen3VL-2B-Instruct-Q4_K_M.gguf",
            "models/Qwen3VL-2B-Instruct-Q4_K_M.gguf",
            "Qwen3VL-2B-Instruct-Q4_K_M.gguf",
        ],
    );
    let llama_model = if llama_model.is_file() {
        llama_model
    } else {
        find_runtime_model(&runtime, "gguf").unwrap_or(llama_model)
    };
    let whisper_endpoint = config_value(&sections, "providers.whisper", "endpoint")
        .map(clean_endpoint)
        .map(|ep| {
            let trimmed = ep.trim_end_matches('/');
            let base = trimmed.strip_suffix("/v1").unwrap_or(trimmed);
            format!("{base}/health")
        })
        .unwrap_or_else(|| "http://127.0.0.1:8080/health".into());
    let llama_endpoint = config_value(&sections, "providers.local_vlm", "endpoint")
        .map(clean_endpoint)
        .map(|ep| {
            let trimmed = ep.trim_end_matches('/');
            let base = trimmed.strip_suffix("/v1").unwrap_or(trimmed);
            format!("{base}/health")
        })
        .unwrap_or_else(|| "http://127.0.0.1:8081/health".into());
    let workers = vec![
        worker_status(
            "Whisper",
            &whisper_endpoint,
            &whisper_binary,
            &whisper_model,
        ),
        worker_status(
            "llama.cpp",
            &llama_endpoint,
            &llama_binary,
            &llama_model,
        ),
        worker_status(
            "Ollama",
            "http://127.0.0.1:11434/api/tags",
            &PathBuf::new(),
            &PathBuf::new(),
        ),
    ];
    let history = recent_history(&config_dir().join("telemetry"));
    let notices = recent_notices(&config_dir().join("run").join("daemon.log"));
    if running {
        DAEMON_STARTING.store(false, Ordering::Release);
    }
    DashboardState {
        lowfly_available: binary.is_some(),
        config_exists: config.is_file(),
        daemon_running: running,
        daemon_starting: !running && DAEMON_STARTING.load(Ordering::Acquire),
        session_state: value_string(
            session_obj.get("state"),
            if running { "ready" } else { "terminated" },
        ),
        execution_mode: value_string(
            settings.and_then(|value| value.get("mode")),
            config_value(&sections, "control", "execution_mode").unwrap_or("standard"),
        ),
        muted: settings
            .and_then(|value| value.get("muted"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        active_route: route,
        hud_anchor: value_string(
            settings.and_then(|value| value.get("hudAnchor").or_else(|| value.get("hud_anchor"))),
            config_value(&sections, "ui", "hud_anchor").unwrap_or("top-right"),
        ),
        hud_style: value_string(
            settings.and_then(|value| value.get("hudStyle").or_else(|| value.get("hud_style"))),
            config_value(&sections, "ui", "hud_style").unwrap_or("pill"),
        ),
        locale: value_string(
            settings.and_then(|value| value.get("locale")),
            config_value(&sections, "ui", "locale").unwrap_or("pt-BR"),
        ),
        providers,
        workers,
        credentials,
        history,
        notices,
        runtime_dir: runtime.display().to_string(),
        available_whisper_models,
        selected_whisper_model,
        whisper_binary_exists: whisper_binary.is_file(),
        whisper_model_exists: whisper_model.is_file(),
        llama_binary_exists: llama_binary.is_file(),
        llama_model_exists: llama_model.is_file(),
        config_path: config.display().to_string(),
    }
}

#[tauri::command]
async fn get_dashboard_state() -> Result<DashboardState, String> {
    tauri::async_runtime::spawn_blocking(dashboard_state)
        .await
        .map_err(|error| error.to_string())
}

fn start_daemon_background() -> Result<(), String> {
    if lowfly_binary().is_none() {
        return Err("Não encontrei lowfly.exe.".into());
    }
    if !config_path().is_file() {
        return Err("Crie ou selecione um arquivo lowfly.toml antes de iniciar o serviço.".into());
    }
    DAEMON_STARTING.store(true, Ordering::Release);
    thread::spawn(|| {
        let _ = run_cli(&["daemon", "start"], Duration::from_secs(190), None);
        DAEMON_STARTING.store(false, Ordering::Release);
    });
    Ok(())
}

#[tauri::command]
async fn start_daemon() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(start_daemon_background)
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn stop_daemon() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(|| {
        run_cli_success(&["daemon", "stop"], Duration::from_secs(4)).map(|_| ())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn pause_session() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(|| {
        run_cli_success(&["session", "pause"], Duration::from_secs(4)).map(|_| ())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn resume_session() -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(|| {
        run_cli_success(&["session", "resume"], Duration::from_secs(4)).map(|_| ())
    })
    .await
    .map_err(|error| error.to_string())?
}

fn powershell(command: &str, timeout: Duration) -> Result<ProcessResult, String> {
    let mut process = make_command("powershell.exe");
    process.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        command,
    ]);
    run_process(process, timeout, None)
}

fn update_daemon_mute_script(muted: bool) -> String {
    let value = if muted { "0xc3" } else { "0xc2" };
    format!(
        "$ErrorActionPreference='Stop'; $sid=[System.Security.Principal.WindowsIdentity]::GetCurrent().User.Value; $pipe='deskdive-ipc-'+$sid; $b=New-Object 'System.Collections.Generic.List[byte]'; $put={{ param([string]$s) $x=[System.Text.Encoding]::UTF8.GetBytes($s); $b.Add([byte](0xa0 -bor $x.Length)); $b.AddRange($x) }}; $b.Add([byte]0x82); & $put 'protocol_version'; $b.Add([byte]2); & $put 'request'; $b.Add([byte]0x81); & $put 'update_settings'; $b.Add([byte]0x81); & $put 'muted'; $b.Add([byte]{value}); $data=$b.ToArray(); $client=New-Object System.IO.Pipes.NamedPipeClientStream('.', $pipe, [System.IO.Pipes.PipeDirection]::InOut); $client.Connect(800); $n=$data.Length; $head=[byte[]]@((($n -shr 24) -band 255), (($n -shr 16) -band 255), (($n -shr 8) -band 255), ($n -band 255)); $client.Write($head,0,4); $client.Write($data,0,$n); $client.Flush(); $replyHead=New-Object byte[] 4; $got=0; while($got -lt 4){{ $part=$client.Read($replyHead,$got,4-$got); if($part -le 0){{throw 'IPC sem resposta'}}; $got+=$part }}; $length=(([int]$replyHead[0] -shl 24) -bor ([int]$replyHead[1] -shl 16) -bor ([int]$replyHead[2] -shl 8) -bor [int]$replyHead[3]); if($length -gt 65536){{throw 'Resposta IPC inválida'}}; $reply=New-Object byte[] $length; $got=0; while($got -lt $length){{ $part=$client.Read($reply,$got,$length-$got); if($part -le 0){{throw 'IPC incompleto'}}; $got+=$part }}; $client.Dispose(); [Console]::Out.Write([Convert]::ToBase64String($reply))"
    )
}

fn update_daemon_mute(muted: bool) -> Result<(), String> {
    let script = update_daemon_mute_script(muted);
    let result = powershell(&script, Duration::from_secs(3))?;
    if !result.status.success() {
        return Err(command_message(&result).if_empty("Não foi possível atualizar o microfone."));
    }
    let encoded = String::from_utf8_lossy(&result.stdout).trim().to_owned();
    let reply = base64_decode(&encoded).ok_or("Resposta do controle de microfone inválida")?;
    let text = String::from_utf8_lossy(&reply);
    if text.contains("settings") {
        Ok(())
    } else if text.contains("error") {
        Err("O serviço recusou a alteração do microfone.".into())
    } else {
        Err("O serviço retornou uma resposta inesperada ao alterar o microfone.".into())
    }
}

fn base64_decode(input: &str) -> Option<Vec<u8>> {
    fn value(byte: u8) -> Option<u8> {
        match byte {
            b'A'..=b'Z' => Some(byte - b'A'),
            b'a'..=b'z' => Some(byte - b'a' + 26),
            b'0'..=b'9' => Some(byte - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let mut output = Vec::new();
    let mut buffer = 0_u32;
    let mut bits = 0_u8;
    for byte in input.bytes().filter(|byte| *byte != b'=') {
        buffer = (buffer << 6) | value(byte)? as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((buffer >> bits) as u8);
            buffer &= (1_u32 << bits).saturating_sub(1);
        }
    }
    Some(output)
}

#[tauri::command]
async fn toggle_mute() -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let state = dashboard_state();
        if !state.daemon_running {
            return Err("Inicie o LowFly antes de silenciar o microfone.".into());
        }
        let muted = !state.muted;
        update_daemon_mute(muted)?;
        Ok(muted)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn send_text_command(prompt: String) -> Result<Value, String> {
    let prompt = prompt.trim().to_owned();
    if prompt.is_empty() || prompt.chars().count() > 2000 {
        return Err("Digite um comando de até 2.000 caracteres.".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let result = run_cli(
            &["run", "--headless", "--text-only", "--prompt", &prompt],
            Duration::from_secs(120),
            None,
        )?;
        if result.status.success() {
            Ok(json!({"ok": true, "reply": String::from_utf8_lossy(&result.stdout).trim()}))
        } else {
            Err(command_message(&result).if_empty("O LowFly não conseguiu responder ao comando."))
        }
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn run_doctor(probe: bool) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let args = if probe {
            vec!["doctor", "--probe"]
        } else {
            vec!["doctor"]
        };
        let output = run_cli(&args, Duration::from_secs(45), None)?;
        result_json(&output)
            .ok_or_else(|| command_message(&output).if_empty("O diagnóstico não retornou JSON."))
    })
    .await
    .map_err(|error| error.to_string())?
}

fn http_get(url: &str) -> Result<String, String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or("O endpoint local precisa usar HTTP.")?;
    let (authority, path) = match rest.split_once('/') {
        Some((host, path)) => (host, format!("/{path}")),
        None => (rest, "/".to_owned()),
    };
    let address = authority
        .to_socket_addrs()
        .map_err(|error| error.to_string())?
        .next()
        .ok_or("Endereço local inválido")?;
    let mut stream = TcpStream::connect_timeout(&address, WORKER_CONNECT_TIMEOUT)
        .map_err(|_| "O servidor local não respondeu.".to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .map_err(|error| error.to_string())?;
    stream
        .write_all(
            format!("GET {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .map_err(|error| error.to_string())?;
    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .map_err(|error| error.to_string())?;
    let (_, body) = response
        .split_once("\r\n\r\n")
        .ok_or("Resposta HTTP inválida")?;
    Ok(body.to_owned())
}

fn ollama_models() -> Result<Vec<OllamaModel>, String> {
    let response = http_get("http://127.0.0.1:11434/api/tags")?;
    let value: Value = serde_json::from_str(&response)
        .map_err(|_| "Ollama retornou JSON inválido.".to_string())?;
    let models = value
        .get("models")
        .and_then(Value::as_array)
        .ok_or("A lista de modelos do Ollama está ausente.")?;
    Ok(models
        .iter()
        .filter_map(|model| {
            let name = model.get("name").and_then(Value::as_str)?.to_owned();
            if name.to_ascii_lowercase().contains(":cloud") {
                return None;
            }
            Some(OllamaModel {
                name,
                size_bytes: model.get("size").and_then(Value::as_u64),
            })
        })
        .collect())
}

#[tauri::command]
async fn list_ollama_models() -> Result<Vec<OllamaModel>, String> {
    tauri::async_runtime::spawn_blocking(ollama_models)
        .await
        .map_err(|error| error.to_string())?
}

fn toml_quote(value: &str) -> String {
    format!(
        "\"{}\"",
        value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace(['\n', '\r'], " ")
    )
}

fn preserved_section(raw: &str, name: &str) -> Option<String> {
    let mut result = Vec::new();
    let mut inside = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if inside {
                break;
            }
            inside = trimmed == format!("[{name}]");
            continue;
        }
        if inside {
            result.push(line);
        }
    }
    inside.then(|| result.join("\n"))
}

fn generated_config(providers_and_routes: &str, raw: &str) -> String {
    let mut output = format!("version = 1\n\n{providers_and_routes}\n");
    for section in ["control", "ui"] {
        if let Some(contents) = preserved_section(raw, section)
            && !contents.trim().is_empty()
        {
            output.push_str(&format!("\n[{section}]\n{contents}\n"));
        }
    }
    output
}

fn write_config(contents: &str) -> Result<(), String> {
    let path = config_path();
    let parent = path.parent().ok_or("Caminho de configuração inválido")?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("Não foi possível criar a pasta de configuração: {error}"))?;
    fs::write(&path, contents)
        .map_err(|error| format!("Não foi possível salvar lowfly.toml: {error}"))
}

fn daemon_is_running() -> bool {
    run_cli(&["daemon", "status"], Duration::from_millis(900), None)
        .is_ok_and(|result| result.status.success())
}

fn restart_if_running(was_running: bool) -> Result<(), String> {
    if !was_running {
        return Ok(());
    }
    let _ = run_cli_success(&["daemon", "stop"], Duration::from_secs(6));
    start_daemon_background()
}

#[tauri::command]
async fn save_local_rx580_config(
    whisper_model: String,
    tts_language: String,
) -> Result<(), String> {
    let whisper_model = whisper_model.trim().to_owned();
    let tts_language = tts_language.trim().to_owned();
    if whisper_model.is_empty()
        || whisper_model.chars().any(char::is_control)
        || whisper_model.len() > 180
    {
        return Err("Selecione um modelo Whisper válido.".into());
    }
    if !matches!(tts_language.as_str(), "pt-BR" | "en-US" | "es-ES") {
        return Err("Selecione um idioma de voz válido.".into());
    }
    let whisper_lang = tts_language
        .split('-')
        .next()
        .unwrap_or("pt")
        .to_owned();
    tauri::async_runtime::spawn_blocking(move || {
        let running = daemon_is_running();
        let runtime = runtime_dir();
        let sidecars_block = if let Some(resolved_model) = resolve_whisper_model_path(&runtime, &whisper_model) {
            format!(
                "[sidecars]\nwhisper_model = {}\n\n",
                toml_quote(&resolved_model.display().to_string()),
            )
        } else {
            String::new()
        };
        let local = format!(
            "{sidecars_block}[providers.local_vlm]\nkind = \"llama.cpp\"\nprotocol = \"openai-chat\"\nendpoint = \"http://127.0.0.1:8081/v1\"\nmodel = \"Qwen3VL-2B-Instruct-Q4_K_M.gguf\"\n\n[providers.whisper]\nkind = \"openai-transcribe\"\nendpoint = \"http://127.0.0.1:8080/v1\"\nmodel = \"whisper-1\"\nlanguage = {}\nstream_sse = false\n\n[providers.win_tts]\nkind = \"windows-tts\"\nlanguage = {}\n\n[routing]\nspeech = \"whisper\"\ntts = \"win_tts\"\nbrain = \"local_vlm\"\ndecide = \"local\"\nmotor = \"direct\"\nverify = \"os\"\n",
            toml_quote(&whisper_lang),
            toml_quote(&tts_language)
        );
        write_config(&generated_config(&local, &config_text()))?;
        restart_if_running(running)
    }).await.map_err(|error| error.to_string())?
}

fn provider_settings(
    provider: &str,
    model: &str,
    custom_endpoint: Option<&str>,
) -> Result<(&'static str, &'static str, Option<&'static str>, bool), String> {
    let settings = match provider {
        "gemini-live" => (
            "gemini-live",
            "wss://generativelanguage.googleapis.com/ws",
            Some("GEMINI_API_KEY"),
            true,
        ),
        "openai-realtime" => (
            "openai-realtime",
            "wss://api.openai.com/v1/realtime",
            Some("OPENAI_API_KEY"),
            true,
        ),
        "openai" => (
            "openai",
            "https://api.openai.com/v1",
            Some("OPENAI_API_KEY"),
            false,
        ),
        "anthropic" => (
            "anthropic",
            "https://api.anthropic.com",
            Some("ANTHROPIC_API_KEY"),
            false,
        ),
        "deepseek" => (
            "deepseek-chat",
            "https://api.deepseek.com",
            Some("DEEPSEEK_API_KEY"),
            false,
        ),
        "openrouter" => (
            "openai-compat",
            "https://openrouter.ai/api/v1",
            Some("OPENROUTER_API_KEY"),
            false,
        ),
        "gemini-http" => (
            "gemini-http",
            "https://generativelanguage.googleapis.com/v1beta",
            Some("GEMINI_API_KEY"),
            false,
        ),
        "ollama" => ("ollama", "http://127.0.0.1:11434", None, false),
        "openai-compat" => (
            "openai-compat",
            "http://127.0.0.1:1234/v1",
            Some("OPENAI_COMPAT_API_KEY"),
            false,
        ),
        _ => return Err("Selecione um provedor compatível.".into()),
    };
    if model.trim().is_empty() || model.chars().any(char::is_control) || model.len() > 180 {
        return Err("Informe um identificador de modelo válido.".into());
    }
    if let Some(endpoint) = custom_endpoint {
        let endpoint = endpoint.trim();
        if endpoint.chars().any(char::is_control)
            || !(endpoint.starts_with("http://")
                || endpoint.starts_with("https://")
                || endpoint.starts_with("ws://")
                || endpoint.starts_with("wss://"))
        {
            return Err(
                "O endpoint precisa começar com http://, https://, ws:// ou wss://.".into(),
            );
        }
    }
    Ok(settings)
}

#[tauri::command]
async fn save_api_provider_config(
    provider: String,
    model: String,
    api_key: String,
    custom_endpoint: Option<String>,
    keep_local_whisper: bool,
) -> Result<(), String> {
    let (kind, default_endpoint, credential_name, realtime) =
        provider_settings(&provider, &model, custom_endpoint.as_deref())?;
    if api_key.chars().count() > 4096
        || api_key
            .chars()
            .any(|character| character == '\0' || character == '\r' || character == '\n')
    {
        return Err("A chave informada contém caracteres inválidos.".into());
    }
    if credential_name.is_none() && !api_key.is_empty() {
        return Err("Ollama local não usa chave de API.".into());
    }
    let name = provider.replace('-', "_");
    if !name
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || character == '_')
    {
        return Err("Nome de provedor inválido.".into());
    }
    let endpoint = custom_endpoint
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(default_endpoint)
        .to_owned();
    let api_key = api_key.trim().to_owned();
    tauri::async_runtime::spawn_blocking(move || {
        let running = daemon_is_running();
        if !api_key.is_empty() {
            let variable = credential_name.ok_or("Este provedor não recebe chave de API.")?;
            let result = run_cli(&["credential", "set", variable, "--stdin"], Duration::from_secs(4), Some(format!("{api_key}\n").as_bytes()))?;
            if !result.status.success() { return Err(command_message(&result).if_empty("Não foi possível guardar a chave de API.")); }
        }
        let raw = config_text();
        let local_routes = if keep_local_whisper {
            "[providers.whisper]\nkind = \"openai-transcribe\"\nendpoint = \"http://127.0.0.1:8080/v1\"\nmodel = \"whisper-1\"\nlanguage = \"pt\"\nstream_sse = false\n\n[providers.win_tts]\nkind = \"windows-tts\"\nlanguage = \"pt-BR\"\n\n".to_owned()
        } else { String::new() };
        let routes = if keep_local_whisper {
            format!("speech = \"whisper\"\ntts = \"win_tts\"\nbrain = {}", toml_quote(&name))
        } else if realtime {
            format!("speech = \"passthrough\"\ntts = \"disabled\"\nbrain = {}", toml_quote(&name))
        } else {
            format!("speech = \"disabled\"\ntts = \"disabled\"\nbrain = {}", toml_quote(&name))
        };
        let mut provider_section = format!(
            "[providers.{name}]\nkind = {}\nmodel = {}\nendpoint = {}\n",
            toml_quote(kind), toml_quote(&model), toml_quote(&endpoint));
        if let Some(credential) = credential_name { provider_section.push_str(&format!("api_key_env = {}\n", toml_quote(credential))); }
        let config = format!("{provider_section}\n{local_routes}[routing]\n{routes}\ndecide = \"local\"\nmotor = \"direct\"\nverify = \"os\"\n");
        write_config(&generated_config(&config, &raw))?;
        restart_if_running(running)
    }).await.map_err(|error| error.to_string())?
}

fn update_section(raw: &str, section: &str, updates: &[(&str, String)]) -> String {
    let header = format!("[{section}]");
    let lines = raw.lines().collect::<Vec<_>>();
    let mut output = Vec::new();
    let mut found = false;
    let mut inside = false;
    let mut inserted = BTreeMap::<&str, bool>::new();
    for line in &lines {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if inside {
                for (key, value) in updates {
                    if !inserted.get(key).copied().unwrap_or(false) {
                        output.push(format!("{key} = {value}"));
                    }
                }
                inside = false;
            }
            if !found && trimmed == header {
                found = true;
                inside = true;
            }
            output.push((*line).to_owned());
            continue;
        }
        if inside {
            let key = line.split_once('=').map(|(key, _)| key.trim());
            if let Some((_, value)) =
                key.and_then(|key| updates.iter().find(|(update_key, _)| *update_key == key))
            {
                output.push(format!("{} = {value}", key.unwrap_or_default()));
                if let Some(update_key) = key {
                    inserted.insert(update_key, true);
                }
            } else {
                output.push((*line).to_owned());
            }
        } else {
            output.push((*line).to_owned());
        }
    }
    if inside {
        for (key, value) in updates {
            if !inserted.get(key).copied().unwrap_or(false) {
                output.push(format!("{key} = {value}"));
            }
        }
    }
    if !found {
        if !output.is_empty() && !output.last().is_some_and(String::is_empty) {
            output.push(String::new());
        }
        output.push(header);
        for (key, value) in updates {
            output.push(format!("{key} = {value}"));
        }
    }
    output.join("\n") + "\n"
}

#[tauri::command]
async fn save_ui_safety_settings(
    mode: String,
    hud_anchor: String,
    hud_style: String,
    locale: String,
) -> Result<(), String> {
    if !matches!(
        mode.as_str(),
        "standard" | "step_confirm" | "dry_run" | "guide"
    ) {
        return Err("Modo de execução inválido.".into());
    }
    if !matches!(
        hud_anchor.as_str(),
        "top-left" | "top-right" | "middle-left" | "middle-right" | "bottom-left" | "bottom-right"
    ) {
        return Err("Posição do HUD inválida.".into());
    }
    if !matches!(hud_style.as_str(), "pill" | "companion" | "tray-only") {
        return Err("Estilo do HUD inválido.".into());
    }
    if !matches!(locale.as_str(), "pt-BR" | "en-US" | "es-ES") {
        return Err("Idioma inválido.".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let running = daemon_is_running();
        let raw = config_text();
        let raw = if raw.trim().is_empty() { "version = 1\n[routing]\nbrain = \"disabled\"\ndecide = \"local\"\nmotor = \"direct\"\nverify = \"os\"\n".into() } else { raw };
        let raw = update_section(&raw, "control", &[("execution_mode", toml_quote(&mode))]);
        let raw = update_section(&raw, "ui", &[
            ("hud_anchor", toml_quote(&hud_anchor)),
            ("hud_style", toml_quote(&hud_style)),
            ("locale", toml_quote(&locale)),
        ]);
        write_config(&raw)?;
        restart_if_running(running)
    }).await.map_err(|error| error.to_string())?
}

#[tauri::command]
fn clean_partial_recordings() -> Result<usize, String> {
    let directory = config_dir().join("recordings");
    if !directory.is_dir() {
        return Ok(0);
    }
    let mut removed = 0;
    for entry in fs::read_dir(directory).map_err(|error| error.to_string())? {
        let path = entry.map_err(|error| error.to_string())?.path();
        let matches = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(".lowfly-") && name.contains(".part."));
        if matches && path.is_file() && fs::remove_file(path).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

#[tauri::command]
async fn create_desktop_shortcut() -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let executable = env::current_exe().map_err(|error| error.to_string())?;
        let desktop = home_dir().ok_or("Não encontrei a pasta do usuário")?.join("Desktop");
        fs::create_dir_all(&desktop).map_err(|error| format!("Não foi possível abrir a Área de Trabalho: {error}"))?;
        let shortcut = desktop.join("LowFly.lnk");
        let quote = |path: &Path| path.display().to_string().replace('\'', "''");
        let script = format!(
            "$ErrorActionPreference='Stop'; $shell=New-Object -ComObject WScript.Shell; $link=$shell.CreateShortcut('{}'); $link.TargetPath='{}'; $link.WorkingDirectory='{}'; $link.Description='LowFly Desktop'; $link.Save()",
            quote(&shortcut), quote(&executable), quote(executable.parent().unwrap_or(Path::new(".")))
        );
        let result = powershell(&script, Duration::from_secs(8))?;
        if !result.status.success() { return Err(command_message(&result).if_empty("Não foi possível criar o atalho.")); }
        Ok(shortcut.display().to_string())
    }).await.map_err(|error| error.to_string())?
}

#[cfg(test)]
mod tests {
    use super::{
        generated_config, parse_toml_sections, status_parts, strip_toml_comment, toml_value,
        turn_from_value, update_daemon_mute_script, update_section,
    };
    use serde_json::{Value, json};

    #[test]
    fn parses_provider_fields_without_exposing_secret_values() {
        let sections = parse_toml_sections(
            "version = 1\n[providers.brain]\nkind = \"openai-compat\"\nmodel = 'qwen-local'\nendpoint = \"http://127.0.0.1:8081/v1\"\n",
        );
        assert_eq!(sections["providers.brain"]["kind"], "openai-compat");
        assert_eq!(sections["providers.brain"]["model"], "qwen-local");
    }

    #[test]
    fn updates_only_requested_values_in_a_section() {
        let source = "version = 1\n[control]\npacing = \"calm\"\nexecution_mode = \"guide\"\n[ui]\nlocale = \"en-US\"\n";
        let updated = update_section(
            source,
            "control",
            &[("execution_mode", "\"dry_run\"".into())],
        );
        assert!(updated.contains("pacing = \"calm\""));
        assert!(updated.contains("execution_mode = \"dry_run\""));
        assert!(updated.contains("locale = \"en-US\""));
    }

    #[test]
    fn toml_value_preserves_hash_inside_quoted_strings() {
        assert_eq!(toml_value("\"local#model\" # comment"), "local#model");
        assert_eq!(strip_toml_comment("'a#b' # trailing"), "'a#b' ");
    }

    #[test]
    fn history_metadata_is_rendered_as_a_local_turn_summary() {
        let turn = turn_from_value(&json!({
            "timestamp_ms": 1_700_000_000_123_u64,
            "turn_id": 7,
            "state": "completed",
            "elapsed_ms": 840,
            "steps": [{ "action": "click" }, { "action": "type" }]
        }))
        .unwrap();
        assert_eq!(turn.role, "Sessão");
        assert!(turn.text.contains("Turno 7"));
        assert!(turn.text.contains("2 ação(ões)"));
        assert_eq!(turn.timestamp.as_deref(), Some("1700000000123"));
    }

    #[test]
    fn generated_provider_config_keeps_control_and_ui_preferences() {
        let raw = "version = 1\n[control]\npacing = \"calm\"\n[ui]\nlocale = \"en-US\"\n";
        let output = generated_config(
            "[providers.local]\nkind = \"ollama\"\n\n[routing]\nbrain = \"local\"",
            raw,
        );
        assert!(output.contains("pacing = \"calm\""));
        assert!(output.contains("locale = \"en-US\""));
    }

    #[test]
    fn unwraps_ipc_status_envelope_from_lowfly_cli() {
        let payload = json!({
            "status": {
                "session": { "state": "listening", "session_id": "abc" },
                "settings": {
                    "muted": true,
                    "mode": "step_confirm",
                    "hud_anchor": "bottom-left",
                    "hud_style": "companion",
                    "locale": "pt-BR"
                },
                "active_route": "local_vlm"
            }
        });
        let (session_obj, settings, route) = status_parts(Some(&payload), Some(&payload));
        assert_eq!(session_obj.get("state").and_then(Value::as_str), Some("listening"));
        assert_eq!(settings.and_then(|v| v.get("muted")).and_then(Value::as_bool), Some(true));
        assert_eq!(settings.and_then(|v| v.get("hud_style")).and_then(Value::as_str), Some("companion"));
        assert_eq!(route.as_deref(), Some("local_vlm"));
    }

    #[test]
    fn mute_script_parenthesizes_every_big_endian_header_byte() {
        let on = update_daemon_mute_script(true);
        let off = update_daemon_mute_script(false);
        assert!(on.contains("@((($n -shr 24) -band 255), (($n -shr 16) -band 255), (($n -shr 8) -band 255), ($n -band 255))"));
        assert!(on.contains("[byte]0xc3"));
        assert!(off.contains("[byte]0xc2"));
    }
}
