//! One action at a time: the request, the rules (coordinates, risky words) and the queue.
//! The hands themselves are in run.rs, behind the `native` feature.
use serde::{Deserialize, Serialize};
use std::sync::{Mutex, atomic::{AtomicU32, Ordering}};
use tauri::{AppHandle, Emitter, Manager};

use crate::Shell;

#[cfg(feature = "native")]
pub use lowfly_hands::Cancel;

#[cfg(not(feature = "native"))]
#[derive(Clone, Default)]
pub struct Cancel;

#[cfg(not(feature = "native"))]
impl Cancel {
    pub fn cancel(&self) {}
}

// ---------------------------------------------------------------- contract

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[cfg_attr(not(feature = "native"), allow(dead_code))]
pub struct Spot {
    pub target: Option<String>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub id: Option<u32>,
    #[serde(alias = "frame_id")]
    pub frame_id: Option<u64>,
    pub monitor: Option<u32>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[cfg_attr(not(feature = "native"), allow(dead_code))]
pub struct ApprovedRisk {
    pub kind: String,
    pub label: String,
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub target_id: Option<String>,
}

/// Every kind of `Action` in one struct; `kind` says which fields matter.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[cfg_attr(not(feature = "native"), allow(dead_code))]
pub struct Action {
    pub kind: String,
    #[serde(flatten)]
    pub spot: Spot,
    pub button: Option<String>,
    pub count: Option<u32>,
    pub text: Option<String>,
    pub clear: bool,
    pub submit: bool,
    pub keys: Option<String>,
    pub repeat: Option<u32>,
    pub direction: Option<String>,
    pub amount: Option<f64>,
    pub from: Option<Spot>,
    pub to: Option<Spot>,
    pub name: Option<String>,
    pub url: Option<String>,
    pub action: Option<String>,
    pub title: Option<String>,
    pub value: Option<f64>,
    pub note: Option<String>,
    pub persist: bool,
    pub ms: Option<f64>,
    pub approved: bool,
    pub approved_risk: Option<ApprovedRisk>,
    pub skip_repeats: u32,
    #[serde(default)]
    pub skip_typing: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct HitInfo {
    pub name: String,
    pub role: String,
    pub source: &'static str,
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Risk {
    pub kind: &'static str,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActResult {
    pub ok: bool,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
    pub hit: Option<HitInfo>,
    pub window: Option<String>,
    pub focused: Option<String>,
    pub candidates: Vec<String>,
    pub yielded: bool,
    pub changed: bool,
    pub risk: Option<Risk>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub completed_repeats: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_stage: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<String>,
    pub ms: u64,
}

// ---------------------------------------------------------------- coordinates

/// 0..1000 on the monitor to a physical pixel inside it.
#[cfg_attr(not(feature = "native"), allow(dead_code))]
pub fn to_physical(origin: (i32, i32), size: (u32, u32), x: f64, y: f64) -> (i32, i32) {
    let axis = |origin: i32, size: u32, v: f64| {
        let last = i64::from(size.max(1)) - 1;
        origin + ((v.clamp(0.0, 1000.0) * f64::from(size) / 1000.0).round() as i64).min(last) as i32
    };
    (axis(origin.0, size.0, x), axis(origin.1, size.1, y))
}

#[cfg_attr(not(feature = "native"), allow(dead_code))]
pub fn to_normalized(origin: (i32, i32), size: (u32, u32), x: i32, y: i32) -> (i32, i32) {
    let axis = |origin: i32, size: u32, v: i32| {
        (f64::from(v - origin) * 1000.0 / f64::from(size.max(1))).round().clamp(0.0, 1000.0) as i32
    };
    (axis(origin.0, size.0, x), axis(origin.1, size.1, y))
}

// ---------------------------------------------------------------- risk

const SEND: &[&str] = &[
    "enviar", "send", "publicar", "postar", "responder", "reply", "post", "tweet", "compartilhar", "share",
    "encaminhar", "forward",
];
const DELETE: &[&str] = &["excluir", "apagar", "delete", "esvaziar lixeira", "desinstalar", "uninstall", "format"];
const PAY: &[&str] = &[
    "comprar",
    "pagar",
    "buy",
    "pay",
    "finalizar compra",
    "finalizar pedido",
    "confirmar pedido",
    "fazer pedido",
    "concluir compra",
    "concluir pedido",
    "checkout",
    "place order",
    "place your order",
    "complete purchase",
    "complete order",
    "confirm payment",
    "transferir",
    "pix",
    "confirmar pagamento",
];
const MESSAGING: &[&str] = &[
    "whatsapp", "telegram", "discord", "slack", "teams", "messenger", "instagram", "outlook", "olk", "gmail",
    "signal",
];

/// Lower case, no accents, single spaces between words, with a space at both ends.
fn words(text: &str) -> String {
    let mut out = String::from(" ");
    for c in text.chars().flat_map(char::to_lowercase) {
        let c = match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            '\u{300}'..='\u{36f}' => continue,
            c => c,
        };
        if c.is_alphanumeric() {
            out.push(c);
        } else if !out.ends_with(' ') {
            out.push(' ');
        }
    }
    if !out.ends_with(' ') {
        out.push(' ');
    }
    out
}

fn has_any(haystack: &str, list: &[&str]) -> bool {
    list.iter().any(|word| haystack.contains(&format!(" {word} ")))
}

/// A send, delete or pay word in the name of what is about to be clicked. Whole words, accents ignored.
/// Only the start of a long name counts: the preview of a chat in a list is not a button.
#[cfg_attr(not(feature = "native"), allow(dead_code))]
pub fn risky_name(name: &str) -> Option<&'static str> {
    let text = words(&name.chars().take(80).collect::<String>()).replace(" a lixeira ", " lixeira ");
    if has_any(&text, PAY) {
        Some("pay")
    } else if has_any(&text, DELETE) {
        Some("delete")
    } else {
        has_any(&text, SEND).then_some("send")
    }
}

#[cfg_attr(not(feature = "native"), allow(dead_code))]
pub fn is_messaging(title: &str, process: &str) -> bool {
    has_any(&words(title), MESSAGING) || {
        // "ms-teams", "TelegramDesktop", "WhatsApp.Root"
        let process = process.to_lowercase();
        MESSAGING.iter().any(|app| *app != "olk" && process.contains(app)) || process == "olk"
    }
}

#[cfg_attr(not(feature = "native"), allow(dead_code))]
#[derive(Debug, PartialEq)]
pub enum KeyRisk {
    Enter,
    DeleteForGood,
}

/// Enter (except Shift+Enter), plain Space (activates focused buttons), and Shift+Delete.
/// Uses the real chord parser under `native` so aliases like "back space" never trigger Enter/Space risk.
#[cfg_attr(not(feature = "native"), allow(dead_code))]
pub fn key_risk(chord: &str) -> Option<KeyRisk> {
    #[cfg(feature = "native")]
    {
        match lowfly_hands::classify_chord(chord).ok()? {
            lowfly_hands::ChordClass::DeleteForGood => Some(KeyRisk::DeleteForGood),
            lowfly_hands::ChordClass::Activate => Some(KeyRisk::Enter),
            lowfly_hands::ChordClass::Other => None,
        }
    }
    #[cfg(not(feature = "native"))]
    {
        let chord = words(chord);
        let keys: Vec<&str> = chord.split_whitespace().collect();
        let shift = keys.contains(&"shift");
        if shift && keys.iter().any(|k| matches!(*k, "delete" | "del" | "deletar")) {
            return Some(KeyRisk::DeleteForGood);
        }
        let enter = keys.iter().any(|k| matches!(*k, "enter" | "return" | "entrar"));
        if enter && (!shift || keys.len() > 2) {
            return Some(KeyRisk::Enter);
        }
        let space = keys.iter().any(|k| matches!(*k, "space" | "espaco" | "spacebar"));
        let ctrl_alt_win = keys.iter().any(|k| {
            matches!(
                *k,
                "ctrl" | "control" | "ctl" | "controle" | "alt" | "option" | "altgr" | "win" | "windows" | "super"
                    | "cmd" | "command" | "meta"
            )
        });
        (space && !ctrl_alt_win).then_some(KeyRisk::Enter)
    }
}

// ---------------------------------------------------------------- queue

#[derive(Default)]
pub struct Acts {
    #[cfg_attr(not(feature = "native"), allow(dead_code))]
    turn: Mutex<()>,
    next: AtomicU32,
    /// Running and waiting actions, so a cancel reaches all of them and none that comes later.
    pending: Mutex<Vec<(u32, Cancel)>>,
}

impl Acts {
    fn pending(&self) -> std::sync::MutexGuard<'_, Vec<(u32, Cancel)>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn busy(&self) -> bool {
        !self.pending().is_empty()
    }

