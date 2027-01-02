//! Safe clipboard read/write and verified dictation insertion commands.
use serde::Serialize;

pub const MAX_CLIPBOARD_CHARS: usize = 4000;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipboardResult {
    pub text: String,
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DictateResult {
    pub ok: bool,
    pub inserted: bool,
    pub focused_window: Option<String>,
    pub reason: Option<String>,
}

#[tauri::command]
pub async fn clipboard_read(max_chars: Option<usize>) -> Result<ClipboardResult, String> {
    #[cfg(feature = "native")]
    {
        let limit = max_chars.unwrap_or(MAX_CLIPBOARD_CHARS).clamp(1, MAX_CLIPBOARD_CHARS);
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

#[tauri::command(async)]
pub async fn dictate_insert(text: String, paste: bool, expected_hwnd: Option<isize>) -> DictateResult {
    #[cfg(feature = "native")]
    {
        tauri::async_runtime::spawn_blocking(move || dictate_insert_blocking(text, paste, expected_hwnd))
            .await
            .unwrap_or(DictateResult {
                ok: false,
                inserted: false,
                focused_window: None,
                reason: Some("blocking task failed".into()),
            })
    }
    #[cfg(not(feature = "native"))]
    {
        let _ = (text, paste, expected_hwnd);
        DictateResult {
            ok: false,
            inserted: false,
            focused_window: None,
            reason: Some(crate::UNAVAILABLE.into()),
        }
    }
}

#[cfg(feature = "native")]
fn dictate_insert_blocking(text: String, paste: bool, expected_hwnd: Option<isize>) -> DictateResult {
    let focused_window = lowfly_hands::windows::foreground().map(|w| w.title);
    if text.is_empty() {
        return DictateResult { ok: true, inserted: false, focused_window, reason: Some("empty".into()) };
    }
    let Some(expected_hwnd) = expected_hwnd.filter(|hwnd| *hwnd > 0) else {
        return DictateResult { ok: false, inserted: false, focused_window, reason: Some("no_target".into()) };
    };
    let cancel = lowfly_hands::Cancel::default();
    match lowfly_hands::input::inject_text_verified(&text, paste, Some(expected_hwnd), &cancel) {
        Ok(()) => DictateResult { ok: true, inserted: true, focused_window, reason: None },
        Err(err) => DictateResult { ok: false, inserted: false, focused_window, reason: Some(err.to_string()) },
    }
}

#[tauri::command]
pub fn foreground_hwnd() -> isize {
    #[cfg(feature = "native")]
    {
        lowfly_hands::windows::foreground().map(|w| w.hwnd).unwrap_or(0)
    }
    #[cfg(not(feature = "native"))]
    {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;

    #[test]
    fn dictate_insert_returns_a_future() {
        fn assert_future<T: Future<Output = DictateResult>>(_: T) {}
        assert_future(dictate_insert(String::new(), false, None));
    }
}
