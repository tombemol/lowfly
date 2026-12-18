use rusqlite::{Connection, params};
use serde::Serialize;
use std::{
    env, fs,
    io::{BufRead, BufReader},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tauri::{Emitter, Manager, State};

const ENGINE_START_TIMEOUT: Duration = Duration::from_secs(20);
const TASK_TIMEOUT_SECONDS: &str = "35";
const HISTORY_LIMIT: i64 = 12;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct EngineInfo {
    status: String,
    provider: String,
    mode: String,
    message: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AppSnapshot {
    engine: EngineInfo,
    active_task_id: Option<i64>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct HistoryTask {
    id: i64,
    started_at: String,
    status: String,
    duration_ms: Option<i64>,
    provider: String,
    mode: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TaskEvent {
    task_id: i64,
    status: String,
    message: Option<String>,
    duration_ms: Option<i64>,
}

struct EngineRuntime {
    info: EngineInfo,
    url: Option<String>,
    token: Option<String>,
    child: Option<Child>,
}

struct ActiveTask {
    id: i64,
    child: Arc<Mutex<Child>>,
    stopping: Arc<AtomicBool>,
    started: Instant,
}

struct DesktopState {
    root: PathBuf,
    data_dir: PathBuf,
    engine: Mutex<EngineRuntime>,
    active_task: Mutex<Option<ActiveTask>>,
    db: Mutex<Connection>,
}

impl DesktopState {
    fn new(root: PathBuf, data_dir: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(&data_dir)
            .map_err(|e| format!("Não foi possível criar os dados locais: {e}"))?;
        let db = Connection::open(data_dir.join("history.sqlite"))
            .map_err(|e| format!("Não foi possível abrir o histórico local: {e}"))?;
        db.busy_timeout(Duration::from_secs(3))
            .map_err(|e| format!("Não foi possível configurar o histórico: {e}"))?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS tasks (
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               started_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
               finished_at TEXT,
               status TEXT NOT NULL CHECK (status IN ('running','completed','stopped','error','interrupted')),
               duration_ms INTEGER,
               provider TEXT NOT NULL DEFAULT 'Demo local',
               mode TEXT NOT NULL DEFAULT 'dry-run'
             );
             UPDATE tasks SET status='interrupted', finished_at=strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
               WHERE status='running';",
        )
        .map_err(|e| format!("Não foi possível preparar o histórico local: {e}"))?;

        Ok(Self {
            root,
            data_dir,
            engine: Mutex::new(EngineRuntime {
                info: EngineInfo {
                    status: "starting".into(),
                    provider: "Demo local".into(),
                    mode: "dry-run".into(),
                    message: "Iniciando motor local".into(),
                },
                url: None,
                token: None,
                child: None,
            }),
            active_task: Mutex::new(None),
            db: Mutex::new(db),
        })
    }

    fn update_engine(&self, info: EngineInfo, url: Option<String>, token: Option<String>) {
        if let Ok(mut engine) = self.engine.lock() {
            engine.info = info;
            engine.url = url;
            engine.token = token;
        }
    }

    fn insert_task(&self) -> Result<i64, String> {
        let db = self
            .db
            .lock()
            .map_err(|_| "Histórico indisponível".to_string())?;
        db.execute("INSERT INTO tasks(status) VALUES ('running')", [])
            .map_err(|e| format!("Não foi possível registrar a tarefa: {e}"))?;
        Ok(db.last_insert_rowid())
    }

    fn finish_task(&self, id: i64, status: &str, duration: Duration) {
        if let Ok(db) = self.db.lock() {
            let _ = db.execute(
                "UPDATE tasks SET status=?1, finished_at=strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), duration_ms=?2 WHERE id=?3",
                params![status, duration.as_millis().min(i64::MAX as u128) as i64, id],
            );
        }
    }

    fn history(&self) -> Result<Vec<HistoryTask>, String> {
        let db = self
            .db
            .lock()
            .map_err(|_| "Histórico indisponível".to_string())?;
        let mut statement = db
            .prepare("SELECT id, started_at, status, duration_ms, provider, mode FROM tasks ORDER BY id DESC LIMIT ?1")
            .map_err(|e| format!("Não foi possível ler o histórico: {e}"))?;
        let rows = statement
            .query_map([HISTORY_LIMIT], |row| {
                Ok(HistoryTask {
                    id: row.get(0)?,
                    started_at: row.get(1)?,
                    status: row.get(2)?,
                    duration_ms: row.get(3)?,
                    provider: row.get(4)?,
                    mode: row.get(5)?,
                })
            })
            .map_err(|e| format!("Não foi possível ler o histórico: {e}"))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("Não foi possível ler o histórico: {e}"))
    }

    fn shutdown(&self) {
        if let Ok(mut active) = self.active_task.lock()
            && let Some(task) = active.take()
        {
            task.stopping.store(true, Ordering::SeqCst);
            if let Ok(mut child) = task.child.lock() {
                let _ = child.kill();
                let _ = child.wait();
            }
            self.finish_task(task.id, "interrupted", task.started.elapsed());
        }
        if let Ok(mut engine) = self.engine.lock()
            && let Some(mut child) = engine.child.take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[tauri::command]
fn app_snapshot(state: State<'_, Arc<DesktopState>>) -> AppSnapshot {
    let engine = state
        .engine
        .lock()
        .map(|engine| engine.info.clone())
        .unwrap_or(EngineInfo {
            status: "error".into(),
            provider: "Demo local".into(),
            mode: "dry-run".into(),
            message: "Estado do motor indisponível".into(),
        });
    let active_task_id = state
        .active_task
        .lock()
        .ok()
        .and_then(|active| active.as_ref().map(|task| task.id));
    AppSnapshot {
        engine,
        active_task_id,
    }
}

#[tauri::command]
fn list_history(state: State<'_, Arc<DesktopState>>) -> Result<Vec<HistoryTask>, String> {
    state.history()
}

fn reserve_active_task_slot(
    state: &DesktopState,
) -> Result<MutexGuard<'_, Option<ActiveTask>>, String> {
    let active = state
        .active_task
        .lock()
        .map_err(|_| "Estado da tarefa indisponível".to_string())?;
    if active.is_some() {
        return Err("Já existe uma tarefa em execução.".into());
    }
    Ok(active)
}

#[tauri::command]
fn start_demo_task(
    prompt: String,
    app: tauri::AppHandle,
    state: State<'_, Arc<DesktopState>>,
) -> Result<i64, String> {
    let prompt = prompt.trim();
    if prompt.is_empty() || prompt.chars().count() > 500 {
        return Err("Escreva uma solicitação de até 500 caracteres.".into());
    }
    let mut active = reserve_active_task_slot(&state)?;

    let (url, token, engine_ready) = {
        let engine = state
            .engine
            .lock()
            .map_err(|_| "Estado do motor indisponível".to_string())?;
        (
            engine.url.clone(),
            engine.token.clone(),
            engine.info.status == "ready",
        )
    };
    if !engine_ready {
        return Err("O motor Demo ainda não está conectado.".into());
    }
    let url = url.ok_or("Endereço do motor não disponível")?;
    let token = token.ok_or("Token de sessão não disponível")?;
    let client = client_path(&state.root);
    if !client.is_file() {
        return Err(
            "Cliente Freefall ausente. Compile o binário Windows conforme o README.".into(),
        );
    }

    let id = state.insert_task()?;
    let started = Instant::now();
    let mut command = Command::new(client);
    command
        .arg("--fake")
        .arg("--mode")
        .arg("dry-run")
        .arg("--brain")
        .arg(&url)
        .arg("--text")
        .arg(prompt)
        .arg("--seconds")
        .arg(TASK_TIMEOUT_SECONDS)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    apply_safe_environment(&mut command, Some((&url, &token)));
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            state.finish_task(id, "error", started.elapsed());
            return Err(format!("Não foi possível iniciar a simulação: {error}"));
        }
    };
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        state.finish_task(id, "error", started.elapsed());
        return Err("Saída do cliente indisponível".into());
    };
    let stderr = child.stderr.take();
    let child = Arc::new(Mutex::new(child));
    let stopping = Arc::new(AtomicBool::new(false));
    *active = Some(ActiveTask {
        id,
        child: child.clone(),
        stopping: stopping.clone(),
        started,
    });

    let output_app = app.clone();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some((kind, message)) = public_task_line(&line) {
                let _ = output_app.emit(
                    "task-output",
                    TaskEvent {
                        task_id: id,
                        status: kind.into(),
                        message: Some(message),
                        duration_ms: None,
                    },
                );
            }
        }
    });
    if let Some(mut stderr) = stderr {
        thread::spawn(move || {
            let _ = std::io::copy(&mut stderr, &mut std::io::sink());
        });
    }

    let monitor_state = Arc::clone(&state);
    let monitor_app = app.clone();
    thread::spawn(move || {
        loop {
            thread::sleep(Duration::from_millis(80));
            let status = child
                .lock()
                .ok()
                .and_then(|mut child| child.try_wait().ok().flatten());
            if let Some(exit) = status {
                let final_status = if stopping.load(Ordering::SeqCst) {
                    "stopped"
                } else if exit.success() {
                    "completed"
                } else {
                    "error"
                };
                let duration = started.elapsed();
                monitor_state.finish_task(id, final_status, duration);
                if let Ok(mut active) = monitor_state.active_task.lock()
                    && active.as_ref().is_some_and(|task| task.id == id)
                {
                    *active = None;
                }
                let _ = monitor_app.emit(
                    "task-finished",
                    TaskEvent {
                        task_id: id,
                        status: final_status.into(),
                        message: (final_status == "error").then(|| {
                            format!(
                                "A demonstração terminou com código {}.",
                                exit.code().unwrap_or(-1)
                            )
                        }),
                        duration_ms: Some(duration.as_millis().min(i64::MAX as u128) as i64),
                    },
                );
                let _ = monitor_app.emit("history-updated", ());
                break;
            }
        }
    });

    let _ = app.emit(
        "task-started",
        TaskEvent {
            task_id: id,
            status: "running".into(),
            message: None,
            duration_ms: None,
        },
    );
    Ok(id)
}

