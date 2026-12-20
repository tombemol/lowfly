use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    os::windows::{io::AsRawHandle, process::CommandExt},
    process::{Child, ChildStdin, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use windows::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    },
};

use crate::{config::AppConfig, models::ModelError};

use super::{
    SidecarKind, SidecarPlan, SidecarSettings, available_port, command_args, health_is_ready,
    runtime_dir,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const STATUS_ILLEGAL_INSTRUCTION: u32 = 0xc000_001d;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);

struct Job(isize);

impl Job {
    fn attached_to(child: &Child) -> Result<Self, ModelError> {
        let handle = unsafe { CreateJobObjectW(None, None) }.map_err(|error| {
            ModelError::Unavailable(format!("Could not create Windows job object: {error}"))
        })?;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let configured = unsafe {
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if let Err(error) = configured {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Err(ModelError::Unavailable(format!(
                "Could not configure Windows job object: {error}"
            )));
        }
        let process = HANDLE(child.as_raw_handle() as *mut _);
        if let Err(error) = unsafe { AssignProcessToJobObject(handle, process) } {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Err(ModelError::Unavailable(format!(
                "Could not attach sidecar to its Windows job: {error}"
            )));
        }
        Ok(Self(handle.0 as isize))
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(HANDLE(self.0 as *mut _));
        }
    }
}

struct ManagedSidecar {
    // Closing the job first terminates the process before its handles are released.
    #[allow(dead_code)]
    job: Job,
    child: Child,
    _stdin: Option<ChildStdin>,
}

pub struct SidecarSupervisor {
    children: Vec<ManagedSidecar>,
    whisper_endpoint: Option<String>,
    llama_endpoint: Option<String>,
}

impl SidecarSupervisor {
    pub fn start_configured(settings: &SidecarSettings) -> Result<Self, ModelError> {
        let plans = settings.plans(&runtime_dir()?)?;
        let mut supervisor = Self {
            children: Vec::with_capacity(plans.len()),
            whisper_endpoint: None,
            llama_endpoint: None,
        };
        for plan in plans {
            let port = plan.port.unwrap_or(available_port()?);
            let _ = supervisor.start(plan, port)?;
        }
        Ok(supervisor)
    }

