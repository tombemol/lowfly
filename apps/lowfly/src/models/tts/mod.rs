//! Speech synthesis adapters. Every provider returns mono 24 kHz PCM frames.

mod openai;
#[cfg(target_os = "windows")]
mod windows;

use std::{sync::Arc, time::Duration};

use futures::future::BoxFuture;

use super::{Ctx, ModelError, Pcm, ProfileConfig};

pub const FRAME_SAMPLES: usize = 480;
pub const RATE_HZ: u32 = 24_000;
const MAX_RESAMPLED_SAMPLES: usize = 32_000_000;

pub trait Tts: Send + Sync {
    fn enabled(&self) -> bool {
        true
    }

    /// Returns 20 ms mono frames at 24 kHz. The final frame may be shorter.
    fn synthesize(
        &self,
        ctx: Ctx,
        text: String,
    ) -> BoxFuture<'static, Result<Vec<Pcm>, ModelError>>;
}

pub struct Disabled;

struct SidecarHoldingTts {
    inner: Arc<dyn Tts>,
    _sidecars: Arc<crate::sidecar::SidecarSupervisor>,
}

impl Tts for SidecarHoldingTts {
    fn enabled(&self) -> bool {
        self.inner.enabled()
    }

    fn synthesize(
        &self,
        ctx: Ctx,
        text: String,
    ) -> BoxFuture<'static, Result<Vec<Pcm>, ModelError>> {
        self.inner.synthesize(ctx, text)
    }
}

pub(super) fn hold_sidecars(
    inner: Arc<dyn Tts>,
    sidecars: Arc<crate::sidecar::SidecarSupervisor>,
) -> Arc<dyn Tts> {
    Arc::new(SidecarHoldingTts {
        inner,
        _sidecars: sidecars,
    })
}

impl Tts for Disabled {
    fn enabled(&self) -> bool {
        false
    }

    fn synthesize(&self, _: Ctx, _: String) -> BoxFuture<'static, Result<Vec<Pcm>, ModelError>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

pub fn build(profile: &ProfileConfig, api_key: Option<&str>) -> Result<Arc<dyn Tts>, ModelError> {
    match profile.adapter.as_str() {
        "disabled" => Ok(Arc::new(Disabled)),
        "windows-tts" => {
            #[cfg(target_os = "windows")]
            {
                Ok(Arc::new(windows::WindowsSpeechWinRt::new(
                    profile.language.clone(),
                )))
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = profile;
                Err(ModelError::Config(
                    "windows-tts is available only on Windows".into(),
                ))
            }
        }
        "openai-speech" => Ok(Arc::new(openai::OpenAiSpeechHttp::new(profile, api_key)?)),
        _ => Err(ModelError::Config("Unknown TTS adapter".into())),
    }
}

pub(super) fn frame(pcm: Vec<i16>) -> Vec<Pcm> {
    pcm.chunks(FRAME_SAMPLES).map(<[i16]>::to_vec).collect()
}

pub(super) fn parse_pcm_response(bytes: &[u8]) -> Result<Vec<i16>, ModelError> {
    if bytes.starts_with(b"RIFF") {
        let (rate, pcm) = parse_pcm_wav(bytes)?;
        return resample_to_24k(rate, &pcm);
    }
    if !bytes.len().is_multiple_of(2) {
        return Err(ModelError::Protocol(
            "TTS PCM response had an odd byte count".into(),
        ));
    }
    Ok(bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|sample| i16::from_le_bytes([sample[0], sample[1]]))
        .collect())
}