#[tauri::command]
fn stop_task(state: State<'_, Arc<DesktopState>>) -> Result<bool, String> {
    stop_active_task(&state)
}

fn stop_active_task(state: &DesktopState) -> Result<bool, String> {
    let active = state
        .active_task
        .lock()
        .map_err(|_| "Estado da tarefa indisponível".to_string())?;
    let Some(task) = active.as_ref() else {
        return Ok(false);
    };
    task.stopping.store(true, Ordering::SeqCst);
    if let Ok(mut child) = task.child.lock() {
        let _ = child.kill();
    }
    Ok(true)
}

fn public_task_line(line: &str) -> Option<(&'static str, String)> {
    let line = line.trim();
    if line.starts_with("brain verified:") {
        Some(("verified", "Motor local autenticado".into()))
    } else if let Some(said) = line.strip_prefix("say: ") {
        Some(("assistant", said.chars().take(240).collect()))
    } else {
        None
    }
}

fn engine_info(status: &str, message: &str) -> EngineInfo {
    EngineInfo {
        status: status.into(),
        provider: "Demo local".into(),
        mode: "dry-run".into(),
        message: message.into(),
    }
}

fn free_port() -> Result<u16, String> {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .map_err(|e| format!("Porta local indisponível: {e}"))?;
    listener
        .local_addr()
        .map(|addr| addr.port())
        .map_err(|e| format!("Não foi possível reservar uma porta local: {e}"))
}

