//! Optional, explicitly provisioned loopback inference servers.

use std::{
    ffi::OsString,
    fs,
    net::TcpListener,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

#[cfg(not(target_os = "windows"))]
use crate::config::AppConfig;
use crate::models::ModelError;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SidecarSettings {
    pub whisper_server: Option<String>,
    pub whisper_model: Option<String>,
    pub whisper_port: Option<u16>,
    pub llama_server: Option<String>,
    pub llama_model: Option<String>,
    pub llama_port: Option<u16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SidecarKind {
    Whisper,
    Llama,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SidecarPlan {
    pub kind: SidecarKind,
    pub executable: PathBuf,
    pub model: PathBuf,
    pub port: Option<u16>,
}

impl SidecarSettings {
    pub fn validate(&self) -> Result<(), ModelError> {
        for path in [
            self.whisper_server.as_deref(),
            self.whisper_model.as_deref(),
            self.llama_server.as_deref(),
            self.llama_model.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            if path.trim().is_empty() || path.contains(['\0', '\r', '\n']) {
                return Err(ModelError::Config("Invalid sidecar path".into()));
            }
        }
        Ok(())
    }

    pub fn plans(&self, runtime: &Path) -> Result<Vec<SidecarPlan>, ModelError> {
        self.validate()?;
        let mut plans = Vec::new();
        for (kind, binary, model, port, executable_name, extension) in [
            (
                SidecarKind::Whisper,
                self.whisper_server.as_deref(),
                self.whisper_model.as_deref(),
                self.whisper_port,
                "whisper-server.exe",
                "bin",
            ),
            (
                SidecarKind::Llama,
                self.llama_server.as_deref(),
                self.llama_model.as_deref(),
                self.llama_port,
                "llama-server.exe",
                "gguf",
            ),
        ] {
            let configured = binary.is_some() || model.is_some();
            let executable = binary
                .map(|path| resolve_path(runtime, path))
                .or_else(|| existing(runtime.join(executable_name)));
            let model = model
                .map(|path| resolve_path(runtime, path))
                .or_else(|| discover_model(runtime, extension));
            match (executable, model) {
                (Some(executable), Some(model)) if executable.is_file() && model.is_file() => {
                    plans.push(SidecarPlan {
                        kind,
                        executable,
                        model,
                        port,
                    });
                }
                (None, None) if !configured => {}
                (Some(executable), Some(model)) => {
                    return Err(ModelError::Config(format!(
                        "Configured sidecar files are missing: {} and {}",
                        executable.display(),
                        model.display()
                    )));
                }
                _ if !configured => {}
                _ => {
                    return Err(ModelError::Config(format!(
                        "Configured {kind:?} sidecar needs both a server binary and a local model file"
                    )));
                }
            }
        }
        Ok(plans)
    }
}

fn existing(path: PathBuf) -> Option<PathBuf> {
    path.is_file().then_some(path)
}

fn resolve_path(runtime: &Path, value: &str) -> PathBuf {
    let path = PathBuf::from(value);
    if path.is_absolute() {
        path
    } else {
        runtime.join(path)
    }
}

fn discover_model(runtime: &Path, extension: &str) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    for directory in [runtime.to_path_buf(), runtime.join("models")] {
        let Ok(entries) = fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file()
                && path
                    .extension()
                    .is_some_and(|found| found.eq_ignore_ascii_case(extension))
            {
                candidates.push(path);
            }
        }
    }
    candidates.sort();
    candidates.into_iter().next()
}

pub fn command_args(
    kind: SidecarKind,
    model: &Path,
    port: u16,
) -> Result<Vec<OsString>, ModelError> {
    let model_file = model
        .file_name()
        .ok_or_else(|| ModelError::Config("Sidecar model path needs a filename".into()))?;
    let mut args = vec![
        "--host".into(),
        "127.0.0.1".into(),
        "--port".into(),
        port.to_string().into(),
    ];
    match kind {
        SidecarKind::Whisper => args.extend([
            "-m".into(),
            model_file.to_os_string(),
            "-l".into(),
            "auto".into(),
            "--inference-path".into(),
            "/audio/transcriptions".into(),
        ]),
        SidecarKind::Llama => args.extend(["-m".into(), model_file.to_os_string()]),
    }
    Ok(args)
}

pub fn available_port() -> Result<u16, ModelError> {
    TcpListener::bind(("127.0.0.1", 0))
        .and_then(|socket| socket.local_addr())
        .map(|address| address.port())
        .map_err(|error| {
            ModelError::Unavailable(format!("Could not reserve a loopback port: {error}"))
        })
}

pub fn health_is_ready(status_line: &str) -> bool {
    status_line
        .split_whitespace()
        .nth(1)
        .and_then(|status| status.parse::<u16>().ok())
        .is_some_and(|status| (200..300).contains(&status))
}

pub fn runtime_dir() -> Result<PathBuf, ModelError> {
    crate::config::default_config_dir()
        .map(|dir| dir.join("runtime"))
        .ok_or_else(|| {
            ModelError::Unavailable("Home directory unavailable for local sidecars".into())
        })
}

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::SidecarSupervisor;

#[cfg(not(target_os = "windows"))]
#[derive(Default)]
pub struct SidecarSupervisor;

#[cfg(not(target_os = "windows"))]
impl SidecarSupervisor {
    pub fn start_configured(settings: &SidecarSettings) -> Result<Self, ModelError> {
        if !settings.plans(&runtime_dir()?)?.is_empty() {
            return Err(ModelError::Config(
                "Local Windows sidecars are available only on Windows".into(),
            ));
        }
        Ok(Self)
    }

    pub fn apply_endpoints(&self, _app: &mut AppConfig) {}
}

#[cfg(test)]
mod tests {
    use super::{SidecarKind, SidecarSettings, command_args, health_is_ready};

    #[test]
    fn sidecar_config_discovers_only_installed_binary_and_model_pairs() {
        let runtime = tempfile::tempdir().unwrap();
        std::fs::create_dir(runtime.path().join("models")).unwrap();
        std::fs::write(runtime.path().join("whisper-server.exe"), []).unwrap();
        std::fs::write(runtime.path().join("models/ggml-base.bin"), []).unwrap();
        let plans = SidecarSettings::default().plans(runtime.path()).unwrap();
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].kind, SidecarKind::Whisper);
        assert_eq!(plans[0].model.file_name().unwrap(), "ggml-base.bin");
    }

    #[test]
    fn command_builder_uses_loopback_and_relative_model_filename() {
        let model = std::path::Path::new("C:/Users/Test/模型/voice.gguf");
        let args = command_args(SidecarKind::Llama, model, 43125).unwrap();
        let args = args
            .iter()
            .map(|argument| argument.to_string_lossy())
            .collect::<Vec<_>>();
        assert_eq!(
            args,
            ["--host", "127.0.0.1", "--port", "43125", "-m", "voice.gguf"]
        );
    }

    #[test]
    fn whisper_server_uses_transcription_route_and_auto_language() {
        let args = command_args(
            SidecarKind::Whisper,
            std::path::Path::new("C:/models/whisper.bin"),
            43125,
        )
        .unwrap();
        let args = args
            .iter()
            .map(|argument| argument.to_string_lossy())
            .collect::<Vec<_>>();
        assert!(args.windows(2).any(|pair| pair == ["-l", "auto"]));
        assert!(args.windows(2).any(|pair| {
            pair == ["--inference-path", "/audio/transcriptions"]
        }));
    }

    #[test]
    fn health_status_parser_requires_a_success_status() {
        assert!(health_is_ready("HTTP/1.1 200 OK"));
        assert!(health_is_ready("HTTP/1.1 204 No Content"));
        assert!(!health_is_ready("HTTP/1.1 503 Starting"));
        assert!(!health_is_ready("not-http"));
    }

    #[test]
    fn sidecar_config_rejects_control_characters() {
        let settings = SidecarSettings {
            whisper_server: Some("bad\npath.exe".into()),
            ..Default::default()
        };
        assert!(settings.validate().is_err());
    }
}
