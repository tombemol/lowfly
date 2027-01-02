//! Accent-insensitive text matching and the pt-BR / English alias table.

/// Lowercase, no accents, punctuation as single spaces. `+` and `#` stay: "Notepad++" is not "Notepad".
pub(crate) fn norm(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut gap = false;
    for ch in text.chars().flat_map(char::to_lowercase) {
        let ch = plain(ch);
        if ch.is_alphanumeric() || ch == '+' || ch == '#' {
            if gap && !out.is_empty() {
                out.push(' ');
            }
            gap = false;
            out.push(ch);
        } else if !is_ignorable(ch) {
            gap = true;
        }
    }
    out
}

/// Combining accents, zero-width marks, apostrophes and trademark signs vanish instead of splitting words.
fn is_ignorable(ch: char) -> bool {
    matches!(ch, '\u{300}'..='\u{36f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{feff}' | '\'' | '’' | '®' | '™' | '©')
}

/// Drops the accent of a lowercase Latin letter.
pub(crate) fn plain(ch: char) -> char {
    match ch {
        'à'..='å' | 'ā' | 'ă' | 'ą' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'è'..='ë' | 'ē' | 'ę' | 'ě' => 'e',
        'ì'..='ï' | 'ī' | 'į' => 'i',
        'ñ' | 'ń' | 'ň' => 'n',
        'ò'..='ö' | 'ø' | 'ō' | 'ő' => 'o',
        'ù'..='ü' | 'ū' | 'ů' | 'ű' => 'u',
        'ý' | 'ÿ' => 'y',
        'š' | 'ś' => 's',
        'ž' | 'ź' | 'ż' => 'z',
        other => other,
    }
}

fn compact(text: &str) -> String {
    text.split(' ').collect()
}

/// Names of the same app in both languages, and the processes its windows run in. All normalised.
pub(crate) struct Alias {
    pub names: &'static [&'static str],
    pub processes: &'static [&'static str],
}

macro_rules! aliases {
    ($([$($name:literal),+] => [$($process:literal),*];)+) => {
        &[$(Alias { names: &[$($name),+], processes: &[$($process),*] }),+]
    };
}

pub(crate) static ALIASES: &[Alias] = aliases! {
    ["calculadora", "calculator", "calc"] => ["calculatorapp", "calculator", "calc"];
    ["bloco de notas", "notepad", "editor de texto"] => ["notepad"];
    ["configuracoes", "configuracao", "settings", "ajustes", "configuracoes do windows", "windows settings", "configuracoes do sistema", "configuracoes do computador", "config"] => ["systemsettings"];
    ["explorador de arquivos", "file explorer", "windows explorer", "explorador", "explorer", "arquivos", "gerenciador de arquivos", "meus arquivos", "pastas", "minhas pastas", "pasta", "meus documentos", "este computador", "computador", "explorador do windows"] => ["explorer"];
    ["microsoft store", "loja", "store", "loja da microsoft", "loja do windows", "windows store"] => ["winstore app"];
    ["camera", "camera do windows", "windows camera", "webcam"] => ["windowscamera"];
    ["terminal", "windows terminal", "terminal do windows"] => ["windowsterminal"];
    ["prompt de comando", "command prompt", "cmd", "prompt"] => ["cmd"];
    ["windows powershell", "powershell"] => ["powershell", "pwsh"];
    ["paint", "ms paint", "mspaint", "microsoft paint"] => ["mspaint"];
    ["fotos", "photos", "microsoft photos", "microsoft fotos"] => ["photos", "microsoft photos"];
    ["gerenciador de tarefas", "task manager", "taskmgr", "gerenciador de tarefa"] => ["taskmgr"];
    ["painel de controle", "control panel"] => [];
    ["ferramenta de captura", "ferramenta de recorte", "snipping tool", "captura de tela", "captura e esboco", "snip sketch", "recorte", "captura"] => ["snippingtool"];
    ["relogio", "clock", "alarmes e relogio", "alarms clock", "alarme"] => ["time"];
    ["gravador de som", "gravador de voz", "sound recorder", "voice recorder"] => ["voicerecorder", "soundrec"];
    ["reprodutor multimidia", "media player", "windows media player"] => ["microsoft media player"];
    ["notas autoadesivas", "sticky notes"] => ["microsoft notes"];
    ["calendario", "calendar", "agenda"] => [];
    ["email", "mail", "e mail", "correio"] => [];
    ["clima", "weather", "previsao do tempo", "tempo"] => [];
    ["mapas", "maps"] => [];
    ["area de trabalho remota", "remote desktop connection", "conexao de area de trabalho remota", "remote desktop"] => ["mstsc"];
    ["visual studio code", "vscode", "vs code", "code"] => ["code"];
    ["whatsapp", "zap", "zapzap", "whats", "whats app", "wpp", "whatsapp desktop"] => ["whatsapp", "whatsapp root"];
    ["google chrome", "chrome"] => ["chrome"];
    ["microsoft edge", "edge"] => ["msedge"];
    ["mozilla firefox", "firefox"] => ["firefox"];
    ["microsoft word", "word"] => ["winword"];
    ["microsoft excel", "excel", "planilha"] => ["excel"];
    ["microsoft powerpoint", "powerpoint", "power point"] => ["powerpnt"];
    ["outlook", "microsoft outlook", "outlook classic", "outlook new"] => ["outlook", "olk"];
    ["microsoft teams", "teams"] => ["ms teams", "teams"];
    ["obs", "obs studio"] => ["obs64", "obs"];
    ["opera", "opera gx", "navegador opera", "navegador opera gx", "opera browser"] => ["opera"];
    ["epic games launcher", "epic", "epic games", "epic game", "loja da epic"] => ["epicgameslauncher"];
    ["minecraft launcher", "minecraft", "mine", "minecraft java", "minecraft java edition"] => ["minecraft", "minecraftlauncher"];
    ["steam", "loja da steam"] => ["steamwebhelper"];
    ["discord", "disc"] => ["discord"];
    ["spotify", "spotify music"] => ["spotify"];
};

