//! AppConfig, the mirror of src/shared/types.ts, stored in %APPDATA%\LowFly\config.json.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};
use tauri::{AppHandle, Emitter, Manager};

use crate::{Shell, hotkey, log, paths, win32, windows};

static UPDATE_LOCK: Mutex<()> = Mutex::new(());

pub const PROVIDERS: [&str; 8] =
    ["gemini", "openai", "xai", "anthropic", "openrouter", "groq", "ollama", "custom"];

pub fn provider_name(id: &str) -> &str {
    match id {
        "gemini" => "Google Gemini",
        "openai" => "OpenAI",
        "xai" => "xAI",
        "anthropic" => "Anthropic",
        "openrouter" => "OpenRouter",
        "groq" => "Groq",
        "ollama" => "Ollama",
        "custom" => "provedor personalizado",
        other => other,
    }
}

macro_rules! choices {
    ($name:ident { $($variant:ident = $text:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
        pub enum $name { $(#[serde(rename = $text)] $variant),+ }
    };
}

choices!(Provider {
    Gemini = "gemini", Openai = "openai", Xai = "xai", Anthropic = "anthropic",
    Openrouter = "openrouter", Groq = "groq", Ollama = "ollama", Custom = "custom",
});
choices!(Stt { Auto = "auto", Gemini = "gemini", Openai = "openai", Groq = "groq", Local = "local" });
choices!(Language { PtBr = "pt-BR", EnUs = "en-US", EsEs = "es-ES" });
choices!(Speed { Calm = "calm", Balanced = "balanced", Fast = "fast" });
choices!(ConfirmPolicy { Never = "never", Countdown = "countdown", Ask = "ask" });
choices!(HudPosition { Left = "left", Center = "center", Right = "right" });
choices!(VoiceReplies { Normal = "normal", Short = "short", Off = "off" });
choices!(ResponseMode { Both = "both", Voice = "voice", Text = "text" });
choices!(Personality { Parceiro = "parceiro", Direto = "direto", Zoeiro = "zoeiro" });
choices!(OpenAiAuth { Key = "key", Chatgpt = "chatgpt" });
choices!(ThemeMode { System = "system", Dark = "dark", Light = "light" });
choices!(UiDensity { Comfortable = "comfortable", Compact = "compact" });
choices!(CaptureMode { Vad = "vad", Ptt = "ptt" });
choices!(DictationStyle { Literal = "literal", Message = "message", Email = "email" });

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VoiceRoutine {
    pub id: String,
    pub name: String,
    pub trigger: String,
    pub enabled: bool,
    pub steps: Vec<Value>,
}

impl Default for VoiceRoutine {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            trigger: String::new(),
            enabled: true,
            steps: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppRule {
    pub process: String,
    pub confirm_override: Option<ConfirmPolicy>,
    pub disable_hotkey: bool,
    pub prefer_dictation: bool,
    pub dictation_style: Option<DictationStyle>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppConfig {
    pub version: u32,
    pub onboarded: bool,
    pub provider: Provider,
    pub models: BTreeMap<String, String>,
    pub voices: BTreeMap<String, String>,
    pub endpoints: BTreeMap<String, String>,
    pub stt: Stt,
    pub stt_endpoint: String,
    pub tts_voice: String,
    pub language: Language,
    pub speed: Speed,
    pub confirm: ConfirmPolicy,
    pub voice_replies: VoiceReplies,
    pub response_mode: ResponseMode,
    pub personality: Personality,
    pub mic_device_id: Option<String>,
    pub hotkey: String,
    pub autostart: bool,
    pub start_on_launch: bool,
    pub instructions: String,
    pub captions: bool,
    pub glow: bool,
    pub hud_position: HudPosition,
    pub idle_minutes: u32,
    pub vault_path: Option<String>,
    pub memory_enabled: bool,
    pub openai_auth: OpenAiAuth,
    pub theme: ThemeMode,
    pub density: UiDensity,
    pub capture_mode: CaptureMode,
    pub semantic_eou: bool,
    pub ptt_hotkey: String,
    pub vad_threshold_db: i32,
    pub dictation_hotkey: String,
    pub dictation_style: DictationStyle,
    pub dictation_paste: bool,
    pub palette_hotkey: String,
    pub tts_rate: i32,
    pub routines: Vec<VoiceRoutine>,
    pub app_rules: Vec<AppRule>,
    pub pinned_notes: Vec<String>,
    pub mirror_reports: bool,
    pub som_overlay_preview: bool,
    pub local_only: bool,
    pub openai_chatgpt_model: Option<String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            version: 1,
            onboarded: false,
            provider: Provider::Gemini,
            models: BTreeMap::new(),
            voices: BTreeMap::new(),
            endpoints: BTreeMap::new(),
            stt: Stt::Auto,
            stt_endpoint: "http://127.0.0.1:8080/v1".into(),
            tts_voice: "auto".into(),
            language: Language::PtBr,
            speed: Speed::Balanced,
            confirm: ConfirmPolicy::Countdown,
            voice_replies: VoiceReplies::Short,
            response_mode: ResponseMode::Both,
            personality: Personality::Parceiro,
            mic_device_id: None,
            hotkey: "Ctrl+Space".into(),
            autostart: false,
            start_on_launch: false,
            instructions: String::new(),
            captions: true,
            glow: true,
            hud_position: HudPosition::Center,
            idle_minutes: 10,
            vault_path: None,
            memory_enabled: true,
            openai_auth: OpenAiAuth::Key,
            theme: ThemeMode::System,
            density: UiDensity::Comfortable,
            capture_mode: CaptureMode::Vad,
            semantic_eou: false,
            ptt_hotkey: "RightAlt".into(),
            vad_threshold_db: -42,
            dictation_hotkey: "Ctrl+Shift+Space".into(),
            dictation_style: DictationStyle::Message,
            dictation_paste: true,
            palette_hotkey: "Ctrl+Shift+K".into(),
            tts_rate: 6,
            routines: Vec::new(),
            app_rules: Vec::new(),
            pinned_notes: Vec::new(),
            mirror_reports: true,
            som_overlay_preview: false,
            local_only: false,
            openai_chatgpt_model: None,
        }
    }
}

impl AppConfig {
    /// `Partial<AppConfig>` semantics: every present field replaces the old one, maps included.
    pub fn merged(&self, patch: &Map<String, Value>) -> Result<Self, String> {
        let Ok(Value::Object(mut all)) = serde_json::to_value(self) else {
            return Err("Configuração interna inválida.".into());
        };
        for (key, value) in patch {
            all.insert(key.clone(), value.clone());
        }
        all.insert("version".into(), 1.into());
        serde_json::from_value(Value::Object(all)).map_err(|e| format!("Configuração inválida: {e}"))
    }
}

pub fn path() -> PathBuf {
    paths::data_dir().join("config.json")
}

pub fn load(path: &Path) -> AppConfig {
    let Ok(bytes) = fs::read(path) else { return AppConfig::default() };
    // An editor may have saved it in the Windows encoding, where an accented letter is one byte.
    let text = String::from_utf8(bytes).unwrap_or_else(|e| e.into_bytes().into_iter().map(char::from).collect());
    let Ok(Value::Object(fields)) = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')) else {
        log::warn("config.json was broken; it was set aside and replaced by the defaults");
        paths::set_aside(path);
        let config = AppConfig::default();
        let _ = save(path, &config);
        return config;
    };
    // Field by field, so one bad value does not throw the rest away.
    let has_response_mode = fields.contains_key("responseMode");
    let mut config = fields.into_iter().fold(AppConfig::default(), |config, (key, value)| {
        config.merged(&Map::from_iter([(key, value)])).unwrap_or(config)
    });
    if !has_response_mode && config.voice_replies == VoiceReplies::Off {
        config.response_mode = ResponseMode::Text;
        config.captions = true;
    }
    config
}

pub fn save(path: &Path, config: &AppConfig) -> Result<(), String> {
    let text = serde_json::to_string_pretty(config).map_err(|e| e.to_string())?;
    paths::write_atomic(path, &text).map_err(|e| format!("Não consegui salvar a configuração: {e}"))
}

/// Merges, saves, applies side effects and tells every window.
/// Serialized by `UPDATE_LOCK` so concurrent updates never emit stale snapshots.
pub fn update(app: &AppHandle, patch: &Map<String, Value>) -> Result<AppConfig, String> {
    let _update_guard = UPDATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let shell = app.state::<Shell>();
    let (old, new) = {
        let current = shell.config.lock().unwrap_or_else(|e| e.into_inner());
        (current.clone(), current.merged(patch)?)
    };
    let autostart_changed = old.autostart != new.autostart;
    if autostart_changed && let Err(e) = win32::set_autostart(new.autostart) {
        log::error(format!("autostart: {e}"));
        return Err(format!("Não consegui atualizar a inicialização automática: {e}"));
    }
    if let Err(e) = save(&path(), &new) {
        if autostart_changed && let Err(rollback_err) = win32::set_autostart(old.autostart) {
            log::error(format!("autostart rollback: {rollback_err}"));
        }
        return Err(e);
    }
    *shell.config.lock().unwrap_or_else(|e| e.into_inner()) = new.clone();

    let hotkeys_changed = old.hotkey != new.hotkey
        || old.ptt_hotkey != new.ptt_hotkey
        || old.dictation_hotkey != new.dictation_hotkey
        || old.palette_hotkey != new.palette_hotkey
        || old.capture_mode != new.capture_mode;
    if hotkeys_changed {
        let prev_error = shell.hotkey_error.lock().unwrap_or_else(|e| e.into_inner()).clone();
        hotkey::apply_all(app, &new);
        let next_error = shell.hotkey_error.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if next_error != prev_error || next_error.is_some() {
            if let Some(err) = next_error.as_deref() {
                log::warn(format!("hotkey side effect failed: {err}"));
            }
            let _ = app.emit("hotkey-error", &next_error);
        }
    }
    if old.theme != new.theme {
        windows::apply_theme(app, new.theme);
    }
    if old.glow != new.glow {
        windows::sync_overlay(app);
    }
    if old.hud_position != new.hud_position {
        windows::hud_moved(app);
    }
    let _ = app.emit("config-changed", &new);
    Ok(new)
}

#[tauri::command]
pub fn config_get(shell: tauri::State<'_, Shell>) -> AppConfig {
    shell.config()
}

#[tauri::command]
pub async fn config_set(app: AppHandle, patch: Map<String, Value>) -> Result<AppConfig, String> {
    update(&app, &patch)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn patch(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn defaults_match_typescript() {
        let value = serde_json::to_value(AppConfig::default()).unwrap();
        let mut expected = patch(json!({
            "version": 1, "onboarded": false, "provider": "gemini", "models": {}, "voices": {},
            "endpoints": {}, "stt": "auto", "sttEndpoint": "http://127.0.0.1:8080/v1", "ttsVoice": "auto",
            "language": "pt-BR", "speed": "balanced", "confirm": "countdown", "voiceReplies": "short",
            "responseMode": "both", "personality": "parceiro", "micDeviceId": null, "hotkey": "Ctrl+Space",
            "autostart": false, "startOnLaunch": false, "instructions": "", "captions": true, "glow": true,
            "hudPosition": "center", "idleMinutes": 10, "vaultPath": null, "memoryEnabled": true, "openaiAuth": "key"
        }));
        expected.extend(patch(json!({
            "theme": "system", "density": "comfortable", "captureMode": "vad", "semanticEou": false,
            "pttHotkey": "RightAlt", "vadThresholdDb": -42, "dictationHotkey": "Ctrl+Shift+Space",
            "dictationStyle": "message", "dictationPaste": true, "paletteHotkey": "Ctrl+Shift+K",
            "ttsRate": 6, "routines": [], "appRules": [], "pinnedNotes": [],
            "mirrorReports": true, "somOverlayPreview": false, "localOnly": false,
            "openaiChatgptModel": null
        })));
        assert_eq!(value, Value::Object(expected));
    }

    #[test]
    fn merge_is_partial_and_validated() {
        let base = AppConfig::default();
        let next = base.merged(&patch(json!({ "provider": "xai", "models": { "xai": "m" }, "future": 3 }))).unwrap();
        assert_eq!(next.provider, Provider::Xai);
        assert_eq!(next.models["xai"], "m");
        assert_eq!(next.hotkey, base.hotkey);
        assert!(base.merged(&patch(json!({ "speed": "warp" }))).is_err());
        let cleared = next.merged(&patch(json!({ "models": {} }))).unwrap();
        assert!(cleared.models.is_empty());
    }

    // A v2.1.0 file has no `semanticEou`; a newer file must not disturb an older reader either.
    #[test]
    fn old_and_newer_files_keep_every_choice() {
        let dir = std::env::temp_dir().join(format!("lowfly-upgrade-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.json");
        let old = json!({
            "onboarded": true, "provider": "openai", "models": { "openai": "m" }, "confirm": "ask",
            "captureMode": "ptt", "pttHotkey": "F9", "vadThresholdDb": -30, "ttsRate": 2,
            "routines": [{ "id": "r", "name": "n", "trigger": "t", "enabled": false, "steps": [] }],
            "pinnedNotes": ["a.md"], "localOnly": true
        });
        fs::write(&file, old.to_string()).unwrap();
        let mut newer = serde_json::to_value(load(&file)).unwrap();
        for (key, value) in old.as_object().unwrap() {
            assert_eq!(&newer[key], value, "{key}");
        }
        assert_eq!(newer["semanticEou"], false);
        newer["aKeyFromTheFuture"] = true.into();
        fs::write(&file, newer.to_string()).unwrap();
        let read = serde_json::to_value(load(&file)).unwrap();
        for (key, value) in old.as_object().unwrap() {
            assert_eq!(&read[key], value, "{key}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_saved_in_the_windows_encoding_keeps_every_choice() {
        let dir = std::env::temp_dir().join(format!("lowfly-ansi-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.json");
        fs::write(&file, b"{\"instructions\":\"Me chame de Jos\xe9\",\"captions\":false}").unwrap();
        let config = load(&file);
        assert_eq!(config.instructions, "Me chame de José");
        assert!(!config.captions);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn load_survives_bad_fields_and_bad_files() {
        let dir = std::env::temp_dir().join(format!("lowfly-config-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("config.json");
        fs::write(&file, r#"{"speed":"warp","captions":false,"unknown":1}"#).unwrap();
        let config = load(&file);
        assert_eq!(config.speed, Speed::Balanced);
        assert_eq!(config.response_mode, ResponseMode::Both);
        assert!(!config.captions);
        fs::write(&file, r#"{"voiceReplies":"off","captions":false}"#).unwrap();
        let legacy = load(&file);
        assert_eq!(legacy.response_mode, ResponseMode::Text);
        assert!(legacy.captions);
        fs::write(&file, "{oops").unwrap();
        assert_eq!(load(&file), AppConfig::default());
        assert!(dir.join("config.json.broken").exists());
        assert_eq!(load(&file), AppConfig::default());
        fs::remove_dir_all(&dir).unwrap();
    }
}
