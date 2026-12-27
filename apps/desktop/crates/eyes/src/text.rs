//! Label normalisation and text similarity. Pure functions, no OS calls.

/// Lowercase, strip accents and punctuation, collapse spaces.
pub fn normalize(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut space = true;
    for ch in input.chars() {
        let mapped: &str = match ch {
            'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' | 'Á' | 'À' | 'Â' | 'Ã' | 'Ä' | 'Å' => "a",
            'é' | 'è' | 'ê' | 'ë' | 'É' | 'È' | 'Ê' | 'Ë' => "e",
            'í' | 'ì' | 'î' | 'ï' | 'Í' | 'Ì' | 'Î' | 'Ï' => "i",
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' | 'Ó' | 'Ò' | 'Ô' | 'Õ' | 'Ö' => "o",
            'ú' | 'ù' | 'û' | 'ü' | 'Ú' | 'Ù' | 'Û' | 'Ü' => "u",
            'ç' | 'Ç' => "c",
            'ñ' | 'Ñ' => "n",
            'ß' => "ss",
            _ => "",
        };
        if !mapped.is_empty() {
            out.push_str(mapped);
            space = false;
        } else if ch.is_alphanumeric() {
            out.extend(ch.to_lowercase());
            space = false;
        } else if !space {
            out.push(' ');
            space = true;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleHint {
    None,
    Button,
    Tab,
    Menu,
    Link,
    Icon,
    Field,
}

fn role_word(word: &str) -> Option<RoleHint> {
    Some(match word {
        "botao" | "button" | "btn" => RoleHint::Button,
        "aba" | "guia" | "tab" => RoleHint::Tab,
        "menu" | "opcao" | "option" | "item" => RoleHint::Menu,
        "link" | "atalho" => RoleHint::Link,
        "icone" | "icon" | "simbolo" | "imagem" => RoleHint::Icon,
        "campo" | "caixa" | "field" | "input" | "barra" | "box" | "textbox" => RoleHint::Field,
        _ => return None,
    })
}

fn english_role(word: &str) -> bool {
    matches!(word, "button" | "btn" | "tab" | "menu" | "link" | "icon" | "field" | "input" | "box" | "textbox")
}

fn stop_word(word: &str) -> bool {
    matches!(word, "de" | "do" | "da" | "dos" | "das" | "o" | "a" | "os" | "as" | "no" | "na" | "the" | "of" | "para" | "to" | "texto" | "text")
}

/// A parsed model label.
#[derive(Debug, Clone)]
pub struct Label {
    /// Full normalised label.
    pub norm: String,
    /// Label without leading role words ("botão enviar" -> "enviar").
    pub core: String,
    pub hint: RoleHint,
}

impl Label {
    pub fn parse(raw: &str) -> Self {
        let norm = normalize(raw);
        let words: Vec<&str> = norm.split(' ').filter(|w| !w.is_empty()).collect();
        let mut hint = RoleHint::None;
        let mut start = 0;
        if let Some(first) = words.first().and_then(|w| role_word(w)) {
            let mut i = 1;
            while i < words.len() && (stop_word(words[i]) || role_word(words[i]).is_some()) {
                i += 1;
            }
            if i < words.len() {
                hint = first;
                start = i;
            }
        }
        let mut end = words.len();
        // English puts the role last: "Settings button", "File menu".
        if hint == RoleHint::None
            && words.len() >= 2
            && let Some(last) = words.last().filter(|w| english_role(w)).and_then(|w| role_word(w))
        {
            hint = last;
            end -= 1;
        }
        let core = words[start..end].join(" ");
        Label { norm, core, hint }
    }

    pub fn is_empty(&self) -> bool {
        self.norm.is_empty()
    }

    /// Longest word of the core label in its original spelling, for provider-side name search.
    pub fn search_key(raw: &str) -> Option<String> {
        let parsed = Label::parse(raw);
        let core_words: Vec<&str> = parsed.core.split(' ').collect();
        raw.split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() >= 3 && core_words.contains(&normalize(w).as_str()))
            .max_by_key(|w| w.chars().count())
            .map(str::to_string)
    }
}

const SYNONYMS: &[&[&str]] = &[
    &["lupa", "pesquisar", "pesquisa", "buscar", "busca", "search", "procurar"],
    &["enviar", "send", "submit", "mandar"],
    &["fechar", "close", "sair", "x"],
    &["engrenagem", "configuracoes", "settings", "ajustes", "opcoes", "preferencias"],
    &["voltar", "back", "anterior", "retornar"],
    &["avancar", "forward", "proximo", "next", "seguinte"],
    &["recarregar", "atualizar", "reload", "refresh"],
    &["minimizar", "minimize"],
    &["maximizar", "maximize", "restaurar"],
    &["iniciar", "start", "inicio"],
    &["baixar", "download", "downloads"],
    &["salvar", "save", "guardar"],
    &["excluir", "apagar", "deletar", "delete", "remover", "lixeira"],
    &["biblioteca", "library"],
    &["loja", "store"],
    &["entrar", "login", "sign in", "acessar"],
    &["novo", "nova", "new", "adicionar", "add", "mais"],
    &["casa", "home", "inicial", "pagina inicial"],
    &["perfil", "profile", "conta", "account", "avatar"],
    &["notificacoes", "notifications", "sino"],
    &["arquivo", "file"],
    &["editar", "edit"],
    &["exibir", "view", "ver", "visualizar"],
    &["ajuda", "help"],
    &["abrir", "open"],
    &["cancelar", "cancel"],
    &["copiar", "copy"],
    &["colar", "paste"],
    &["recortar", "cut"],
    &["desfazer", "undo"],
    &["refazer", "redo"],
    &["imprimir", "print"],
    &["compartilhar", "share"],
    &["historico", "history"],
    &["favoritos", "favorites", "bookmarks"],
    &["extensoes", "extensions"],
    &["nova guia", "new tab", "nova aba"],
    &["nova janela", "new window"],
    &["sim", "yes"],
    &["nao", "no"],
    &["aplicar", "apply"],
    &["concluir", "finish", "done", "pronto", "concluido"],
    &["continuar", "continue", "prosseguir"],
    &["instalar", "install"],
    &["desinstalar", "uninstall"],
    &["jogar", "reproduzir", "play", "tocar"],
    &["pausar", "pause"],
    &["parar", "stop"],
    &["amigos", "friends"],
    &["comunidade", "community"],
    &["mensagens", "messages"],
    &["anexar", "attach", "anexo"],
    &["responder", "reply"],
    &["selecionar tudo", "select all"],
    &["renomear", "rename"],
    &["propriedades", "properties"],
    &["ferramentas", "tools"],
    &["janela", "window"],
    &["inserir", "insert"],
    &["formatar", "format"],
    &["sair", "exit", "quit", "sign out", "log out"],
    &["mais opcoes", "more options", "more"],
];

fn stem(word: &str) -> &str {
    let len = word.len();
    if len > 4 && (word.ends_with("oes") || word.ends_with("aes")) {
        &word[..len - 3]
    } else if len > 4 && word.ends_with("es") {
        &word[..len - 2]
    } else if len > 3 && word.ends_with('s') {
        &word[..len - 1]
    } else if len > 4 && word.ends_with("ao") {
        &word[..len - 2]
    } else {
        word
    }
}

fn same_stem(a: &str, b: &str) -> bool {
    let (sa, sb) = (stem(a), stem(b));
    sa == sb || (sa.len() >= 4 && sb.len() >= 4 && (sa.strip_suffix(['a', 'e', 'o']) == Some(sb) || sb.strip_suffix(['a', 'e', 'o']) == Some(sa)))
}

pub fn levenshtein(a: &str, b: &str, max: usize) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > max {
        return max + 1;
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0; b.len() + 1];
    for i in 1..=a.len() {
        cur[0] = i;
        let mut row_min = cur[0];
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            cur[j] = (prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost);
            row_min = row_min.min(cur[j]);
        }
        if row_min > max {
            return max + 1;
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

fn contains_words(haystack: &str, needle: &str) -> bool {
    let mut from = 0;
    while let Some(pos) = haystack[from..].find(needle) {
        let start = from + pos;
        let end = start + needle.len();
        let left = start == 0 || haystack.as_bytes()[start - 1] == b' ';
        let right = end == haystack.len() || haystack.as_bytes()[end] == b' ';
        if left && right {
            return true;
        }
        from = start + 1;
        while from < haystack.len() && !haystack.is_char_boundary(from) {
            from += 1;
        }
        if from >= haystack.len() {
            break;
        }
    }
    false
}

/// Similarity of a normalised query against a normalised element name, 0..1.
/// Exact > plural > prefix > whole word > contains > small edit distance.
pub fn similarity(query: &str, name: &str) -> f32 {
    if query.is_empty() || name.is_empty() {
        return 0.0;
    }
    if query == name {
        return 1.0;
    }
    let (ql, nl) = (query.len() as f32, name.len() as f32);
    let ratio = (ql / nl).min(nl / ql);
    if same_stem(query, name) {
        return 0.95;
    }
    let mut best: f32 = 0.0;
    if name.starts_with(query) {
        let boundary = name.as_bytes().get(query.len()) == Some(&b' ');
        if boundary {
            best = best.max(0.80 + 0.10 * ratio);
        } else if query.len() >= 3 {
            best = best.max(0.74 + 0.10 * ratio);
        }
    }
    if contains_words(name, query) {
        best = best.max(0.70 + 0.10 * ratio);
    } else if query.len() >= 3 && name.contains(query) {
        best = best.max(0.56 + 0.10 * ratio);
    }
    // The model described more than the element says ("Biblioteca de jogos" vs "Biblioteca").
    if name.len() >= 3 && contains_words(query, name) {
        let lead = if query.starts_with(name) { 0.62 } else { 0.52 };
        best = best.max(lead + 0.14 * ratio);
    }
    // All words present in any order, tolerating plurals and word prefixes.
    let q_words: Vec<&str> = query.split(' ').filter(|w| !stop_word(w)).collect();
    if !q_words.is_empty() {
        let n_words: Vec<&str> = name.split(' ').collect();
        let close = |q: &str, n: &str| q == n || same_stem(q, n) || (q.len() >= 4 && n.starts_with(q)) || (n.len() >= 5 && q.starts_with(n));
        let typo = |q: &str, n: &str| q.len() >= 6 && levenshtein(q, n, 1) <= 1;
        let sure = q_words.iter().filter(|q| n_words.iter().any(|n| close(q, n))).count();
        let found = q_words.iter().filter(|q| n_words.iter().any(|n| close(q, n) || typo(q, n))).count();
        let cover = found as f32 / q_words.len() as f32;
        if found == q_words.len() {
            let extra = (n_words.len().saturating_sub(q_words.len())) as f32;
            let top = if sure == found { 0.76 } else { 0.62 };
            best = best.max((top - 0.03 * extra).max(0.55));
        } else if q_words.len() >= 2 && cover >= 0.5 {
            best = best.max(0.34 + 0.24 * cover);
        }
    }
    let chars = query.chars().count().min(name.chars().count());
    let allowed = match chars {
        0..=3 => 0,
        4..=7 => 1,
        _ => 2,
    };
    if allowed > 0 {
        let d = levenshtein(query, name, allowed);
        if d <= allowed {
            best = best.max(0.64 - 0.06 * d as f32);
        }
    }
    best
}

/// Best similarity of a parsed label against a normalised name, synonyms included.
pub fn label_score(label: &Label, name: &str) -> f32 {
    if label.is_empty() || name.is_empty() {
        return 0.0;
    }
    let mut best = similarity(&label.norm, name);
    if label.core != label.norm {
        best = best.max(similarity(&label.core, name));
    }
    if best < 0.7 {
        // The whole label first ("new tab"), then the label without its role word ("settings").
        for key in [label.norm.as_str(), label.core.as_str()] {
            for group in SYNONYMS.iter().filter(|group| group.contains(&key)) {
                for alt in group.iter().filter(|alt| **alt != key) {
                    best = best.max(similarity(alt, name) * 0.8);
                }
            }
            if key == label.core {
                break;
            }
        }
    }
    best
}

/// Minimum text score for a label to count as found.
pub const ACCEPT: f32 = 0.5;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_accents_case_and_punctuation() {
        assert_eq!(normalize("  Configurações…  "), "configuracoes");
        assert_eq!(normalize("Não-Lidas (3)"), "nao lidas 3");
        assert_eq!(normalize("AÇÃO   Rápida"), "acao rapida");
        assert_eq!(normalize("&File"), "file");
        assert_eq!(normalize("···"), "");
    }

    #[test]
    fn strips_leading_role_words() {
        let l = Label::parse("botão Enviar");
        assert_eq!(l.core, "enviar");
        assert_eq!(l.hint, RoleHint::Button);
        let l = Label::parse("ícone de lupa");
        assert_eq!(l.core, "lupa");
        assert_eq!(l.hint, RoleHint::Icon);
        let l = Label::parse("campo de pesquisa");
        assert_eq!(l.core, "pesquisa");
        assert_eq!(l.hint, RoleHint::Field);
        // A role word alone stays as the label.
        let l = Label::parse("Menu");
        assert_eq!(l.core, "menu");
        assert_eq!(l.hint, RoleHint::None);
        let l = Label::parse("Biblioteca");
        assert_eq!(l.core, "biblioteca");
    }

    #[test]
    fn english_role_word_at_the_end_is_stripped() {
        let l = Label::parse("Settings button");
        assert_eq!((l.core.as_str(), l.hint), ("settings", RoleHint::Button));
        let l = Label::parse("File menu");
        assert_eq!((l.core.as_str(), l.hint), ("file", RoleHint::Menu));
        // Portuguese role words at the end are part of the name.
        assert_eq!(Label::parse("Nova guia").core, "nova guia");
        assert!(label_score(&Label::parse("File menu"), "arquivo") >= 0.7);
        assert!(label_score(&Label::parse("New tab"), "nova guia") >= 0.7);
        assert!(label_score(&Label::parse("Help"), "ajuda") >= 0.7);
    }

    #[test]
    fn search_key_keeps_original_spelling() {
        assert_eq!(Label::search_key("botão Configurações").as_deref(), Some("Configurações"));
        assert_eq!(Label::search_key("aba Loja").as_deref(), Some("Loja"));
    }

    #[test]
    fn similarity_is_ordered() {
        let exact = similarity("biblioteca", "biblioteca");
        let plural = similarity("biblioteca", "bibliotecas");
        let prefix = similarity("biblioteca", "biblioteca de jogos");
        let word = similarity("biblioteca", "abrir biblioteca agora");
        let contains = similarity("bibliotec", "minhabibliotecax");
        let typo = similarity("bibliotca", "biblioteca");
        assert!(exact > plural && plural > prefix, "{exact} {plural} {prefix}");
        assert!(prefix > word, "{prefix} {word}");
        assert!(word > contains, "{word} {contains}");
        assert!(typo >= ACCEPT && typo < word, "{typo}");
        assert!(similarity("loja", "comunidade") < ACCEPT);
        assert!(similarity("ok", "book") < ACCEPT);
    }

    #[test]
    fn descriptions_and_synonyms_match() {
        assert!(label_score(&Label::parse("botão enviar"), "enviar") > 0.95);
        assert!(label_score(&Label::parse("ícone de lupa"), "pesquisar") >= ACCEPT);
        assert!(label_score(&Label::parse("campo de pesquisa"), "pesquisar") >= 0.7);
        assert!(label_score(&Label::parse("Configuracoes"), &normalize("Configurações")) > 0.99);
        assert!(label_score(&Label::parse("amigos e chat"), &normalize("Amigos e Chat")) > 0.99);
        assert!(label_score(&Label::parse("Biblioteca de jogos"), "biblioteca") >= ACCEPT);
        assert!(label_score(&Label::parse("nova guia"), "nova guia") > 0.99);
        assert!(label_score(&Label::parse("fechar"), "comunidade") < ACCEPT);
    }

    #[test]
    fn levenshtein_bails_out() {
        assert_eq!(levenshtein("abc", "abd", 2), 1);
        assert_eq!(levenshtein("abc", "abcdefgh", 2), 3);
        assert_eq!(levenshtein("kitten", "sitting", 3), 3);
    }
}
