//! Safe clipboard read/write commands for the model (no logging of clipboard contents).
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardResult {
    pub text: String,
    pub truncated: bool,
}

#[tauri::command]
pub async fn clipboard_read(max_chars: Option<usize>) -> Result<ClipboardResult, String> {
    #[cfg(feature = "native")]
    {
        let limit = max_chars.unwrap_or(4000).clamp(1, 16_000);
        let (text, truncated) = tauri::async_runtime::spawn_blocking(move || {
            lowfly_hands::input::read_clipboard_text(limit)
        })
        .await
        .map_err(|_| "Não consegui ler a área de transferência.".to_owned())?
        .map_err(|e| format!("Não consegui ler a área de transferência: {e}"))?;
        Ok(ClipboardResult { text, truncated })
    }
    #[cfg(not(feature = "native"))]
    {
        let _ = max_chars;
        Err(crate::UNAVAILABLE.into())
    }
}

#[tauri::command]
pub async fn clipboard_write(text: String) -> Result<(), String> {
    #[cfg(feature = "native")]
    {
        tauri::async_runtime::spawn_blocking(move || {
            lowfly_hands::input::write_clipboard_text(&text)
        })
        .await
        .map_err(|_| "Não consegui copiar para a área de transferência.".to_owned())?
        .map_err(|e| format!("Não consegui copiar para a área de transferência: {e}"))
    }
    #[cfg(not(feature = "native"))]
    {
        let _ = text;
        Err(crate::UNAVAILABLE.into())
    }
}