pub(crate) fn alias(query: &str) -> Option<&'static Alias> {
    ALIASES.iter().find(|a| a.names.contains(&query))
}

/// "navegador" and friends mean whatever browser the user chose in Windows.
pub(crate) fn is_browser(query: &str) -> bool {
    matches!(
        query,
        "navegador" | "browser" | "navegador padrao" | "default browser" | "navegador de internet" | "navegador da internet" | "navegador web"
            | "web browser" | "internet" | "web" | "navegador de web"
    )
}

/// What speech recognition writes for names it does not know, and the name that was said.
static SLIPS: &[(&str, &str)] = &[
    ("whats up", "whatsapp"),
    ("what s up", "whatsapp"),
    ("whatsup", "whatsapp"),
    ("uatsap", "whatsapp"),
    ("watsap", "whatsapp"),
    ("zap zap", "whatsapp"),
    ("spotifai", "spotify"),
    ("spotfai", "spotify"),
    ("espotifai", "spotify"),
    ("discorde", "discord"),
    ("discordi", "discord"),
    ("discordia", "discord"),
    ("maincraft", "minecraft"),
    ("main craft", "minecraft"),
    ("mine craft", "minecraft"),
    ("minecrafti", "minecraft"),
    ("maine craft", "minecraft"),
    ("stim", "steam"),
    ("estim", "steam"),
    ("stime", "steam"),
    ("esteam", "steam"),
    ("epico", "epic"),
    ("epique", "epic"),
    ("crome", "chrome"),
    ("cromo", "chrome"),
    ("croma", "chrome"),
    ("google", "chrome"),
    ("uord", "word"),
    ("world", "word"),
    ("ecel", "excel"),
    ("excell", "excel"),
    ("essel", "excel"),
    ("peint", "paint"),
    ("paint brush", "paint"),
    ("vs cold", "vs code"),
    ("vscold", "vs code"),
    ("visual code", "vs code"),
    ("vis code", "vs code"),
    ("opera g x", "opera gx"),
    ("opera gs", "opera gx"),
    ("fotoshop", "photoshop"),
];

/// The name the person most likely said, when the words as heard are not a known name.
/// First the table of common slips, then a known name one or two letters away.
pub(crate) fn heard(query: &str) -> Option<&'static str> {
    if let Some((_, right)) = SLIPS.iter().find(|(wrong, _)| *wrong == query) {
        return Some(right);
    }
    if alias(query).is_some() || query.chars().count() < 5 {
        return None;
    }
    ALIASES
        .iter()
        .flat_map(|a| a.names)
        .filter(|name| name.chars().count() >= 5)
        .map(|name| (similarity(query, name), *name))
        .filter(|(close, _)| *close >= 0.82)
        .reduce(|best, cand| if cand.0 > best.0 { cand } else { best })
        .map(|(_, name)| name)
}

