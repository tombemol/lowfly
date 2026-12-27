//! Volume, media keys, lock and desktop.

use serde::{Deserialize, Serialize};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{IMMDeviceEnumerator, MMDeviceEnumerator, eMultimedia, eRender};
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::Win32::System::Shutdown::LockWorkStation;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK};

use crate::com::Com;
use crate::{HandsError, Result, input};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SystemAction {
    /// 0 to 100.
    VolumeSet(u8),
    VolumeUp,
    VolumeDown,
    Mute,
    Unmute,
    MediaPlayPause,
    MediaNext,
    MediaPrev,
    Lock,
    ShowDesktop,
    TaskView,
}

const VOLUME_STEP: i32 = 10;

/// Declared before the interface it protects is created, dropped after it.
struct Volume {
    endpoint: IAudioEndpointVolume,
    _com: Com,
}

fn audio_error(error: windows::core::Error) -> HandsError {
    HandsError::os("Não achei a saída de som. Confira se o alto-falante ou fone está ligado.", error.message())
}

impl Volume {
    fn open() -> Result<Self> {
        let com = Com::mta();
        let endpoint = unsafe {
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .and_then(|devices| devices.GetDefaultAudioEndpoint(eRender, eMultimedia))
                .and_then(|device| device.Activate(CLSCTX_ALL, None))
                .map_err(audio_error)?
        };
        Ok(Self { endpoint, _com: com })
    }

    fn percent(&self) -> Result<i32> {
        let level = unsafe { self.endpoint.GetMasterVolumeLevelScalar() }.map_err(audio_error)?;
        Ok((level * 100.0).round() as i32)
    }

    fn set(&self, percent: i32) -> Result<String> {
        let percent = percent.clamp(0, 100);
        unsafe {
            self.endpoint.SetMasterVolumeLevelScalar(percent as f32 / 100.0, std::ptr::null()).map_err(audio_error)?;
            if percent > 0 {
                self.endpoint.SetMute(false, std::ptr::null()).map_err(audio_error)?;
            }
        }
        Ok(format!("volume em {percent}%"))
    }

    fn mute(&self, on: bool) -> Result<()> {
        unsafe { self.endpoint.SetMute(on, std::ptr::null()) }.map_err(audio_error)
    }
}

/// Current volume from 0 to 100, and whether the sound is off.
pub fn volume() -> Result<(u8, bool)> {
    let volume = Volume::open()?;
    let muted = unsafe { volume.endpoint.GetMute() }.map_err(audio_error)?.as_bool();
    Ok((volume.percent()?.clamp(0, 100) as u8, muted))
}

/// Does it and says what happened in a few pt-BR words.
pub fn run(action: SystemAction) -> Result<String> {
    let done = |text: &str| Ok(text.to_string());
    match action {
        SystemAction::VolumeSet(percent) => Volume::open()?.set(i32::from(percent)),
        SystemAction::VolumeUp => {
            let volume = Volume::open()?;
            volume.set(volume.percent()? + VOLUME_STEP)
        }
        SystemAction::VolumeDown => {
            let volume = Volume::open()?;
            volume.set(volume.percent()? - VOLUME_STEP)
        }
        SystemAction::Mute => Volume::open()?.mute(true).and_then(|()| done("som desligado")),
        SystemAction::Unmute => {
            let volume = Volume::open()?;
            volume.mute(false)?;
            Ok(format!("som ligado, volume em {}%", volume.percent()?))
        }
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
