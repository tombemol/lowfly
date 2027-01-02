//! Local Smart Turn v3.2 end-of-speech classification on ONNX Runtime CPU.
//!
//! The Whisper feature frontend follows the published Pipecat implementation
//! (BSD-2-Clause), which in turn follows Hugging Face Whisper feature
//! extraction (Apache-2.0). It uses Slaney-normalized 80-band log-mel features.

use std::{
    fs::File,
    io::{self, Read},
    os::windows::fs::OpenOptionsExt,
    panic::catch_unwind,
    path::{Path, PathBuf},
    time::Instant,
};

use ort::{session::Session, value::Tensor};
use rustfft::{Fft, FftPlanner, num_complex::Complex};
use serde::Serialize;
use sha2::{Digest, Sha256};
use thiserror::Error;

const SAMPLE_RATE: usize = 16_000;
const MAX_AUDIO_SAMPLES: usize = SAMPLE_RATE * 8;
const FFT_SIZE: usize = 400;
const HOP_LENGTH: usize = 160;
const MEL_BANDS: usize = 80;
const FEATURE_FRAMES: usize = 800;
const MEL_FLOOR: f64 = 1.0e-10;
const NORMALIZATION_VARIANCE_EPSILON: f32 = 1.0e-7;
const FILE_SHARE_READ: u32 = 1;

pub const MODEL_FILENAME: &str = "smart-turn-v3.2-cpu.onnx";
pub const RUNTIME_FILENAME: &str = "onnxruntime.dll";
pub const MODEL_SHA256: &str = "2bb026316b14a660486a75b1733cd3fbab8c2fd0314dc9af7be49f8cca967e4f";
pub const RUNTIME_DLL_SHA256: &str =
    "579b636403983254346a5c1d80bd28f1519cd1e284cd204f8d4ff41f8d711559";

/// End-of-speech verdict. `ms` is end-to-end preprocessing and inference time.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EouDecision {
    pub complete: bool,
    pub probability: f32,
    pub ms: u64,
}

#[derive(Debug, Error)]
pub enum EouError {
    #[error("could not read required asset {path}: {source}")]
    AssetRead {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("SHA-256 mismatch for {asset}: expected {expected}, got {actual}")]
    IntegrityMismatch {
        asset: &'static str,
        expected: &'static str,
        actual: String,
    },
    #[error("audio must contain at least one PCM sample")]
    EmptyAudio,
    #[error("ONNX Runtime error: {0}")]
    Runtime(String),
    #[error("Smart Turn returned an invalid probability")]
    InvalidProbability,
}

/// Loaded Smart Turn v3.2 CPU model and its Whisper feature frontend.
pub struct EouEngine {
    session: Session,
    fft: std::sync::Arc<dyn Fft<f64>>,
    mel_filters: Vec<Vec<(usize, f64)>>,
}

impl EouEngine {
    /// Loads the pinned ONNX Runtime DLL and model from `dir` after verifying
    /// each file against the compiled SHA-256 pins.
    pub fn load(dir: &Path) -> Result<Self, EouError> {
        let resolve = |name: &str| {
            let path = dir.join(name);
            path.canonicalize()
                .map_err(|source| EouError::AssetRead { path, source })
        };
        let runtime_path = resolve(RUNTIME_FILENAME)?;
        let model_path = resolve(MODEL_FILENAME)?;

        // Held until both are loaded, so that the files that were checked are the ones that run.
        let _runtime = verify_asset(&runtime_path, RUNTIME_FILENAME, RUNTIME_DLL_SHA256)?;
        let _model = verify_asset(&model_path, MODEL_FILENAME, MODEL_SHA256)?;
        init_runtime(&runtime_path)?;

        let session = Session::builder()
            .and_then(|b| b.with_intra_threads(4))
            .and_then(|b| b.with_intra_op_spinning(false))
            .and_then(|b| b.with_inter_op_spinning(false))
            .map_err(|error| EouError::Runtime(error.to_string()))?
            .commit_from_file(&model_path)
            .map_err(|error| EouError::Runtime(error.to_string()))?;

        let mut planner = FftPlanner::<f64>::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);

