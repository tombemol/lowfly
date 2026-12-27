//! API keys, encrypted for the current Windows user (DPAPI). A key never leaves this process except inside a
//! request to a host allowed for its provider (see net.rs).
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use serde::Serialize;
use std::{collections::BTreeMap, fs, path::PathBuf, sync::Mutex};
use tauri::{AppHandle, Emitter, Manager};
use windows::Win32::{
    Foundation::{HLOCAL, LocalFree},
    Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    },
};

use crate::{Shell, config::{PROVIDERS, provider_name}, log, paths};

/// provider -> base64 of the DPAPI blob
#[derive(Default)]
pub struct Secrets(Mutex<BTreeMap<String, String>>);

#[derive(Clone, Serialize)]
pub struct Status {
    present: bool,
    hint: String,
}

fn path() -> PathBuf {
    paths::data_dir().join("secrets.json")
}

fn dpapi(data: &[u8], protect: bool) -> Option<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr().cast_mut() };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        if protect {
            CryptProtectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut output).ok()?;
        } else {
            CryptUnprotectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut output).ok()?;
        }
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        std::ptr::write_bytes(output.pbData, 0, output.cbData as usize);
        LocalFree(Some(HLOCAL(output.pbData.cast())));
        Some(bytes)
    }
}

impl Secrets {
    pub fn load() -> Self {
        let Ok(text) = fs::read_to_string(path()) else { return Self::default() };
        match serde_json::from_str(&text) {
            Ok(map) => Self(Mutex::new(map)),
            Err(_) => {
                log::warn("secrets.json was broken; it was set aside");
                paths::set_aside(&path());
                Self::default()
            }
        }
    }

    pub fn get(&self, provider: &str) -> Option<String> {
        let blob = self.0.lock().unwrap_or_else(|e| e.into_inner()).get(provider)?.clone();
        String::from_utf8(dpapi(&BASE64.decode(blob).ok()?, false)?).ok().filter(|k| !k.is_empty())
    }

    fn change(&self, provider: &str, key: Option<&str>) -> Result<(), String> {
        if !PROVIDERS.contains(&provider) {
            return Err(format!("Provedor desconhecido: {provider}"));
        }
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let mut next = map.clone();
        match key {
            Some(key) => {
                let blob = dpapi(key.as_bytes(), true).ok_or("O Windows não conseguiu proteger a chave.")?;
                next.insert(provider.into(), BASE64.encode(blob));
            }
            None => {
                next.remove(provider);
            }
        }
        let text = serde_json::to_string_pretty(&next).map_err(|e| e.to_string())?;
        paths::write_atomic(&path(), &text).map_err(|e| format!("Não consegui salvar a chave: {e}"))?;
        *map = next;
        Ok(())
    }

    fn status(&self) -> BTreeMap<&'static str, Status> {
        PROVIDERS
            .iter()
            .map(|id| {
                let key = self.get(id);
                (*id, Status { present: key.is_some(), hint: key.as_deref().map(hint).unwrap_or_default() })
            })
            .collect()
    }

    /// First run only: keys the previous engine kept in a plain env file. That file is left untouched.
    /// Returns the provider to select.
    pub fn import_env_file(&self) -> Option<&'static str> {
        const NAMES: [(&str, &str); 6] = [
            ("GEMINI_API_KEY", "gemini"),
            ("OPENAI_API_KEY", "openai"),
            ("ANTHROPIC_API_KEY", "anthropic"),
            ("XAI_API_KEY", "xai"),
            ("GROQ_API_KEY", "groq"),
            ("OPENROUTER_API_KEY", "openrouter"),
        ];
        // A secrets file means this ran before (or the user deleted a key on purpose).
        if path().exists() || self.get("gemini").is_some() {
            return None;
        }
        let home = std::env::var_os("USERPROFILE").map(PathBuf::from)?;
        let text = fs::read_to_string(home.join(".config").join("lowfly").join("env")).ok()?;
        let values = parse_env(&text);
        let mut first = None;
        for (name, provider) in NAMES {
            if let Some(key) = values.get(name)
                && self.change(provider, Some(key)).is_ok()
            {
                log::info(format!("imported the {provider} key from the old env file"));
                first = first.or(Some(provider));
            }
        }
        first
    }
}

/// Last four characters; nothing at all for short keys.
fn hint(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() < 12 { String::new() } else { chars[chars.len() - 4..].iter().collect() }
}

/// Pasted keys come with quotes, spaces and line breaks around (or wrapped inside) them. No key has any.
fn clean_key(raw: &str) -> String {
    let flat: String = raw.chars().filter(|c| !c.is_whitespace() && !c.is_control() && *c != '\u{feff}').collect();
    let mut key = flat.as_str();
    while let Some(inner) =
        ['"', '\''].iter().find_map(|q| key.strip_prefix(*q).and_then(|k| k.strip_suffix(*q)))
    {
        key = inner;
    }
    key.to_owned()
}

fn parse_env(text: &str) -> BTreeMap<String, String> {
    text.trim_start_matches('\u{feff}')
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let (name, value) = line.strip_prefix("export ").unwrap_or(line).trim_start().split_once('=')?;
            let value = clean_key(value);
            (!name.starts_with('#') && !value.is_empty()).then(|| (name.trim().to_owned(), value))
        })
        .collect()
}

pub fn missing(provider: &str) -> String {
    format!("Falta a chave de API de {}. Abra Configurações e cole a chave.", provider_name(provider))
}

#[tauri::command]
pub async fn secret_set(app: AppHandle, provider: String, key: String) -> Result<(), String> {
    let key = clean_key(&key);
    if key.is_empty() || !key.is_ascii() {
        return Err("A chave está vazia ou tem caracteres inválidos. Copie de novo e cole aqui.".into());
    }
    let shell = app.state::<Shell>();
    shell.secrets.change(&provider, Some(&key))?;
    let _ = app.emit("secrets-changed", shell.secrets.status());
    Ok(())
}

#[tauri::command]
pub async fn secret_delete(app: AppHandle, provider: String) -> Result<(), String> {
    let shell = app.state::<Shell>();
    shell.secrets.change(&provider, None)?;
    let _ = app.emit("secrets-changed", shell.secrets.status());
    Ok(())
}

#[tauri::command]
pub async fn secret_status(app: AppHandle) -> BTreeMap<&'static str, Status> {
    app.state::<Shell>().secrets.status()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_round_trip() {
        let blob = dpapi(b"segredo", true).unwrap();
        assert_ne!(blob, b"segredo");
        assert_eq!(dpapi(&blob, false).unwrap(), b"segredo");
    }

    #[test]
    fn env_file_and_hint() {
        let env = parse_env(
            "# c\nGEMINI_API_KEY='AIza-abc_1'\r\nexport OPENAI_API_KEY = \"sk-1\" \n  export  XAI_API_KEY=xai-2\nEMPTY=''\n#A=b\n",
        );
        assert_eq!(env["GEMINI_API_KEY"], "AIza-abc_1");
        assert_eq!(env["OPENAI_API_KEY"], "sk-1");
        assert_eq!(env["XAI_API_KEY"], "xai-2");
        assert_eq!(env.len(), 3);
        assert_eq!(hint("abcdefghijkl1234"), "1234");
        assert_eq!(hint("short"), "");
    }

    #[test]
    fn pasted_keys_are_cleaned() {
        assert_eq!(clean_key(" 'abc'\r\n"), "abc");
        assert_eq!(clean_key("\"ab\nc\""), "abc");
        assert_eq!(clean_key("''"), "");
        assert_eq!(clean_key("'abc"), "'abc");
    }
}