pub(super) fn parse_pcm_wav(bytes: &[u8]) -> Result<(u32, Vec<i16>), ModelError> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(ModelError::Protocol(
            "TTS returned an invalid WAV header".into(),
        ));
    }
    let riff_end = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    let riff_end = riff_end
        .checked_add(8)
        .ok_or_else(|| ModelError::Protocol("TTS WAV RIFF size overflowed".into()))?
        .min(bytes.len());
    if riff_end < 12 {
        return Err(ModelError::Protocol(
            "TTS WAV RIFF size did not contain a WAVE header".into(),
        ));
    }
    let mut format = None;
    let mut data = None;
    let mut cursor = 12_usize;
    while cursor.saturating_add(8) <= riff_end {
        let id = &bytes[cursor..cursor + 4];
        let size = u32::from_le_bytes(bytes[cursor + 4..cursor + 8].try_into().unwrap()) as usize;
        let start = cursor + 8;
        let end = start
            .checked_add(size)
            .filter(|end| *end <= riff_end)
            .ok_or_else(|| ModelError::Protocol("TTS returned a truncated WAV chunk".into()))?;
        match id {
            b"fmt " if size >= 16 => {
                format = Some((
                    u16::from_le_bytes(bytes[start..start + 2].try_into().unwrap()),
                    u16::from_le_bytes(bytes[start + 2..start + 4].try_into().unwrap()),
                    u32::from_le_bytes(bytes[start + 4..start + 8].try_into().unwrap()),
                    u16::from_le_bytes(bytes[start + 14..start + 16].try_into().unwrap()),
                ));
            }
            b"data" => data = Some(&bytes[start..end]),
            _ => {}
        }
        cursor = end + (size & 1);
    }
    let Some((encoding, channels, rate, bits)) = format else {
        return Err(ModelError::Protocol("TTS WAV had no format chunk".into()));
    };
    let Some(data) = data else {
        return Err(ModelError::Protocol("TTS WAV had no audio data".into()));
    };
    if encoding != 1 || channels == 0 || rate == 0 || bits != 16 {
        return Err(ModelError::Protocol(
            "TTS WAV must contain 16-bit PCM audio".into(),
        ));
    }
    let samples_per_frame = usize::from(channels);
    let frame_bytes = samples_per_frame * 2;
    if !data.len().is_multiple_of(frame_bytes) {
        return Err(ModelError::Protocol("TTS WAV data was truncated".into()));
    }
    let mut mono = Vec::with_capacity(data.len() / frame_bytes);
    for frame in data.chunks_exact(frame_bytes) {
        let sum = frame
            .as_chunks::<2>()
            .0
            .iter()
            .map(|sample| i32::from(i16::from_le_bytes([sample[0], sample[1]])))
            .sum::<i32>();
        mono.push((sum / i32::from(channels)) as i16);
    }
    Ok((rate, mono))
}

pub(super) fn resample_to_24k(input_rate: u32, pcm: &[i16]) -> Result<Vec<i16>, ModelError> {
    if !(8_000..=192_000).contains(&input_rate) {
        return Err(ModelError::Protocol(
            "TTS WAV sample rate must be between 8 kHz and 192 kHz".into(),
        ));
    }
    let output_len = resampled_output_len(pcm.len(), input_rate)?;
    if input_rate == RATE_HZ {
        return Ok(pcm.to_vec());
    }
    let mut converter = crate::audio::rate::Converter::new(input_rate, RATE_HZ);
    let mut output = Vec::with_capacity(output_len);
    for &sample in pcm {
        converter.push(f32::from(sample) / f32::from(i16::MAX), |sample| {
            output.push((sample * f32::from(i16::MAX)).round() as i16);
        });
    }
    Ok(output)
}

fn resampled_output_len(input_samples: usize, input_rate: u32) -> Result<usize, ModelError> {
    if !(8_000..=192_000).contains(&input_rate) {
        return Err(ModelError::Protocol(
            "TTS WAV sample rate must be between 8 kHz and 192 kHz".into(),
        ));
    }
    let numerator = input_samples
        .checked_mul(RATE_HZ as usize)
        .ok_or_else(|| ModelError::Protocol("Resampled TTS response is too large".into()))?;
    let rate = input_rate as usize;
    let output_len = numerator / rate + usize::from(!numerator.is_multiple_of(rate));
    if output_len > MAX_RESAMPLED_SAMPLES {
        return Err(ModelError::Protocol(
            "Resampled TTS response exceeds the 32 million sample limit".into(),
        ));
    }
    Ok(output_len)
}