        Ok(Self {
            session,
            fft,
            mel_filters: build_mel_filters(),
        })
    }

    /// Classifies 16 kHz mono signed 16-bit PCM, using at most the most recent
    /// eight seconds. Short clips are left-padded with silence as Pipecat does.
    pub fn classify(&mut self, pcm: &[i16]) -> Result<EouDecision, EouError> {
        if pcm.is_empty() {
            return Err(EouError::EmptyAudio);
        }

        let pcm = &pcm[pcm.len().saturating_sub(MAX_AUDIO_SAMPLES)..];
        let started = Instant::now();
        let features = self.features(pcm);
        let input = Tensor::from_array(([1_usize, MEL_BANDS, FEATURE_FRAMES], features))
            .map_err(|error| EouError::Runtime(error.to_string()))?;
        let outputs = self
            .session
            .run(ort::inputs!["input_features" => input])
            .map_err(|error| EouError::Runtime(error.to_string()))?;
        if outputs.len() == 0 {
            return Err(EouError::Runtime("model returned no outputs".to_owned()));
        }
        let output = &outputs[0];
        let (_, probabilities) = output
            .try_extract_tensor::<f32>()
            .map_err(|error| EouError::Runtime(error.to_string()))?;
        let probability = *probabilities
            .first()
            .ok_or_else(|| EouError::Runtime("model returned an empty output".to_owned()))?;
        if !probability.is_finite() || !(0.0..=1.0).contains(&probability) {
            return Err(EouError::InvalidProbability);
        }

        Ok(EouDecision {
            complete: probability > 0.5,
            probability,
            ms: started.elapsed().as_millis().clamp(1, u64::MAX as u128) as u64,
        })
    }

    fn features(&self, pcm: &[i16]) -> Vec<f32> {
        compute_features(&*self.fft, &self.mel_filters, pcm)
    }
}

/// Loads the DLL once per process. `ort` panics when it does not load, as on a Windows
/// without the Visual C++ runtime.
fn init_runtime(path: &Path) -> Result<(), EouError> {
    catch_unwind(|| {
        // Microsoft's build reports every inference to Windows telemetry unless told not to.
        ort::init_from(path.to_string_lossy())
            .with_telemetry(false)
            .commit()
    })
    .map_err(|_| EouError::Runtime(format!("{} did not load", path.display())))?
    .map_err(|error| EouError::Runtime(error.to_string()))?;
    Ok(())
}

fn compute_features(fft: &dyn Fft<f64>, mel_filters: &[Vec<(usize, f64)>], pcm: &[i16]) -> Vec<f32> {
    let mut waveform = vec![0.0_f32; MAX_AUDIO_SAMPLES];
    let start = MAX_AUDIO_SAMPLES - pcm.len();
    for (destination, sample) in waveform[start..].iter_mut().zip(pcm) {
        *destination = f32::from(*sample) / 32768.0;
    }

    // WhisperFeatureExtractor normalizes its float32 waveform before the FFT;
    // the leading zeros are part of this eight-second analysis window.
    let mean = waveform.iter().copied().sum::<f32>() / MAX_AUDIO_SAMPLES as f32;
    let variance = waveform
        .iter()
        .map(|sample| {
            let difference = *sample - mean;
            difference * difference
        })
        .sum::<f32>()
        / MAX_AUDIO_SAMPLES as f32;
    let deviation = (variance + NORMALIZATION_VARIANCE_EPSILON).sqrt();
    for sample in &mut waveform {
        *sample = (*sample - mean) / deviation;
    }

    let mut padded = vec![0.0_f64; MAX_AUDIO_SAMPLES + FFT_SIZE];
    let pad = FFT_SIZE / 2;
    for i in 0..pad {
        padded[i] = f64::from(waveform[pad - i]);
        padded[pad + MAX_AUDIO_SAMPLES + i] = f64::from(waveform[MAX_AUDIO_SAMPLES - 2 - i]);
    }
    for (destination, sample) in padded[pad..pad + MAX_AUDIO_SAMPLES]
        .iter_mut()
        .zip(waveform)
    {
        *destination = f64::from(sample);
    }

    let window = periodic_hann_window();
    let mut spectrum = vec![Complex::new(0.0_f64, 0.0_f64); FFT_SIZE];
    let mut log_mel = vec![0.0_f64; MEL_BANDS * FEATURE_FRAMES];
    for frame in 0..FEATURE_FRAMES {
        let offset = frame * HOP_LENGTH;
        for (i, value) in spectrum.iter_mut().enumerate() {
            *value = Complex::new(padded[offset + i] * window[i], 0.0);
        }
        fft.process(&mut spectrum);
        // Triangular filters touch very few FFT bins. Skip zero coefficients without
        // changing the accumulation order of the contributing bins.
        for (mel, filter) in mel_filters.iter().enumerate() {
            let mut energy = 0.0_f64;
            for &(bin, weight) in filter {
                let coefficient = spectrum[bin];
                let power = coefficient.re * coefficient.re + coefficient.im * coefficient.im;
                energy += weight * power;
            }
            log_mel[mel * FEATURE_FRAMES + frame] = energy.max(MEL_FLOOR).log10();
        }
    }

    let max_log = log_mel.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let floor = max_log - 8.0;
    log_mel
        .into_iter()
        .map(|value| ((value.max(floor) + 4.0) / 4.0) as f32)
        .collect()
}