/// Apps that do the same job when the one named is not installed, best first. Keyed by the first alias name.
static STAND_INS: &[(&str, &[&str])] = &[(
    "minecraft launcher",
    &["tlauncher", "modrinth app", "prism launcher", "curseforge", "lunar client", "multimc", "atlauncher", "sklauncher", "badlion client"],
)];

pub(crate) fn stand_ins(query: &str) -> &'static [&'static str] {
    let said = heard(query).unwrap_or(query);
    let Some(first) = alias(said).map(|a| a.names[0]) else { return &[] };
    STAND_INS.iter().find(|(name, _)| *name == first).map_or(&[], |(_, others)| others)
}

/// Every word of the query is a word of the name, give or take a letter. For "crome" and "Google Chrome".
pub(crate) fn score_loose(query: &str, name: &str) -> u32 {
    let name_words: Vec<&str> = name.split(' ').collect();
    let mut slips = 0;
    for word in query.split(' ') {
        if name_words.contains(&word) {
            continue;
        }
        let near = word.chars().count() >= 5 && name_words.iter().any(|n| n.chars().count() >= 5 && similarity(word, n) >= 0.8);
        if !near {
            return 0;
        }
        slips += 1;
    }
    if slips == 0 {
        return 0;
    }
    let extra = name_words.len().saturating_sub(query.split(' ').count()).min(4) as u32;
    52 - extra
}

/// Normalises what the person said and drops leading fillers: "o aplicativo Spotify" is "spotify".
pub(crate) fn query(text: &str) -> String {
    let full = norm(text);
    let mut rest = full.as_str();
    while let Some((first, tail)) = rest.split_once(' ') {
        if !matches!(first, "o" | "a" | "os" | "as" | "the" | "app" | "aplicativo" | "programa" | "meu" | "minha" | "jogo" | "janela") {
            break;
        }
        rest = tail;
    }
    // "a janela do Chrome" leaves "do chrome".
    if rest.len() < full.len() {
        for filler in ["do ", "da ", "de "] {
            rest = rest.strip_prefix(filler).unwrap_or(rest);
        }
    }
    rest.to_string()
}

/// Whether a normalised text has these words, one after the other.
pub(crate) fn has_words(text: &str, words: &str) -> bool {
    format!(" {text} ").contains(&format!(" {words} "))
}

/// Similarity in 0.0..=1.0 from the edit distance.
pub(crate) fn similarity(a: &str, b: &str) -> f32 {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let longest = a.len().max(b.len());
    if longest == 0 {
        return 1.0;
    }
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = diagonal + usize::from(ca != cb);
            diagonal = row[j + 1];
            row[j + 1] = cost.min(diagonal + 1).min(row[j] + 1);
        }
    }
    1.0 - row[b.len()] as f32 / longest as f32
}

/// How well a normalised name answers a normalised query, 0 (no match) to 100 (same text).
pub(crate) fn score(query: &str, name: &str) -> u32 {
    if query.is_empty() || name.is_empty() {
        return 0;
    }
    if query == name {
        return 100;
    }
    let (query_flat, name_flat) = (compact(query), compact(name));
    if query_flat == name_flat {
        return 95;
    }
    let query_words: Vec<&str> = query.split(' ').collect();
    let name_words: Vec<&str> = name.split(' ').collect();
    // "notepad" must never open "Notepad++".
    if name_words.iter().any(|n| n.ends_with(['+', '#']) && query_words.contains(&n.trim_end_matches(['+', '#']))) {
        return 0;
    }
    let extra = name_words.len().saturating_sub(query_words.len()).min(8) as u32;
    if name.starts_with(query) && name.as_bytes().get(query.len()) == Some(&b' ') {
        return 88 - extra;
    }
    if query_words.iter().all(|w| name_words.contains(w)) {
        return 78 - extra;
    }
    let long = query_flat.chars().count() >= 3;
    if long && query_words.iter().all(|q| name_words.iter().any(|n| n.starts_with(q))) {
        return 66 - extra;
    }
    // Typos and speech recognition slips, e.g. "spotfy".
    if query_flat.chars().count() >= 5 && similarity(&query_flat, &name_flat) >= 0.8 {
        return 60;
    }
    if query_flat.chars().count() >= 4 && name_flat.contains(&query_flat) {
        return 54 - extra;
    }
    // The person said more than the name: "spotify music". The name must cover most of it.
    if name_words.iter().all(|w| query_words.contains(w)) && name_flat.len() * 100 >= query_flat.len() * 65 && name_flat.len() >= 4 {
        return 48;
    }
    0
}