fn wait_for_tcp(port: u16, timeout: Duration) -> bool {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if TcpStream::connect_timeout(&address, Duration::from_millis(120)).is_ok() {
            return true;
        }
        thread::sleep(Duration::from_millis(60));
    }
    false
}

fn python_path(root: &Path) -> PathBuf {
    env::var_os("TENET_PYTHON")
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join(".venv").join("Scripts").join("python.exe"))
}

fn client_path(root: &Path) -> PathBuf {
    env::var_os("TENET_FREEFALL_CLIENT")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            root.join("vendor")
                .join("freefall")
                .join("clients")
                .join("target")
                .join("debug")
                .join("freefall-windows.exe")
        })
}

fn apply_safe_environment(command: &mut Command, owner: Option<(&str, &str)>) {
    command.env_clear();
    for name in [
        "SYSTEMROOT",
        "WINDIR",
        "TEMP",
        "TMP",
        "PROGRAMDATA",
        "COMSPEC",
        "PATH",
    ] {
        if let Some(value) = env::var_os(name) {
            command.env(name, value);
        }
    }
    if let Some((brain, token)) = owner {
        command.env("FREEFALL_OWNER_BRAIN", brain);
        command.env("FREEFALL_OWNER_TOKEN", token);
    }
    command.env("PYTHONNOUSERSITE", "1");
    command.env("PYTHONUTF8", "1");
}

