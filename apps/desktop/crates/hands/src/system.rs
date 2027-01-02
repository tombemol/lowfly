//! Volume, media keys, lock and desktop.

use std::sync::Mutex;
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator, eMultimedia, eRender};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK};

use crate::com::{Com, take_pwstr};
use crate::{HandsError, Result, input, media};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SystemAction {
    /// 0 to 100.
    VolumeSet(u8),
    VolumeUp,
    VolumeDown,
    Mute,
    Unmute,
    MediaPlay,
    MediaPause,
    MediaPlayPause,
    MediaNext,
    MediaPrev,
    Lock,
    ShowDesktop,
    TaskView,
}

const VOLUME_STEP: i32 = 10;
const AUDIO_TIMEOUT: Duration = Duration::from_secs(5);

fn audio_error(error: windows::core::Error) -> HandsError {
    HandsError::os("Não achei a saída de som. Confira se o alto-falante ou fone está ligado.", error.message())
}

#[derive(Default)]
struct AudioCache {
    enumerator: Option<IMMDeviceEnumerator>,
    endpoint: Option<(String, IAudioEndpointVolume)>,
}

impl AudioCache {
    fn invalidate(&mut self) {
        self.endpoint = None;
        self.enumerator = None;
    }

    fn ensure_endpoint(&mut self) -> Result<&IAudioEndpointVolume> {
        let enumerator = match &self.enumerator {
            Some(existing) => existing,
            None => {
                let created: IMMDeviceEnumerator =
                    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(audio_error)?;
                self.enumerator.insert(created)
            }
        };
        let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) }.map_err(audio_error)?;
        let device_id = unsafe { device.GetId() }
            .map_err(audio_error)
            .and_then(|raw| {
                take_pwstr(raw).ok_or_else(|| {
                    HandsError::Os("Não achei a saída de som. Confira se o alto-falante ou fone está ligado.".into())
                })
            })?;
        let reuse = self.endpoint.as_ref().is_some_and(|(cached_id, _)| cached_id == &device_id);
        if !reuse {
            let activated: IAudioEndpointVolume = unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(audio_error)?;
            self.endpoint = Some((device_id, activated));
        }
        Ok(&self.endpoint.as_ref().expect("endpoint populated").1)
    }

    fn with_endpoint<T>(&mut self, op: impl Fn(&IAudioEndpointVolume) -> Result<T>) -> Result<T> {
        let first = self.ensure_endpoint().and_then(&op);
        if first.is_ok() {
            return first;
        }
        // Invalidate and reopen cleanly on any COM/device error or device transition.
        self.invalidate();
        self.ensure_endpoint().and_then(op)
    }
}

fn ep_percent(endpoint: &IAudioEndpointVolume) -> Result<i32> {
    let level = unsafe { endpoint.GetMasterVolumeLevelScalar() }.map_err(audio_error)?;
    Ok((level * 100.0).round() as i32)
}

fn ep_set(endpoint: &IAudioEndpointVolume, percent: i32) -> Result<String> {
    let percent = percent.clamp(0, 100);
    unsafe {
        endpoint.SetMasterVolumeLevelScalar(percent as f32 / 100.0, std::ptr::null()).map_err(audio_error)?;
        if percent > 0 {
            endpoint.SetMute(false, std::ptr::null()).map_err(audio_error)?;
        }
    }
    Ok(format!("volume em {percent}%"))
}

fn ep_mute(endpoint: &IAudioEndpointVolume, on: bool) -> Result<()> {
    unsafe { endpoint.SetMute(on, std::ptr::null()) }.map_err(audio_error)
}

enum AudioOp {
    Get,
    Set(i32),
    Delta(i32),
    Mute(bool),
    Unmute,
}

enum AudioReply {
    Volume(u8, bool),
    Message(String),
}

struct AudioRequest {
    op: AudioOp,
    reply: Sender<Result<AudioReply>>,
}

static AUDIO_WORKER: Mutex<Option<Sender<AudioRequest>>> = Mutex::new(None);