    pub fn cancel_all(&self) {
        for (_, cancel) in self.pending().iter() {
            cancel.cancel();
        }
        #[cfg(feature = "native")]
        lowfly_hands::input::release_all();
    }
}

#[tauri::command]
pub async fn act(app: AppHandle, action: Action) -> Result<ActResult, String> {
    let cancel = Cancel::default();
    let acts = &app.state::<Shell>().acts;
    let id = acts.next.fetch_add(1, Ordering::Relaxed);
    acts.pending().push((id, cancel.clone()));
    let handle = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || perform(&handle, &action, &cancel)).await;
    acts.pending().retain(|(other, _)| *other != id);
    if result.is_err() {
        // The action broke half way: let go of every key and bring the pill back.
        crate::log::error("an action stopped with a panic");
        #[cfg(feature = "native")]
        {
            lowfly_hands::input::release_all();
            crate::windows::hud_aside(&app, false);
        }
        let _ = app.emit("overlay", serde_json::json!({ "kind": "clear" }));
    }
    result.map_err(|_| "A ação falhou de um jeito inesperado. Tente de novo.".to_owned())?
}

#[cfg(feature = "native")]
fn perform(app: &AppHandle, action: &Action, cancel: &Cancel) -> Result<ActResult, String> {
    let shell = app.state::<Shell>();
    let _turn = shell.acts.turn.lock().unwrap_or_else(|e| e.into_inner());
    Ok(crate::run::run(app, action, cancel))
}