fn toml_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

fn boot_engine(app: tauri::AppHandle, state: Arc<DesktopState>) {
    let root = state.root.clone();
    let data_dir = state.data_dir.clone();
    let result = (|| -> Result<(Child, String, String, u16), String> {
        let python = python_path(&root);
        if !python.is_file() {
            return Err("Python do ambiente TENET não foi encontrado. Consulte o README.".into());
        }
        if !client_path(&root).is_file() {
            return Err(
                "Cliente Freefall para Windows não foi compilado. Consulte o README.".into(),
            );
        }
        let port = free_port()?;
        let url = format!("ws://127.0.0.1:{port}/v1/session");
        let mut token_bytes = [0_u8; 32];
        getrandom::fill(&mut token_bytes)
            .map_err(|e| format!("Não foi possível criar sessão local: {e}"))?;
        let token = token_bytes
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let isolated_home = data_dir.join("engine-home");
        let engine_data = data_dir.join("engine-data");
        fs::create_dir_all(&isolated_home)
            .map_err(|e| format!("Não foi possível preparar o motor: {e}"))?;
        fs::create_dir_all(&engine_data)
            .map_err(|e| format!("Não foi possível preparar o motor: {e}"))?;
        let config = data_dir.join("demo-engine.toml");
        let config_text = format!(
            "provider = \"fake:demo\"\ndecider = \"local\"\napp_notes = false\ndata_dir = {}\nlog_sessions = false\n",
            toml_string(&engine_data.to_string_lossy())
        );
        fs::write(&config, config_text)
            .map_err(|e| format!("Não foi possível preparar o motor Demo: {e}"))?;

        let mut command = Command::new(python);
        command
            .arg("-m")
            .arg("freefall")
            .arg("serve")
            .arg("--host")
            .arg("127.0.0.1")
            .arg("--port")
            .arg(port.to_string())
            .arg("--config")
            .arg(config)
            .arg("--app-provider")
            .arg("fake:demo")
            .arg("--decider")
            .arg("local")
            .arg("--only-named-hosted")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        apply_safe_environment(&mut command, None);
        command.env("FREEFALL_OWNER_TOKEN", &token);
        command.env("USERPROFILE", &isolated_home);
        command.env("HOME", &isolated_home);
        let roaming = isolated_home.join("AppData").join("Roaming");
        let local = isolated_home.join("AppData").join("Local");
        fs::create_dir_all(&roaming)
            .map_err(|e| format!("Não foi possível preparar o perfil Demo: {e}"))?;
        fs::create_dir_all(&local)
            .map_err(|e| format!("Não foi possível preparar o perfil Demo: {e}"))?;
        command.env("APPDATA", roaming);
        command.env("LOCALAPPDATA", local);
        let child = command
            .spawn()
            .map_err(|e| format!("Não foi possível iniciar Python: {e}"))?;
        Ok((child, url, token, port))
    })();

    let (mut child, url, token, port) = match result {
        Ok((child, url, token, port)) => (child, url, token, port),
        Err(message) => {
            state.update_engine(engine_info("error", &message), None, None);
            let _ = app.emit("engine-status", engine_info("error", &message));
            return;
        }
    };
    let stdout = match child.stdout.take() {
        Some(stdout) => stdout,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            state.update_engine(
                engine_info("error", "Saída do motor indisponível"),
                None,
                None,
            );
            return;
        }
    };
    let stderr = child.stderr.take();
    if let Ok(mut engine) = state.engine.lock() {
        engine.child = Some(child);
    }

    let (ready_tx, ready_rx) = mpsc::channel();
    let reader_state = Arc::clone(&state);
    let reader_app = app.clone();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line.starts_with("brain listening on ws://127.0.0.1:") {
                let _ = ready_tx.send(());
            }
        }
        if let Ok(mut engine) = reader_state.engine.lock() {
            if engine.info.status != "error" {
                engine.info = engine_info("error", "O motor Python local foi encerrado.");
                engine.url = None;
                engine.token = None;
                let _ = reader_app.emit("engine-status", engine.info.clone());
            }
            if engine
                .child
                .as_mut()
                .and_then(|child| child.try_wait().ok().flatten())
                .is_some()
            {
                engine.child.take();
            }
        }
    });
    if let Some(mut stderr) = stderr {
        thread::spawn(move || {
            let _ = std::io::copy(&mut stderr, &mut std::io::sink());
        });
    }

    match ready_rx.recv_timeout(ENGINE_START_TIMEOUT) {
        Ok(()) => {
            if !wait_for_tcp(port, Duration::from_secs(5)) {
                state.update_engine(
                    engine_info("error", "O motor local não abriu a porta esperada."),
                    None,
                    None,
                );
                if let Ok(mut engine) = state.engine.lock()
                    && let Some(mut child) = engine.child.take()
                {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                let info = engine_info("error", "O motor local não abriu a porta esperada.");
                let _ = app.emit("engine-status", info);
                return;
            }
            if state
                .engine
                .lock()
                .is_ok_and(|engine| engine.info.status == "error")
            {
                return;
            }
            let info = engine_info("ready", "Conectado por WebSocket local autenticado");
            state.update_engine(info.clone(), Some(url), Some(token));
            let _ = app.emit("engine-status", info);
        }
        Err(_) => {
            if let Ok(mut engine) = state.engine.lock() {
                engine.info = engine_info(
                    "error",
                    "O motor local não respondeu dentro do tempo limite.",
                );
                if let Some(mut child) = engine.child.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
            let info = engine_info(
                "error",
                "O motor local não respondeu dentro do tempo limite.",
            );
            let _ = app.emit("engine-status", info);
        }
    }
}

fn repo_root() -> Result<PathBuf, String> {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .canonicalize()
        .map_err(|e| format!("Não foi possível localizar o repositório TENET: {e}"))
}

pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let root = repo_root().map_err(std::io::Error::other)?;
            let data_dir = app.path().app_data_dir()?;
            let state = Arc::new(DesktopState::new(root, data_dir).map_err(std::io::Error::other)?);
            app.manage(Arc::clone(&state));
            let handle = app.handle().clone();
            thread::spawn(move || boot_engine(handle, state));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_snapshot,
            list_history,
            start_demo_task,
            stop_task
        ])
        .build(tauri::generate_context!())
        .expect("falha ao iniciar TENET Desktop")
        .run(|app, event| {
            if matches!(event, tauri::RunEvent::Exit)
                && let Some(state) = app.try_state::<Arc<DesktopState>>()
            {
                state.shutdown();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_dir() -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        env::temp_dir().join(format!("tenet-tests-{stamp}"))
    }

    #[test]
    fn history_keeps_metadata_without_request_text() {
        let dir = test_dir();
        let state = DesktopState::new(dir.clone(), dir.clone()).unwrap();
        let id = state.insert_task().unwrap();
        state.finish_task(id, "completed", Duration::from_millis(81));
        let rows = state.history().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, "completed");
        let columns = state
            .db
            .lock()
            .unwrap()
            .prepare("PRAGMA table_info(tasks)")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(
            !columns
                .iter()
                .any(|column| column.contains("prompt") || column.contains("text"))
        );
        drop(state);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn only_safe_demo_lines_are_forwarded_to_the_interface() {
        assert_eq!(
            public_task_line("say: This is a dry run."),
            Some(("assistant", "This is a dry run.".into()))
        );
        assert_eq!(public_task_line("task: private request text"), None);
        assert_eq!(public_task_line("session s_1 with Freefall"), None);
        assert_eq!(public_task_line("log: private request text"), None);
    }

    #[test]
    fn toml_string_escapes_path_separators_and_quotes() {
        assert_eq!(toml_string("C:\\TENET\\a\"b"), "\"C:\\\\TENET\\\\a\\\"b\"");
    }

    #[cfg(windows)]
    #[test]
    fn a_second_task_cannot_reserve_the_slot_while_the_first_is_starting() {
        let dir = test_dir();
        let state = Arc::new(DesktopState::new(dir.clone(), dir.clone()).unwrap());
        let mut first_reservation = reserve_active_task_slot(&state).unwrap();
        let worker_state = Arc::clone(&state);
        let (result_tx, result_rx) = mpsc::channel();
        let start = Arc::new(std::sync::Barrier::new(2));
        let worker_start = Arc::clone(&start);
        let worker = thread::spawn(move || {
            worker_start.wait();
            result_tx
                .send(reserve_active_task_slot(&worker_state).is_err())
                .unwrap();
        });

        start.wait();
        *first_reservation = Some(ActiveTask {
            id: 1,
            child: Arc::new(Mutex::new(
                Command::new("cmd.exe")
                    .args(["/C", "timeout /T 20 /NOBREAK >NUL"])
                    .spawn()
                    .unwrap(),
            )),
            stopping: Arc::new(AtomicBool::new(false)),
            started: Instant::now(),
        });
        drop(first_reservation);

        assert!(result_rx.recv_timeout(Duration::from_secs(2)).unwrap());
        worker.join().unwrap();
        state.shutdown();
        drop(state);
        let _ = fs::remove_dir_all(dir);
    }

    #[cfg(windows)]
    #[test]
    fn stop_command_kills_the_active_task_process() {
        let dir = test_dir();
        let state = DesktopState::new(dir.clone(), dir.clone()).unwrap();
        let child = Command::new("cmd.exe")
            .args(["/C", "timeout /T 20 /NOBREAK >NUL"])
            .spawn()
            .unwrap();
        let process = Arc::new(Mutex::new(child));
        let stopping = Arc::new(AtomicBool::new(false));
        *state.active_task.lock().unwrap() = Some(ActiveTask {
            id: 1,
            child: Arc::clone(&process),
            stopping: Arc::clone(&stopping),
            started: Instant::now(),
        });

        assert!(stop_active_task(&state).unwrap());
        assert!(stopping.load(Ordering::SeqCst));
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut stopped = false;
        while Instant::now() < deadline {
            if process.lock().unwrap().try_wait().unwrap().is_some() {
                stopped = true;
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(stopped, "STOP must terminate the active child promptly");
        drop(state);
        let _ = fs::remove_dir_all(dir);
    }
}
