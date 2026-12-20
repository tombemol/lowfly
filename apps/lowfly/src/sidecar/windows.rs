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
    let Ok(mut stream) = TcpStream::connect_timeout(&address, Duration::from_millis(200)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let _ = stream.write_all(
        format!("GET /health HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n").as_bytes(),
    );
    let mut line = String::new();
    let mut byte = [0_u8; 1];
    while stream.read_exact(&mut byte).is_ok() && byte[0] != b'\n' {
        if byte[0] != b'\r' {
            line.push(byte[0] as char);
        }
        if line.len() > 128 {
            return false;
        }
    }
    health_is_ready(&line)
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
    let boundary = "deskdive-warmup-boundary";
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
        "POST /inference HTTP/1.1\r\nHost: {address}\r\nContent-Type: multipart/form-data; boundary={boundary}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .and_then(|_| stream.write_all(&body))
    .map_err(|error| ModelError::Unavailable(format!("Whisper CPU warm-up failed: {error}")))?;
    let mut response = [0_u8; 256];
    let count = stream
        .read(&mut response)
        .map_err(|error| ModelError::Unavailable(format!("Whisper CPU warm-up failed: {error}")))?;
    let status = String::from_utf8_lossy(&response[..count]);
    if !status.lines().next().is_some_and(health_is_ready) {
        return Err(ModelError::Unavailable(format!(
            "whisper-server.exe failed its CPU compatibility warm-up: {}",
            status.lines().next().unwrap_or("no HTTP response")
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use super::warmup_whisper;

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
            let mut head = [0_u8; 2048];
            let read = stream.read(&mut head).unwrap();
            bytes.extend_from_slice(&head[..read]);
            let headers = String::from_utf8_lossy(&bytes);
            let length = headers
                .lines()
                .find_map(|line| line.strip_prefix("Content-Length: "))
                .unwrap()
                .parse::<usize>()
                .unwrap();
            let body_start = bytes
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .unwrap()
                + 4;
            let mut body = bytes[body_start..].to_vec();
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