pub(super) fn request_timeout(ctx: &Ctx) -> Duration {
    ctx.deadline
        .saturating_duration_since(tokio::time::Instant::now())
}

#[cfg(test)]
mod tests {
    use super::{
        FRAME_SAMPLES, MAX_RESAMPLED_SAMPLES, frame, parse_pcm_response, parse_pcm_wav,
        resample_to_24k, resampled_output_len,
    };

    fn wav(rate: u32, channels: u16, samples: &[i16]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36_u32 + (samples.len() * 2) as u32).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16_u32.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&rate.to_le_bytes());
        bytes.extend_from_slice(&(rate * u32::from(channels) * 2).to_le_bytes());
        bytes.extend_from_slice(&(channels * 2).to_le_bytes());
        bytes.extend_from_slice(&16_u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&((samples.len() * 2) as u32).to_le_bytes());
        for sample in samples {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn splits_audio_into_twenty_millisecond_frames() {
        let frames = frame(vec![0; FRAME_SAMPLES * 2 + 7]);
        assert_eq!(
            frames.iter().map(Vec::len).collect::<Vec<_>>(),
            [480, 480, 7]
        );
    }

    #[test]
    fn wav_parser_downmixes_stereo_and_resamples_to_24khz() {
        let bytes = wav(48_000, 2, &[1000, 3000, -1000, 1000]);
        let (rate, mono) = parse_pcm_wav(&bytes).unwrap();
        assert_eq!(rate, 48_000);
        assert_eq!(mono, [2000, 0]);
        assert_eq!(resample_to_24k(rate, &mono).unwrap().len(), 1);
    }

    #[test]
    fn raw_pcm_and_wav_responses_are_accepted() {
        let raw = [1_i16, -2]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect::<Vec<_>>();
        assert_eq!(parse_pcm_response(&raw).unwrap(), [1, -2]);
        assert_eq!(
            parse_pcm_response(&wav(24_000, 1, &[3, 4])).unwrap(),
            [3, 4]
        );
    }

    #[test]
    fn wav_parser_skips_odd_metadata_chunks_and_respects_riff_boundaries() {
        let original = wav(24_000, 1, &[3, -4]);
        let mut bytes = original[..12].to_vec();
        bytes.extend_from_slice(b"JUNK\x03\0\0\0abc\0");
        bytes.extend_from_slice(&original[12..]);
        let size = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&size.to_le_bytes());
        assert_eq!(parse_pcm_wav(&bytes).unwrap(), (24_000, vec![3, -4]));

        // A data chunk beyond RIFF's declared end is not part of the WAVE.
        bytes[4..8].copy_from_slice(&4_u32.to_le_bytes());
        assert!(parse_pcm_wav(&bytes).is_err());
    }

    #[test]
    fn wav_parser_respects_the_declared_riff_boundary() {
        let mut bytes = wav(24_000, 1, &[3, -4]);
        // A valid data chunk past the RIFF boundary must not be read.
        bytes[4..8].copy_from_slice(&16_u32.to_le_bytes());
        assert!(parse_pcm_wav(&bytes).is_err());

        let mut trailing = wav(24_000, 1, &[3, -4]);
        trailing.extend_from_slice(b"junk outside RIFF");
        assert_eq!(parse_pcm_wav(&trailing).unwrap(), (24_000, vec![3, -4]));
    }

    #[test]
    fn resampling_rejects_unreasonable_rates_and_output_sizes() {
        for rate in [1, 7_999, 192_001] {
            assert!(resample_to_24k(rate, &[1]).is_err());
        }
        assert!(resampled_output_len(MAX_RESAMPLED_SAMPLES / 3 + 1, 8_000).is_err());
        assert_eq!(resampled_output_len(8_000, 8_000).unwrap(), 24_000);
    }
}