/// No other process can write, rename or delete the file while the returned handle is open.
fn verify_asset(path: &Path, asset: &'static str, expected: &'static str) -> Result<File, EouError> {
    let (file, actual) = hash_file(path).map_err(|source| EouError::AssetRead {
        path: path.to_path_buf(),
        source,
    })?;
    let actual = format_digest(&actual);
    if actual != expected {
        return Err(EouError::IntegrityMismatch {
            asset,
            expected,
            actual,
        });
    }
    Ok(file)
}

fn hash_file(path: &Path) -> io::Result<(File, [u8; 32])> {
    let mut file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok((file, hasher.finalize().into()))
}

fn format_digest(digest: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(64);
    for byte in digest {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

fn periodic_hann_window() -> Vec<f64> {
    (0..FFT_SIZE)
        .map(|index| 0.5 - 0.5 * (std::f64::consts::TAU * index as f64 / FFT_SIZE as f64).cos())
        .collect()
}

fn build_mel_filters() -> Vec<Vec<(usize, f64)>> {
    let mel_min = hz_to_mel_slaney(0.0);
    let mel_max = hz_to_mel_slaney(SAMPLE_RATE as f64 / 2.0);
    let mel_points: Vec<f64> = (0..MEL_BANDS + 2)
        .map(|index| mel_min + (mel_max - mel_min) * index as f64 / (MEL_BANDS + 1) as f64)
        .collect();
    let filter_frequencies: Vec<f64> = mel_points.into_iter().map(mel_to_hz_slaney).collect();
    let mut filters = vec![Vec::new(); MEL_BANDS];

    for mel in 0..MEL_BANDS {
        let left = filter_frequencies[mel];
        let center = filter_frequencies[mel + 1];
        let right = filter_frequencies[mel + 2];
        let normalization = 2.0 / (right - left);
        for bin in 0..=FFT_SIZE / 2 {
            let frequency = SAMPLE_RATE as f64 * bin as f64 / FFT_SIZE as f64;
            let down = (frequency - left) / (center - left);
            let up = (right - frequency) / (right - center);
            let weight = down.min(up).max(0.0) * normalization;
            if weight > 0.0 {
                filters[mel].push((bin, weight));
            }
        }
    }
    filters
}

fn hz_to_mel_slaney(hz: f64) -> f64 {
    if hz >= 1000.0 {
        15.0 + (hz / 1000.0).ln() * (27.0 / 6.4_f64.ln())
    } else {
        3.0 * hz / 200.0
    }
}

fn mel_to_hz_slaney(mel: f64) -> f64 {
    if mel >= 15.0 {
        1000.0 * ((6.4_f64.ln() / 27.0) * (mel - 15.0)).exp()
    } else {
        200.0 * mel / 3.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_runtime_and_wrong_hash_are_rejected_before_loading() {
        assert!(matches!(EouEngine::load(Path::new("nonexistent-runtime")), Err(EouError::AssetRead { .. })));
        assert!(matches!(
            verify_asset(Path::new("Cargo.toml"), RUNTIME_FILENAME, RUNTIME_DLL_SHA256),
            Err(EouError::IntegrityMismatch { .. })
        ));
    }

    #[test]
    fn whisper_features_have_expected_shape_and_finite_values() {
        let mut planner = FftPlanner::<f64>::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);
        let features = compute_features(&*fft, &build_mel_filters(), &vec![0; SAMPLE_RATE]);
        assert_eq!(features.len(), MEL_BANDS * FEATURE_FRAMES);
        assert!(features.iter().all(|value| value.is_finite()));
    }

    #[test]
    fn short_audio_sits_at_the_end_of_the_window() {
        let fft = FftPlanner::<f64>::new().plan_fft_forward(FFT_SIZE);
        let speech: Vec<i16> = (0..SAMPLE_RATE).map(|i| (i % 80 * 200) as i16).collect();
        let mut window = vec![0; MAX_AUDIO_SAMPLES - speech.len()];
        window.extend(&speech);
        let filters = build_mel_filters();
        assert_eq!(compute_features(&*fft, &filters, &speech), compute_features(&*fft, &filters, &window));
    }

    #[test]
    fn a_checked_file_cannot_be_swapped_before_it_loads() {
        const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let path = std::env::temp_dir().join(format!("lowfly-decide-{}.bin", std::process::id()));
        std::fs::write(&path, "abc").unwrap();
        let checked = verify_asset(&path, "test", ABC).unwrap();
        assert!(std::fs::write(&path, "other").is_err());
        assert!(std::fs::rename(&path, path.with_extension("moved")).is_err());
        drop(checked);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_runtime_that_does_not_load_is_an_error() {
        // ort keeps the first DLL path for the life of the process, so this runs in its own.
        if std::env::var_os("LOWFLY_BROKEN_RUNTIME").is_none() {
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "tests::a_runtime_that_does_not_load_is_an_error"])
                .env("LOWFLY_BROKEN_RUNTIME", "1")
                .status();
            return assert!(child.unwrap().success());
        }
        assert!(matches!(init_runtime(Path::new("Cargo.toml")), Err(EouError::Runtime(_))));
    }

    #[test]
    fn decision_serializes_with_camel_case_keys() {
        let decision = EouDecision {
            complete: true,
            probability: 0.75,
            ms: 12,
        };
        let json = serde_json::to_value(decision).expect("decision serializes");
        assert_eq!(json["complete"], true);
        assert_eq!(json["probability"], 0.75);
        assert_eq!(json["ms"], 12);
    }

    #[test]
    #[ignore = "requires pinned runtime/model and a 16 kHz mono speech WAV in LOWFLY_SMART_TURN_VALIDATION_DIR"]
    fn real_model_runs_on_local_synthesized_speech() {
        let directory = PathBuf::from(
            std::env::var_os("LOWFLY_SMART_TURN_VALIDATION_DIR")
                .expect("set LOWFLY_SMART_TURN_VALIDATION_DIR"),
        );
        let wav_path = directory.join("synthetic-speech.wav");
        let reader = hound::WavReader::open(wav_path).expect("open synthesized speech wav");
        let spec = reader.spec();
        assert_eq!(spec.channels, 1);
        assert_eq!(spec.sample_rate, SAMPLE_RATE as u32);
        assert_eq!(spec.bits_per_sample, 16);
        assert_eq!(spec.sample_format, hound::SampleFormat::Int);
        let pcm = reader
            .into_samples::<i16>()
            .collect::<Result<Vec<_>, _>>()
            .expect("decode synthesized speech");
        let mut engine = EouEngine::load(&directory).expect("load pinned Smart Turn assets");
        let result = engine.classify(&pcm).expect("infer synthesized speech");
        eprintln!("real Smart Turn result: {result:?}");
        assert!((0.0..=1.0).contains(&result.probability));
        let mut times = Vec::new();
        for _ in 0..20 {
            let repeat = engine.classify(&pcm).expect("warm inference");
            assert!((result.probability - repeat.probability).abs() < 1e-4);
            times.push(repeat.ms);
        }
        times.sort_unstable();
        eprintln!("warm inference n=20 p50={} ms p95={} ms", times[9], times[18]);
    }
}
