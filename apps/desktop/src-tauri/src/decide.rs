//! Optional, pinned, local end-of-utterance model. No audio persists across calls.
use lowfly_decide::{EouDecision, EouEngine};
use std::{env, path::PathBuf, sync::Mutex};
use tauri::ipc::{InvokeBody, Request};

static ENGINE: Mutex<Option<EouEngine>> = Mutex::new(None);
const MAX_PCM_BYTES: usize = 8 * 16_000 * 2;

// Keep in sync with scripts/local-voice-runtime.ps1. The webview cannot select a DLL.
fn model_dir() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("LOWFLY_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        let root = PathBuf::from(dir);
        return root.is_absolute().then(|| root.join("decide"));
    }
    let config = PathBuf::from(env::var_os("USERPROFILE")?).join(".config");
    let root = config.join("lowfly/runtime");
    let legacy = config.join("deskdive/runtime");
    Some(
        if !root.is_dir() && legacy.is_dir() {
            legacy
        } else {
            root
        }
        .join("decide"),
    )
}

#[tauri::command]
pub async fn prepare_eou() -> bool {
    tauri::async_runtime::spawn_blocking(|| {
        let Ok(mut engine) = ENGINE.lock() else {
            return false;
        };
        if engine.is_none() {
            *engine = model_dir().and_then(|dir| EouEngine::load(&dir).ok());
        }
        engine.is_some()
    })
    .await
    .unwrap_or(false)
}

fn decode_pcm(bytes: &[u8]) -> Option<Vec<i16>> {
    if bytes.is_empty() || bytes.len() > MAX_PCM_BYTES || !bytes.len().is_multiple_of(2) {
        return None;
    }
    Some(
        bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair))
            .collect(),
    )
}

#[tauri::command]
pub async fn classify_eou(request: Request<'_>) -> Result<Option<EouDecision>, String> {
    let InvokeBody::Raw(bytes) = request.body() else {
        return Ok(None);
    };
    let Some(pcm) = decode_pcm(bytes) else {
        return Ok(None);
    };
    // Skip overlapping pauses instead of queuing stale audio behind inference.
    Ok(tauri::async_runtime::spawn_blocking(move || {
        ENGINE.try_lock().ok()?.as_mut()?.classify(&pcm).ok()
    })
    .await
    .unwrap_or(None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_pcm16_le() {
        assert_eq!(
            decode_pcm(&[0, 128, 255, 127, 255, 255]),
            Some(vec![i16::MIN, i16::MAX, -1])
        );
        assert!(decode_pcm(&[]).is_none());
        assert!(decode_pcm(&[1]).is_none());
        assert!(decode_pcm(&vec![0; MAX_PCM_BYTES + 2]).is_none());
        assert_eq!(decode_pcm(&vec![0; MAX_PCM_BYTES]).unwrap().len(), 128_000);
    }
}