    fn start(&mut self, plan: SidecarPlan, port: u16) -> Result<String, ModelError> {
        let model_dir = plan
            .model
            .parent()
            .ok_or_else(|| ModelError::Config("Sidecar model needs a parent directory".into()))?;
        let args = command_args(plan.kind, &plan.model, port)?;
        let mut command = Command::new(&plan.executable);
        command
            .args(args)
            .current_dir(model_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        let mut child = command.spawn().map_err(|error| {
            ModelError::Unavailable(format!("Could not start local sidecar: {error}"))
        })?;
        let job = match Job::attached_to(&child) {
            Ok(job) => job,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        let stdin = child.stdin.take();
        self.children.push(ManagedSidecar {
            job,
            child,
            _stdin: stdin,
        });
        let address = SocketAddr::from(([127, 0, 0, 1], port));
        self.wait_until_ready(plan.kind, address)?;
        let endpoint = format!("http://127.0.0.1:{port}");
        match plan.kind {
            SidecarKind::Whisper => self.whisper_endpoint = Some(endpoint.clone()),
            SidecarKind::Llama => self.llama_endpoint = Some(format!("{endpoint}/v1")),
        }
        Ok(endpoint)
    }

    fn wait_until_ready(
        &mut self,
        kind: SidecarKind,
        address: SocketAddr,
    ) -> Result<(), ModelError> {
        let deadline = Instant::now() + STARTUP_TIMEOUT;
        while Instant::now() < deadline {
            if let Some(status) = self
                .children
                .last_mut()
                .and_then(|sidecar| sidecar.child.try_wait().ok().flatten())
            {
                if status
                    .code()
                    .is_some_and(|code| code as u32 == STATUS_ILLEGAL_INSTRUCTION)
                {
                    return Err(ModelError::Unavailable(
                        "whisper-server.exe exited with STATUS_ILLEGAL_INSTRUCTION (0xc000001d). This build may require AVX2 support.".into(),
                    ));
                }
                return Err(ModelError::Unavailable(format!(
                    "Local {kind:?} sidecar exited before its health check (status {status})"
                )));
            }
            if health(address) {
                if kind == SidecarKind::Whisper {
                    warmup_whisper(address)?;
                    if let Some(status) = self
                        .children
                        .last_mut()
                        .and_then(|sidecar| sidecar.child.try_wait().ok().flatten())
                        && status
                            .code()
                            .is_some_and(|code| code as u32 == STATUS_ILLEGAL_INSTRUCTION)
                    {
                        return Err(ModelError::Unavailable(
                            "whisper-server.exe exited with STATUS_ILLEGAL_INSTRUCTION (0xc000001d). This build may require AVX2 support.".into(),
                        ));
                    }
                }
                return Ok(());
            }
            thread::sleep(Duration::from_millis(100));
        }
        Err(ModelError::Unavailable(format!(
            "Local {kind:?} sidecar did not become healthy within {} seconds",
            STARTUP_TIMEOUT.as_secs()
        )))
    }

    pub fn apply_endpoints(&self, app: &mut AppConfig) {
        for provider in app.providers.values_mut() {
            if provider.endpoint.is_some() {
                continue;
            }
            match provider.kind.as_str() {
                "whisper" | "openai-transcribe" | "openai-transcription" | "openai-stt" => {
                    if let Some(endpoint) = &self.whisper_endpoint {
                        provider.endpoint = Some(endpoint.clone());
                        if provider.stream_sse.is_none() {
                            provider.stream_sse = Some(false);
                        }
                    }
                }
                "llama.cpp" | "llama-cpp" | "llamacpp" => {
                    if let Some(endpoint) = &self.llama_endpoint {
                        provider.endpoint = Some(endpoint.clone());
                    }
                }
                _ => {}
            }
        }
    }
}

fn health(address: SocketAddr) -> bool {
    match health_at(address, "/health") {
        Some(true) => true,
        Some(false) => health_at(address, "/").unwrap_or(false),
        None => false,
    }
}

fn health_at(address: SocketAddr, path: &str) -> Option<bool> {
    let Ok(mut stream) = TcpStream::connect_timeout(&address, Duration::from_millis(200)) else {
        return None;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    stream
        .write_all(
            format!("GET {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .ok()?;
    let mut line = String::new();
    let mut byte = [0_u8; 1];
    loop {
        if stream.read_exact(&mut byte).is_err() {
            return None;
        }
        if byte[0] == b'\n' {
            break;
        }
        if byte[0] != b'\r' {
            line.push(byte[0] as char);
        }
        if line.len() > 128 {
            return Some(false);
        }
    }
    Some(health_is_ready(&line))
}

fn warmup_whisper(address: SocketAddr) -> Result<(), ModelError> {
    let mut wav = Vec::with_capacity(32_044);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&32_036_u32.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16_u32.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&1_u16.to_le_bytes());
    wav.extend_from_slice(&16_000_u32.to_le_bytes());
    wav.extend_from_slice(&32_000_u32.to_le_bytes());
    wav.extend_from_slice(&2_u16.to_le_bytes());
    wav.extend_from_slice(&16_u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&32_000_u32.to_le_bytes());
    wav.resize(wav.len() + 32_000, 0);
    let boundary = "lowfly-warmup-boundary";
    let prefix = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"silence.wav\"\r\nContent-Type: audio/wav\r\n\r\n"
    );
    let suffix = format!("\r\n--{boundary}--\r\n");
    let mut body = prefix.as_bytes().to_vec();
    body.extend_from_slice(&wav);
    body.extend_from_slice(suffix.as_bytes());
    let mut stream =
        TcpStream::connect_timeout(&address, Duration::from_secs(2)).map_err(|error| {
            ModelError::Unavailable(format!("Whisper warm-up connection failed: {error}"))
        })?;
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .map_err(|error| {
            ModelError::Unavailable(format!("Whisper warm-up timeout setup failed: {error}"))
        })?;
    write!(
        stream,
        "POST /audio/transcriptions HTTP/1.1\r\nHost: {address}\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .and_then(|_| stream.write_all(&body))
    .map_err(|error| ModelError::Unavailable(format!("Whisper CPU warm-up failed: {error}")))?;
    let mut status_line = String::new();
    let mut byte = [0_u8; 1];
    while stream.read_exact(&mut byte).is_ok() && byte[0] != b'\n' {
        if byte[0] != b'\r' {
            status_line.push(byte[0] as char);
        }
        if status_line.len() > 128 {
            break;
        }
    }
    if !health_is_ready(&status_line) {
        return Err(ModelError::Unavailable(format!(
            "whisper-server.exe failed its CPU compatibility warm-up: {}",
            if status_line.is_empty() {
                "no HTTP response"
            } else {
                &status_line
            }
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use super::{Job, SidecarSupervisor, health, warmup_whisper};

    #[test]
    fn closing_the_job_terminates_the_managed_process() {
        use std::os::windows::process::CommandExt;
        let mut child = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", "Start-Sleep -Seconds 30"])
            .creation_flags(super::CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        let job = Job::attached_to(&child).unwrap();
        drop(job);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while child.try_wait().unwrap().is_none() {
            assert!(std::time::Instant::now() < deadline, "child outlived its job");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn supervised_whisper_defaults_to_non_streaming_without_overriding_remote_routes() {
        let mut app = crate::config::AppConfig::default();
        app.providers.insert("local".into(), crate::config::ProviderConfig {
            kind: "whisper".into(),
            model: Some("large-v3".into()),
            language: Some("pt-BR".into()),
            ..Default::default()
        });
        app.providers.insert("remote".into(), crate::config::ProviderConfig {
            kind: "openai-transcribe".into(),
            endpoint: Some("https://example.com/v1".into()),
            stream_sse: Some(true),
            ..Default::default()
        });
        let supervisor = SidecarSupervisor {
            children: Vec::new(),
            whisper_endpoint: Some("http://127.0.0.1:43125".into()),
            llama_endpoint: None,
        };
        supervisor.apply_endpoints(&mut app);
        assert_eq!(app.providers["local"].endpoint.as_deref(), Some("http://127.0.0.1:43125"));
        assert_eq!(app.providers["local"].stream_sse, Some(false));
        assert_eq!(app.providers["remote"].endpoint.as_deref(), Some("https://example.com/v1"));
        assert_eq!(app.providers["remote"].stream_sse, Some(true));
    }

    #[test]
    fn supervisor_starts_warms_and_terminates_a_whisper_child() {
        const FIXTURE: &str = r#"
use std::{env, fs::{self, OpenOptions}, io::{Read, Write}, net::TcpListener};
fn main() {
    let args: Vec<String> = env::args().collect();
    let port: u16 = args.windows(2).find(|p| p[0] == "--port").unwrap()[1].parse().unwrap();
    fs::write("fixture.log", format!("cwd={}\nargs={:?}\n", env::current_dir().unwrap().display(), args)).unwrap();
    let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
    for socket in listener.incoming() {
        let mut socket = socket.unwrap();
        socket.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
        let mut header = Vec::new();
        while !header.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            socket.read_exact(&mut byte).unwrap();
            header.push(byte[0]);
        }
        let header = String::from_utf8(header).unwrap();
        let length = header.lines().find_map(|s| s.to_ascii_lowercase().strip_prefix("content-length: ").and_then(|v| v.parse::<usize>().ok())).unwrap_or(0);
        let mut body = vec![0; length];
        socket.read_exact(&mut body).unwrap();
        let path = header.lines().next().unwrap();
        writeln!(OpenOptions::new().append(true).open("fixture.log").unwrap(), "{path} wav={}", body.windows(8).any(|w| w == b"RIFF\x24\x7d\0\0")).unwrap();
        let status = if path.starts_with("GET /health ") { "404 Not Found" } else { "200 OK" };
        write!(socket, "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
    }
}
"#;
        let dir = tempfile::tempdir().unwrap();
        let model_dir = dir.path().join("model directory");
        std::fs::create_dir(&model_dir).unwrap();
        let source = dir.path().join("fixture.rs");
        let executable = dir.path().join("whisper-server.exe");
        let model = model_dir.join("whisper.bin");
        std::fs::write(&source, FIXTURE).unwrap();
        std::fs::write(&model, []).unwrap();
        let built = std::process::Command::new("rustc")
            .args(["--edition=2024", "-o"])
            .arg(&executable)
            .arg(&source)
            .output()
            .unwrap();
        assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
        let port = super::available_port().unwrap();
        let mut supervisor = SidecarSupervisor {
            children: Vec::new(),
            whisper_endpoint: None,
            llama_endpoint: None,
        };
        let endpoint = supervisor.start(super::SidecarPlan {
            kind: super::SidecarKind::Whisper,
            executable,
            model,
            port: None,
        }, port).unwrap();
        assert_eq!(endpoint, format!("http://127.0.0.1:{port}"));
        let log = std::fs::read_to_string(model_dir.join("fixture.log")).unwrap();
        assert!(log.contains(&format!("cwd={}", model_dir.display())));
        assert!(log.contains("GET /health HTTP/1.1"), "fixture log: {log}");
        assert!(log.contains("GET / HTTP/1.1"), "fixture log: {log}");
        assert!(
            log.contains("POST /audio/transcriptions HTTP/1.1 wav=true"),
            "fixture log: {log}"
        );
        drop(supervisor);
        let address = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::net::TcpStream::connect_timeout(&address, std::time::Duration::from_millis(100)).is_ok() {
            assert!(std::time::Instant::now() < deadline, "sidecar survived supervisor drop");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn whisper_readiness_falls_back_to_root_when_health_is_missing() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for (path, status) in [("/health", "404 Not Found"), ("/", "200 OK")] {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            if std::time::Instant::now() >= deadline {
                                return;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(5));
                        }
                        Err(error) => panic!("accept failed: {error}"),
                    }
                };
                let mut bytes = [0_u8; 1024];
                let count = stream.read(&mut bytes).unwrap();
                assert!(String::from_utf8_lossy(&bytes[..count]).starts_with(&format!("GET {path} ")));
                write!(stream, "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            }
        });
        let ready = health(address);
        server.join().unwrap();
        assert!(ready);
    }

    #[test]
    fn whisper_warmup_posts_one_second_of_16khz_silence() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut bytes = Vec::new();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                .unwrap();
            while !bytes.windows(4).any(|window| window == b"\r\n\r\n") {
                let mut block = [0_u8; 2048];
                let read = stream.read(&mut block).unwrap();
                assert_ne!(read, 0, "request ended before its headers");
                bytes.extend_from_slice(&block[..read]);
            }
            let headers_end = bytes
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .unwrap()
                + 4;
            let headers = String::from_utf8_lossy(&bytes[..headers_end]);
            assert!(headers.starts_with("POST /audio/transcriptions HTTP/1.1\r\n"));
            let length = headers
                .lines()
                .find_map(|line| line.strip_prefix("Content-Length: "))
                .unwrap()
                .parse::<usize>()
                .unwrap();
            let mut body = bytes[headers_end..].to_vec();
            while body.len() < length {
                let mut block = [0_u8; 8192];
                let read = stream.read(&mut block).unwrap();
                body.extend_from_slice(&block[..read]);
            }
            assert!(body.windows(8).any(|window| window == b"RIFF\x24\x7d\0\0"));
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
        });
        assert!(warmup_whisper(address).is_ok());
        server.join().unwrap();
    }
}