#[cfg(not(feature = "native"))]
fn perform(_: &AppHandle, _: &Action, _: &Cancel) -> Result<ActResult, String> {
    Err(crate::UNAVAILABLE.into())
}

#[tauri::command]
pub async fn act_cancel(app: AppHandle) {
    app.state::<Shell>().acts.cancel_all();
    let _ = app.emit("overlay", serde_json::json!({ "kind": "clear" }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordinates_stay_on_the_monitor() {
        let (origin, size) = ((-1920, 200), (1920, 1080));
        assert_eq!(to_physical(origin, size, 0.0, 0.0), (-1920, 200));
        assert_eq!(to_physical(origin, size, 500.0, 500.0), (-960, 740));
        assert_eq!(to_physical(origin, size, 1000.0, 1000.0), (-1, 1279));
        assert_eq!(to_physical(origin, size, 4000.0, -3.0), (-1, 200));
        assert_eq!(to_normalized(origin, size, -960, 740), (500, 500));
        for v in [1.0, 333.0, 777.0, 999.0] {
            let (x, y) = to_physical(origin, size, v, v);
            assert_eq!(to_normalized(origin, size, x, y), (v as i32, v as i32));
        }
    }

    #[test]
    fn risky_names() {
        for (name, kind) in [
            ("Enviar", "send"),
            ("Enviar mensagem (Ctrl+Enter)", "send"),
            ("SEND", "send"),
            ("Excluir permanentemente", "delete"),
            ("Esvaziar a Lixeira", "delete"),
            ("Esvaziar lixeira", "delete"),
            ("Pagar com Pix", "pay"),
            ("Finalizar compra", "pay"),
            ("Finalizar pedido", "pay"),
            ("Fazer pedido", "pay"),
            ("Place order", "pay"),
            ("Place your order", "pay"),
        ] {
            assert_eq!(risky_name(name), Some(kind), "{name}");
        }
        for name in ["Fechar", "Sender", "Enviados", "Sair", "Payload", "Formato", "Pixel", "Biblioteca", "Tocar", ""] {
            assert_eq!(risky_name(name), None, "{name}");
        }
        assert_eq!(risky_name(&format!("{} pix", "conversa ".repeat(10))), None);
    }

    #[test]
    fn messaging_apps_and_keys() {
        assert!(is_messaging("(3) WhatsApp - Opera", "opera"));
        assert!(is_messaging("Geral", "Discord"));
        assert!(is_messaging("Reunião", "ms-teams"));
        assert!(is_messaging("Caixa de entrada", "olk"));
        assert!(!is_messaging("Steam", "steamwebhelper"));
        assert!(!is_messaging("Documento", "WINWORD"));
        assert_eq!(key_risk("Enter"), Some(KeyRisk::Enter));
        assert_eq!(key_risk("ctrl+enter"), Some(KeyRisk::Enter));
        assert_eq!(key_risk("shift+enter"), None);
        assert_eq!(key_risk("ctrl enter"), Some(KeyRisk::Enter));
        assert_eq!(key_risk("entrar"), Some(KeyRisk::Enter));
        assert_eq!(key_risk("shift-del"), Some(KeyRisk::DeleteForGood));
        assert_eq!(key_risk("Shift+Delete"), Some(KeyRisk::DeleteForGood));
        assert_eq!(key_risk("delete"), None);
        assert_eq!(key_risk("ctrl+t"), None);
    }

    #[test]
    fn action_json_from_the_page() {
        let action: Action = serde_json::from_str(
            r#"{"kind":"click","target":"Enviar","x":10.5,"y":20,"button":"left","count":1,"approved":true}"#,
        )
        .unwrap();
        assert_eq!(action.spot.target.as_deref(), Some("Enviar"));
        assert_eq!(action.spot.x, Some(10.5));
        assert!(action.approved);
        let drag: Action = serde_json::from_str(r#"{"kind":"drag","from":{"x":1,"y":2},"to":{"target":"B"}}"#).unwrap();
        assert_eq!(drag.to.unwrap().target.as_deref(), Some("B"));
        let som: Action = serde_json::from_str(r#"{"kind":"click","id":4,"frameId":12,"monitor":1}"#).unwrap();
        assert_eq!((som.spot.id, som.spot.frame_id, som.spot.monitor), (Some(4), Some(12), Some(1)));
        let resume: Action = serde_json::from_str(r#"{"kind":"type","submit":true,"skipTyping":true}"#).unwrap();
        assert!(resume.skip_typing && resume.submit);
    }
}
