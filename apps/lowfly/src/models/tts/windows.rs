use futures::FutureExt;
use windows::{
    Media::SpeechSynthesis::SpeechSynthesizer,
    Storage::Streams::DataReader,
    Win32::{
        Foundation::RPC_E_CHANGED_MODE,
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize},
    },
    core::HSTRING,
};

use crate::models::{Ctx, ModelError};

use super::{Tts, frame, parse_pcm_wav, resample_to_24k};

#[derive(Clone)]
pub struct WindowsSpeechWinRt {
    language: Option<String>,
}

impl WindowsSpeechWinRt {
    pub fn new(language: Option<String>) -> Self {
        Self { language }
    }
}

impl Tts for WindowsSpeechWinRt {
    fn synthesize(
        &self,
        ctx: Ctx,
        text: String,
    ) -> futures::future::BoxFuture<'static, Result<Vec<Vec<i16>>, ModelError>> {
        let language = self.language.clone();
        async move {
            if ctx.cancellation_token.is_cancelled() {
                return Err(ModelError::Cancelled);
            }
            let synthesis =
                tokio::task::spawn_blocking(move || synthesize_sync(&text, language.as_deref()))
                    .await
                    .map_err(|error| {
                        ModelError::Unavailable(format!("WinRT speech task failed: {error}"))
                    })??;
            if ctx.cancellation_token.is_cancelled() {
                return Err(ModelError::Cancelled);
            }
            Ok(frame(synthesis))
        }
        .boxed()
    }
}

fn synthesize_sync(text: &str, language: Option<&str>) -> Result<Vec<i16>, ModelError> {
    let initialized = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let uninitialize = match initialized {
        initialized if initialized.is_ok() => true,
        RPC_E_CHANGED_MODE => false,
        error => {
            return Err(ModelError::Unavailable(format!(
                "Could not initialize COM for Windows speech (HRESULT 0x{:08x})",
                error.0 as u32
            )));
        }
    };
    let result = synthesize_on_com_thread(text, language);
    if uninitialize {
        unsafe { CoUninitialize() };
    }
    result
}

fn synthesize_on_com_thread(text: &str, language: Option<&str>) -> Result<Vec<i16>, ModelError> {
    let synth = SpeechSynthesizer::new()
        .map_err(|error| ModelError::Unavailable(format!("WinRT speech unavailable: {error}")))?;
    if let Some(language) = language
        && !language.eq_ignore_ascii_case("auto")
    {
        let voices = SpeechSynthesizer::AllVoices().map_err(|error| {
            ModelError::Unavailable(format!("Could not list speech voices: {error}"))
        })?;
        let wanted = language.to_ascii_lowercase();
        let mut selected = None;
        for index in 0..voices.Size().unwrap_or(0) {
            let voice = voices.GetAt(index).map_err(|error| {
                ModelError::Unavailable(format!("Could not read speech voice: {error}"))
            })?;
            let voice_language = voice
                .Language()
                .map_err(|error| {
                    ModelError::Unavailable(format!("Could not read voice language: {error}"))
                })?
                .to_string_lossy()
                .to_ascii_lowercase();
            let exact = voice_language == wanted;
            let family = wanted.starts_with("pt-") && voice_language.starts_with("pt-")
                || wanted.starts_with("en-") && voice_language.starts_with("en-");
            if exact || family {
                selected = Some(voice);
                if exact {
                    break;
                }
            }
        }
        if let Some(voice) = selected {
            synth.SetVoice(&voice).map_err(|error| {
                ModelError::Unavailable(format!("Could not select speech voice: {error}"))
            })?;
        }
    }
    let stream = synth
        .SynthesizeTextToStreamAsync(&HSTRING::from(text))
        .and_then(|operation| operation.join())
        .map_err(|error| {
            ModelError::Unavailable(format!("Windows speech synthesis failed: {error}"))
        })?;
    let size = stream.Size().map_err(|error| {
        ModelError::Protocol(format!("Could not read Windows speech stream: {error}"))
    })?;
    let size = u32::try_from(size)
        .map_err(|_| ModelError::Protocol("Windows speech response is too large".into()))?;
    let input = stream.GetInputStreamAt(0).map_err(|error| {
        ModelError::Protocol(format!("Could not open Windows speech stream: {error}"))
    })?;
    let reader = DataReader::CreateDataReader(&input).map_err(|error| {
        ModelError::Protocol(format!("Could not read Windows speech stream: {error}"))
    })?;
    reader
        .LoadAsync(size)
        .and_then(|operation| operation.join())
        .map_err(|error| {
            ModelError::Protocol(format!("Could not load Windows speech stream: {error}"))
        })?;
    let mut bytes = vec![0; size as usize];
    reader.ReadBytes(&mut bytes).map_err(|error| {
        ModelError::Protocol(format!("Could not decode Windows speech stream: {error}"))
    })?;
    let (rate, pcm) = parse_pcm_wav(&bytes)?;
    resample_to_24k(rate, &pcm)
}

#[cfg(test)]
mod tests {
    use super::{SpeechSynthesizer, WindowsSpeechWinRt, synthesize_sync};
    use crate::{
        control::ExecutionMode,
        models::{Ctx, tts::Tts},
    };
    use std::time::Duration;
    use tokio_util::sync::CancellationToken;

    fn has_installed_voice_pack() -> bool {
        let voices = SpeechSynthesizer::AllVoices()
            .expect("Could not enumerate installed Windows speech voices");
        let voice_count = voices
            .Size()
            .expect("Could not count installed Windows speech voices");
        if voice_count == 0 {
            eprintln!(
                "Skipping WinRT offline synthesis: Windows reports no installed speech voice pack"
            );
            return false;
        }
        true
    }

    #[test]
    fn whitespace_synthesizes_to_silence() {
        if !has_installed_voice_pack() {
            return;
        }
        assert!(synthesize_sync(" \t\n", Some("pt-BR")).unwrap().is_empty());
    }

    #[tokio::test]
    async fn windows_speech_synthesizes_offline_24khz_mono_pcm16_frames() {
        if !has_installed_voice_pack() {
            return;
        }

        let ctx = Ctx {
            budget: None,
            memory: Default::default(),
            execution_mode: ExecutionMode::default(),
            command_origin: None,
            session_id: "windows-tts-test".into(),
            generation_id: 1,
            deadline: tokio::time::Instant::now() + Duration::from_secs(30),
            cancellation_token: CancellationToken::new(),
        };
        let frames = WindowsSpeechWinRt::new(None)
            .synthesize(ctx, "Hello from DeskDive, offline voice test.".into())
            .await
            .expect("Windows WinRT offline speech synthesis failed");

        assert!(
            !frames.is_empty(),
            "offline synthesis returned no PCM frames"
        );
        assert_eq!(super::super::RATE_HZ, 24_000);
        assert_eq!(super::super::FRAME_SAMPLES, 480);
        assert!(
            frames
                .iter()
                .all(|frame| !frame.is_empty() && frame.len() <= 480)
        );
        assert!(
            frames[..frames.len() - 1]
                .iter()
                .all(|frame| frame.len() == 480)
        );
    }
}