fn spawn_audio_worker() -> Result<Sender<AudioRequest>> {
    let (tx, rx) = channel::<AudioRequest>();
    std::thread::Builder::new()
        .name("lowfly-audio".into())
        .spawn(move || {
            // Keep MTA COM alive for the lifetime of the worker; drop COM objects before `_com`.
            let _com = Com::mta();
            let mut cache = AudioCache::default();
            while let Ok(request) = rx.recv() {
                let result = cache.with_endpoint(|endpoint| match request.op {
                    AudioOp::Get => {
                        let muted = unsafe { endpoint.GetMute() }.map_err(audio_error)?.as_bool();
                        Ok(AudioReply::Volume(ep_percent(endpoint)?.clamp(0, 100) as u8, muted))
                    }
                    AudioOp::Set(percent) => ep_set(endpoint, percent).map(AudioReply::Message),
                    AudioOp::Delta(delta) => ep_set(endpoint, ep_percent(endpoint)? + delta).map(AudioReply::Message),
                    AudioOp::Mute(on) => ep_mute(endpoint, on).map(|()| AudioReply::Message("som desligado".to_string())),
                    AudioOp::Unmute => {
                        ep_mute(endpoint, false)?;
                        Ok(AudioReply::Message(format!("som ligado, volume em {}%", ep_percent(endpoint)?)))
                    }
                });
                let _ = request.reply.send(result);
            }
            drop(cache);
        })
        .map_err(|e| HandsError::os("Não consegui iniciar o controle de volume.", e))?;
    Ok(tx)
}

fn call_audio(op: AudioOp) -> Result<AudioReply> {
    let (reply_tx, reply_rx) = channel();
    let request = AudioRequest { op, reply: reply_tx };
    let mut worker = AUDIO_WORKER.lock().unwrap_or_else(|e| e.into_inner());
    let pending = match worker.as_ref() {
        Some(tx) => tx.send(request).err().map(|e| e.0),
        None => Some(request),
    };
    if let Some(request) = pending {
        let tx = spawn_audio_worker()?;
        tx.send(request)
            .map_err(|_| HandsError::Os("O controle de volume foi encerrado inesperadamente.".into()))?;
        *worker = Some(tx);
    }
    drop(worker);
    reply_rx
        .recv_timeout(AUDIO_TIMEOUT)
        .map_err(|_| HandsError::Os("O dispositivo de áudio demorou para responder.".into()))?
}

/// Current volume from 0 to 100, and whether the sound is off.
pub fn volume() -> Result<(u8, bool)> {
    match call_audio(AudioOp::Get)? {
        AudioReply::Volume(level, muted) => Ok((level, muted)),
        AudioReply::Message(_) => Err(HandsError::Os("Resposta inesperada do controle de volume.".into())),
    }
}

fn audio_message(op: AudioOp) -> Result<String> {
    match call_audio(op)? {
        AudioReply::Message(text) => Ok(text),
        AudioReply::Volume(_, _) => Err(HandsError::Os("Resposta inesperada do controle de volume.".into())),
    }
}

/// Does it and says what happened in a few pt-BR words.
pub fn run(action: SystemAction) -> Result<String> {
    let done = |text: &str| Ok(text.to_string());
    match action {
        SystemAction::VolumeSet(percent) => audio_message(AudioOp::Set(i32::from(percent))),
        SystemAction::VolumeUp => audio_message(AudioOp::Delta(VOLUME_STEP)),
        SystemAction::VolumeDown => audio_message(AudioOp::Delta(-VOLUME_STEP)),
        SystemAction::Mute => audio_message(AudioOp::Mute(true)),
        SystemAction::Unmute => audio_message(AudioOp::Unmute),
        SystemAction::MediaPlay => media::set_playing(true),
        SystemAction::MediaPause => media::set_playing(false),
        SystemAction::MediaPlayPause => input::tap_key(VK_MEDIA_PLAY_PAUSE).and_then(|()| done("tocar ou pausar")),
        SystemAction::MediaNext => input::tap_key(VK_MEDIA_NEXT_TRACK).and_then(|()| done("próxima faixa")),
        SystemAction::MediaPrev => input::tap_key(VK_MEDIA_PREV_TRACK).and_then(|()| done("faixa anterior")),
        SystemAction::Lock => unsafe { LockWorkStation() }
            .map_err(|e| HandsError::os("Não consegui bloquear a tela. Use Win+L.", e.message()))
            .and_then(|()| done("tela bloqueada")),
        SystemAction::ShowDesktop => input::key_chord("win+d", 1).and_then(|()| done("área de trabalho")),
        SystemAction::TaskView => input::key_chord("win+tab", 1).and_then(|()| done("visão de tarefas")),
    }
}