/// `score`, but any alias of the query may match as well.
pub(crate) fn score_with_aliases(query: &str, name: &str) -> u32 {
    let direct = score(query, name);
    let Some(alias) = alias(query) else { return direct };
    if alias.names.contains(&name) { direct.max(96) } else { direct }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn norm_removes_accents_and_punctuation() {
        assert_eq!(norm("Configurações"), "configuracoes");
        assert_eq!(norm("  Câmera — Windows®  "), "camera windows");
        assert_eq!(norm("Notepad++"), "notepad++");
        assert_eq!(norm("Cafe\u{301}"), "cafe");
        assert_eq!(norm("WhatsApp.Root"), "whatsapp root");
    }

    #[test]
    fn query_drops_fillers_but_never_everything() {
        assert_eq!(query("o aplicativo Spotify"), "spotify");
        assert_eq!(query("a janela do Chrome"), "chrome");
        assert_eq!(query("a"), "a");
        assert_eq!(query("Bloco de Notas"), "bloco de notas");
    }

    #[test]
    fn score_orders_matches_sensibly() {
        let exact = score("chrome", "chrome");
        let prefix = score("photoshop", "photoshop 2025");
        let word = score("photoshop", "adobe photoshop 2025");
        let part = score("photosh", "adobe photoshop 2025");
        assert!(exact > prefix && prefix > word && word > part && part > 0);
        assert!(score("spotfy", "spotify") > 0);
        assert!(score("discord app", "discord") > 0);
    }

    #[test]
    fn score_never_guesses_a_different_app() {
        assert_eq!(score("photoshop", "photos"), 0);
        assert_eq!(score("google docs", "google chrome"), 0);
        assert_eq!(score("excel", "outlook"), 0);
        assert_eq!(score("steam", "microsoft teams"), 0);
        assert_eq!(score("ps", "apps"), 0);
    }

    #[test]
    fn aliases_work_both_ways() {
        for (said, installed) in [
            ("calculadora", "calculator"),
            ("calculator", "calculadora"),
            ("notepad", "bloco de notas"),
            ("bloco de notas", "notepad"),
            ("settings", "configuracoes"),
            ("arquivos", "file explorer"),
            ("vscode", "visual studio code"),
            ("vs code", "visual studio code"),
            ("zap", "whatsapp"),
            ("loja", "microsoft store"),
        ] {
            assert!(score_with_aliases(said, installed) >= 95, "{said} -> {installed}");
        }
        assert_eq!(score_with_aliases("notepad", "notepad++"), 0);
        assert!(is_browser(&query("o navegador")));
    }

    #[test]
    fn slips_of_speech_recognition_are_corrected() {
        for (said, meant) in [
            ("whats up", "whatsapp"),
            ("calculadoura", "calculadora"),
            ("bloco de nota", "bloco de notas"),
            ("esplorador de arquivos", "explorador de arquivos"),
            ("gerenciador de tarefaz", "gerenciador de tarefas"),
            ("painel de controli", "painel de controle"),
            ("feramenta de captura", "ferramenta de captura"),
            ("maincraft", "minecraft"),
            ("camara", "camera"),
        ] {
            assert_eq!(heard(&query(said)), Some(meant), "{said}");
        }
        // A real name is never "corrected", and neither is something far from every name.
        for said in ["steam", "teams", "gmail", "photoshop", "fotos", "notas", "obs studio", "word", "blender"] {
            assert_eq!(heard(said), None, "{said}");
        }
        for (wrong, right) in SLIPS {
            assert_eq!(&norm(wrong), wrong);
            assert!(SLIPS.iter().all(|(w, _)| w != right), "{right} is corrected again");
        }
        assert!(score_loose("crome", "google chrome") >= 45);
        assert!(score_loose("discorde", "discord") >= 45);
        assert_eq!(score_loose("steam", "microsoft teams"), 0);
        assert_eq!(score_loose("fotos", "bloco de notas"), 0);
        assert_eq!(score_loose("chrome", "google chrome"), 0, "exact words are not a loose match");
    }

    #[test]
    fn alias_names_are_normalised_and_unique() {
        let mut seen = std::collections::HashSet::new();
        for name in ALIASES.iter().flat_map(|a| a.names) {
            assert_eq!(&norm(name), name);
            assert!(seen.insert(name), "{name} is listed twice");
        }
    }
}
