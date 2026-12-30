//! Turns "ctrl+shift+t", "Alt F4" or "seta para baixo" into keys. Pure parsing, no Windows calls.

use windows::Win32::UI::Input::KeyboardAndMouse::*;

use crate::text::plain;
use crate::{HandsError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Key {
    Vk(VIRTUAL_KEY),
    /// Depends on the keyboard layout, resolved when it is sent.
    Char(char),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Chord {
    pub modifiers: Vec<VIRTUAL_KEY>,
    pub keys: Vec<Key>,
}

/// Lowercase, without accents. A space also matches "-", "_" or nothing extra in the input.
const NAMES: &[(&str, VIRTUAL_KEY)] = &[
    ("ctrl", VK_LCONTROL), ("control", VK_LCONTROL), ("ctl", VK_LCONTROL), ("controle", VK_LCONTROL),
    ("alt", VK_LMENU), ("option", VK_LMENU), ("altgr", VK_RMENU), ("alt gr", VK_RMENU),
    ("shift", VK_LSHIFT),
    ("win", VK_LWIN), ("windows", VK_LWIN), ("super", VK_LWIN), ("cmd", VK_LWIN), ("command", VK_LWIN), ("meta", VK_LWIN),
    ("enter", VK_RETURN), ("return", VK_RETURN), ("entrar", VK_RETURN),
    ("esc", VK_ESCAPE), ("escape", VK_ESCAPE),
    ("tab", VK_TAB), ("tabulacao", VK_TAB),
    ("space", VK_SPACE), ("espaco", VK_SPACE), ("spacebar", VK_SPACE), ("barra de espaco", VK_SPACE),
    ("backspace", VK_BACK), ("back space", VK_BACK),
    ("delete", VK_DELETE), ("del", VK_DELETE), ("deletar", VK_DELETE),
    ("insert", VK_INSERT), ("ins", VK_INSERT), ("inserir", VK_INSERT),
    ("home", VK_HOME), ("inicio", VK_HOME), ("end", VK_END), ("fim", VK_END),
    ("pageup", VK_PRIOR), ("page up", VK_PRIOR), ("pgup", VK_PRIOR), ("pg up", VK_PRIOR),
    ("pagedown", VK_NEXT), ("page down", VK_NEXT), ("pgdn", VK_NEXT), ("pgdown", VK_NEXT), ("pg dn", VK_NEXT),
    ("up", VK_UP), ("arrowup", VK_UP), ("arrow up", VK_UP), ("up arrow", VK_UP), ("cima", VK_UP),
    ("seta cima", VK_UP), ("seta para cima", VK_UP),
    ("down", VK_DOWN), ("arrowdown", VK_DOWN), ("arrow down", VK_DOWN), ("down arrow", VK_DOWN), ("baixo", VK_DOWN),
    ("seta baixo", VK_DOWN), ("seta para baixo", VK_DOWN),
    ("left", VK_LEFT), ("arrowleft", VK_LEFT), ("arrow left", VK_LEFT), ("left arrow", VK_LEFT), ("esquerda", VK_LEFT),
    ("seta esquerda", VK_LEFT), ("seta para esquerda", VK_LEFT), ("seta para a esquerda", VK_LEFT),
    ("right", VK_RIGHT), ("arrowright", VK_RIGHT), ("arrow right", VK_RIGHT), ("right arrow", VK_RIGHT), ("direita", VK_RIGHT),
    ("seta direita", VK_RIGHT), ("seta para direita", VK_RIGHT), ("seta para a direita", VK_RIGHT),
    ("printscreen", VK_SNAPSHOT), ("print screen", VK_SNAPSHOT), ("prtsc", VK_SNAPSHOT), ("prtscn", VK_SNAPSHOT), ("print", VK_SNAPSHOT),
    ("capslock", VK_CAPITAL), ("caps lock", VK_CAPITAL), ("numlock", VK_NUMLOCK), ("num lock", VK_NUMLOCK),
    ("scrolllock", VK_SCROLL), ("scroll lock", VK_SCROLL), ("pause", VK_PAUSE), ("menu", VK_APPS), ("apps", VK_APPS), ("contextmenu", VK_APPS),
    ("volumeup", VK_VOLUME_UP), ("volume up", VK_VOLUME_UP), ("aumentar volume", VK_VOLUME_UP),
    ("volumedown", VK_VOLUME_DOWN), ("volume down", VK_VOLUME_DOWN), ("diminuir volume", VK_VOLUME_DOWN),
    ("volumemute", VK_VOLUME_MUTE), ("volume mute", VK_VOLUME_MUTE), ("mute", VK_VOLUME_MUTE), ("mudo", VK_VOLUME_MUTE),
    ("playpause", VK_MEDIA_PLAY_PAUSE), ("play pause", VK_MEDIA_PLAY_PAUSE), ("play", VK_MEDIA_PLAY_PAUSE),
    ("mediaplaypause", VK_MEDIA_PLAY_PAUSE), ("media play pause", VK_MEDIA_PLAY_PAUSE),
    ("nexttrack", VK_MEDIA_NEXT_TRACK), ("next track", VK_MEDIA_NEXT_TRACK), ("medianext", VK_MEDIA_NEXT_TRACK),
    ("media next", VK_MEDIA_NEXT_TRACK), ("mediatracknext", VK_MEDIA_NEXT_TRACK), ("proxima faixa", VK_MEDIA_NEXT_TRACK),
    ("prevtrack", VK_MEDIA_PREV_TRACK), ("previous track", VK_MEDIA_PREV_TRACK), ("mediaprev", VK_MEDIA_PREV_TRACK),
    ("media prev", VK_MEDIA_PREV_TRACK), ("mediatrackprevious", VK_MEDIA_PREV_TRACK), ("faixa anterior", VK_MEDIA_PREV_TRACK),
    ("mediastop", VK_MEDIA_STOP), ("media stop", VK_MEDIA_STOP),
    ("browserback", VK_BROWSER_BACK), ("browser back", VK_BROWSER_BACK), ("browserforward", VK_BROWSER_FORWARD), ("browser forward", VK_BROWSER_FORWARD),
];

/// Names for characters that are also separators or hard to say.
const CHARS: &[(&str, char)] = &[
    ("plus", '+'), ("mais", '+'), ("minus", '-'), ("menos", '-'), ("hyphen", '-'), ("equals", '='), ("equal", '='), ("igual", '='),
    ("comma", ','), ("virgula", ','), ("period", '.'), ("dot", '.'), ("ponto", '.'), ("slash", '/'), ("barra", '/'),
    ("backslash", '\\'), ("semicolon", ';'), ("quote", '\''), ("backquote", '`'), ("backtick", '`'), ("crase", '`'),
];

pub(crate) fn is_modifier(vk: VIRTUAL_KEY) -> bool {
    matches!(
        vk,
        VK_CONTROL | VK_LCONTROL | VK_RCONTROL | VK_MENU | VK_LMENU | VK_RMENU | VK_SHIFT | VK_LSHIFT | VK_RSHIFT | VK_LWIN | VK_RWIN
    )
}

fn is_separator(ch: char) -> bool {
    ch.is_whitespace() || ch == '+' || ch == '-'
}

fn function_key(word: &str) -> Option<VIRTUAL_KEY> {
    let number: u16 = word.strip_prefix('f')?.parse().ok()?;
    (1..=24).contains(&number).then(|| VIRTUAL_KEY(VK_F1.0 + number - 1))
}

/// Length in characters of `name` at the start of `input`, when a separator or the end follows.
fn match_name(input: &[char], name: &str) -> Option<usize> {
    let mut at = 0;
    for expected in name.chars() {
        let got = plain(*input.get(at)?);
        if got != expected && !(expected == ' ' && matches!(got, '-' | '_')) {
            return None;
        }
        at += 1;
    }
    input.get(at).is_none_or(|c| is_separator(*c)).then_some(at)
}

fn match_key(input: &[char]) -> Option<(usize, Key)> {
    let vks = NAMES.iter().filter_map(|(name, vk)| Some((match_name(input, name)?, Key::Vk(*vk))));
    let chars = CHARS.iter().filter_map(|(name, ch)| Some((match_name(input, name)?, Key::Char(*ch))));
    if let Some(found) = vks.chain(chars).max_by_key(|(length, _)| *length) {
        return Some(found);
    }
    let length = input.iter().position(|c| is_separator(*c)).unwrap_or(input.len());
    let word: String = input[..length].iter().collect();
    if let Some(vk) = function_key(&word) {
        return Some((length, Key::Vk(vk)));
    }
    let single = *input.first()?;
    input.get(1).is_none_or(|c| is_separator(*c)).then_some((1, Key::Char(single)))
}

pub(crate) fn parse(chord: &str) -> Result<Chord> {
    let input: Vec<char> = chord.trim().chars().flat_map(char::to_lowercase).collect();
    let mut out = Chord::default();
    let mut unknown: Vec<String> = Vec::new();
    let mut at = 0;
    while at < input.len() {
        if input[at].is_whitespace() {
            at += 1;
            continue;
        }
        match match_key(&input[at..]) {
            Some((length, key)) => {
                at += length;
                match key {
                    Key::Vk(vk) if is_modifier(vk) => {
                        if !out.modifiers.contains(&vk) {
                            out.modifiers.push(vk);
                        }
                    }
                    key => out.keys.push(key),
                }
            }
            None => {
                let start = at;
                while at < input.len() && !is_separator(input[at]) {
                    at += 1;
                }
                at = at.max(start + 1);
                unknown.push(input[start..at].iter().collect());
            }
        }
        // One separator with optional spaces. A sign with nothing after it is the key itself: "ctrl +".
        while at < input.len() && input[at].is_whitespace() {
            at += 1;
        }
        if at + 1 < input.len() && matches!(input[at], '+' | '-') {
            at += 1;
        }
    }
    if !unknown.is_empty() {
        let list = unknown.iter().map(|u| format!("“{u}”")).collect::<Vec<_>>().join(", ");
        return Err(HandsError::NotFound(format!(
            "Não conheço a tecla {list}. Use nomes como ctrl+c, alt+tab, enter, seta para baixo ou f5."
        )));
    }
    if out.modifiers.is_empty() && out.keys.is_empty() {
        return Err(HandsError::NotFound("Faltou dizer a tecla. Use algo como ctrl+c ou enter.".into()));
    }
    Ok(out)
}

/// Number of non-modifier keys parsed by the real chord parser (used to refuse multi-key sequences like "tab enter").
pub fn non_modifier_count(text: &str) -> Result<usize> {
    Ok(parse(text)?.keys.len())
}

/// Risk class derived from the actual parsed virtual keys (never substring guessing like "back space").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChordClass {
    DeleteForGood,
    Activate,
    Other,
}

pub fn classify_chord(text: &str) -> Result<ChordClass> {
    let parsed = parse(text)?;
    let has_shift = parsed
        .modifiers
        .iter()
        .any(|vk| matches!(*vk, VK_SHIFT | VK_LSHIFT | VK_RSHIFT));
    let has_other_mod = parsed.modifiers.iter().any(|vk| {
        matches!(
            *vk,
            VK_CONTROL | VK_LCONTROL | VK_RCONTROL | VK_MENU | VK_LMENU | VK_RMENU | VK_LWIN | VK_RWIN
        )
    });
    if has_shift && parsed.keys.contains(&Key::Vk(VK_DELETE)) {
        return Ok(ChordClass::DeleteForGood);
    }
    if parsed.keys.contains(&Key::Vk(VK_RETURN)) && (!has_shift || has_other_mod || parsed.keys.len() > 1) {
        return Ok(ChordClass::Activate);
    }
    if parsed.keys.contains(&Key::Vk(VK_SPACE)) && !has_other_mod {
        return Ok(ChordClass::Activate);
    }
    Ok(ChordClass::Other)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chord(modifiers: &[VIRTUAL_KEY], keys: &[Key]) -> Chord {
        Chord { modifiers: modifiers.to_vec(), keys: keys.to_vec() }
    }

    #[test]
    fn separators_and_case() {
        let expected = chord(&[VK_LCONTROL, VK_LSHIFT], &[Key::Char('t')]);
        for text in ["ctrl+shift+t", "Ctrl + Shift + T", "CONTROL-SHIFT-T", "ctrl shift t"] {
            assert_eq!(parse(text).unwrap(), expected, "{text}");
        }
        assert_eq!(parse("alt+f4").unwrap(), chord(&[VK_LMENU], &[Key::Vk(VK_F4)]));
        assert_eq!(parse("F24").unwrap(), chord(&[], &[Key::Vk(VK_F24)]));
        assert_eq!(parse("win").unwrap(), chord(&[VK_LWIN], &[]));
    }

    #[test]
    fn separators_can_be_the_key() {
        for text in ["ctrl++", "ctrl + +", "ctrl+", "ctrl +", "ctrl+mais", "ctrl-+", "ctrl+plus"] {
            assert_eq!(parse(text).unwrap(), chord(&[VK_LCONTROL], &[Key::Char('+')]), "{text}");
        }
        for text in ["ctrl+-", "ctrl--", "ctrl -", "ctrl+minus"] {
            assert_eq!(parse(text).unwrap(), chord(&[VK_LCONTROL], &[Key::Char('-')]), "{text}");
        }
        assert_eq!(parse("+").unwrap(), chord(&[], &[Key::Char('+')]));
        assert_eq!(parse("-").unwrap(), chord(&[], &[Key::Char('-')]));
    }

    #[test]
    fn portuguese_and_long_names() {
        for (text, vk) in [
            ("espaço", VK_SPACE), ("barra de espaço", VK_SPACE), ("seta para baixo", VK_DOWN), ("Cima", VK_UP),
            ("esquerda", VK_LEFT), ("direita", VK_RIGHT), ("ArrowDown", VK_DOWN), ("page up", VK_PRIOR), ("page-down", VK_NEXT),
            ("PgDn", VK_NEXT), ("print screen", VK_SNAPSHOT), ("return", VK_RETURN), ("escape", VK_ESCAPE), ("del", VK_DELETE),
            ("volume up", VK_VOLUME_UP), ("media play pause", VK_MEDIA_PLAY_PAUSE),
        ] {
            assert_eq!(parse(text).unwrap(), chord(&[], &[Key::Vk(vk)]), "{text}");
        }
        assert_eq!(parse("super+espaço").unwrap(), chord(&[VK_LWIN], &[Key::Vk(VK_SPACE)]));
        assert_eq!(parse("cmd+shift+esquerda").unwrap(), chord(&[VK_LWIN, VK_LSHIFT], &[Key::Vk(VK_LEFT)]));
    }

    #[test]
    fn punctuation() {
        for ch in ['=', ',', '.', '/', ';', '\'', '[', ']', '\\', '`', '1', 'ç'] {
            assert_eq!(parse(&format!("ctrl+{ch}")).unwrap(), chord(&[VK_LCONTROL], &[Key::Char(ch)]));
        }
    }

    #[test]
    fn unknown_keys_are_listed() {
        let message = parse("ctrl+foo+bar").unwrap_err().to_string();
        assert!(message.contains("“foo”") && message.contains("“bar”") && !message.contains("“ctrl”"), "{message}");
        assert!(parse("f25").is_err());
        assert!(parse("").is_err());
        assert!(parse("   ").is_err());
    }
}
