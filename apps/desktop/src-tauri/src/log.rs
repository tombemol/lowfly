//! Small rotating log. Never receives keys or screen contents.
use std::{fs, io::Write, path::PathBuf, sync::Mutex};

const MAX_BYTES: u64 = 2 * 1024 * 1024;
static LOCK: Mutex<()> = Mutex::new(());

pub fn dir() -> PathBuf {
    crate::paths::data_dir().join("logs")
}

pub fn path() -> PathBuf {
    dir().join("lowfly.log")
}

pub fn info(message: impl AsRef<str>) {
    line("info", message.as_ref());
}

pub fn warn(message: impl AsRef<str>) {
    line("warn", message.as_ref());
}

pub fn error(message: impl AsRef<str>) {
    line("error", message.as_ref());
}

pub fn line(level: &str, message: &str) {
    let text = scrub(message);
    let entry = format!("{} {level:<5} {text}\n", crate::win32::local_timestamp());
    #[cfg(debug_assertions)]
    eprint!("{entry}");
    if cfg!(test) {
        return;
    }
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = path();
    let _ = fs::create_dir_all(dir());
    if fs::metadata(&path).is_ok_and(|m| m.len() > MAX_BYTES) {
        let _ = fs::rename(&path, path.with_extension("old.log"));
    }
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = file.write_all(entry.as_bytes());
    }
}

/// One line, bounded, and without anything that looks like an API key.
fn scrub(message: &str) -> String {
    let flat: String = message.chars().take(2000).map(|c| if c.is_control() { ' ' } else { c }).collect();
    let mut out = String::with_capacity(flat.len());
    let mut rest = flat.as_str();
    while !rest.is_empty() {
        let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_')).unwrap_or(rest.len());
        let word = &rest[..end];
        let secret = end >= 20 && ["AIza", "sk-", "xai-", "gsk_", "AQ"].iter().any(|p| word.starts_with(p));
        out.push_str(if secret { "***" } else { word });
        let next = rest[end..].chars().next().map_or(0, char::len_utf8);
        out.push_str(&rest[end..end + next]);
        rest = &rest[end + next..];
    }
    out
}

#[tauri::command]
pub fn log_line(level: String, message: String) {
    let level = match level.as_str() {
        "warn" | "error" => level.as_str(),
        _ => "info",
    };
    line(level, &message);
}

#[cfg(test)]
mod tests {
    #[test]
    fn scrubs_keys_and_newlines() {
        let out = super::scrub("falha key=AIzaSyA1234567890abcdefghij\nção sk-short");
        assert_eq!(out, "falha key=*** ção sk-short");
    }
}
