//! Obsidian vault access and persistent LowFly memories.
use serde::{Deserialize, Serialize};
use tauri::Manager;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VaultStatus {
    pub path: String,
    pub exists: bool,
    pub note_count: u32,
    pub is_obsidian_vault: bool,
    pub is_default: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct VaultHit {
    pub title: String,
    pub relative_path: String,
    pub snippet: String,
    pub tags: Vec<String>,
    pub score: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VaultSaved {
    pub title: String,
    pub relative_path: String,
    pub updated: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VaultRecentNote {
    pub title: String,
    pub relative_path: String,
    pub updated_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VaultSummary {
    pub profile_excerpt: String,
    pub recent_notes: Vec<VaultRecentNote>,
    pub text: String,
}

pub fn default_vault_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .map(|p| p.join("Documents").join("LowFly Vault"))
        .unwrap_or_else(|| crate::paths::data_dir().join("vault"))
}

pub fn active_vault_dir(config: &crate::config::AppConfig) -> (PathBuf, bool) {
    let default = default_vault_dir();
    match config.vault_path.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(path) => (PathBuf::from(path), PathBuf::from(path) == default),
        None => (default, true),
    }
}

fn note_count(dir: &Path) -> u32 {
    let mut files = Vec::new();
    collect_markdown(dir, dir, &mut files, 400);
    files.len() as u32
}

fn status(dir: &Path, is_default: bool) -> VaultStatus {
    VaultStatus {
        path: dir.to_string_lossy().into_owned(),
        exists: dir.is_dir(),
        note_count: note_count(dir),
        is_obsidian_vault: dir.join(".obsidian").is_dir(),
        is_default,
    }
}

pub fn ensure_vault(dir: &Path) -> Result<VaultStatus, String> {
    fs::create_dir_all(dir).map_err(|e| format!("Não consegui criar o vault: {e}"))?;
    fs::create_dir_all(dir.join("Notas")).map_err(|e| e.to_string())?;
    fs::create_dir_all(dir.join("Relatorios")).map_err(|e| e.to_string())?;
    create_if_missing(&dir.join("Bem-vindo.md"), "# Bem-vindo ao LowFly Vault\n\nEste vault guarda memórias e notas que você pedir para salvar.\n")?;
    create_if_missing(&dir.join("Perfil.md"), "# Perfil\n\nAdicione aqui informações úteis sobre você.\n")?;
    Ok(status(dir, dir == default_vault_dir()))
}

fn create_if_missing(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    let mut file = match fs::OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
        Err(e) => return Err(e.to_string()),
    };
    file.write_all(text.as_bytes()).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn vault_init(app: tauri::AppHandle) -> Result<VaultStatus, String> {
    let config = app.state::<crate::Shell>().config();
    let (dir, is_default) = active_vault_dir(&config);
    let should_initialize = is_default
        || !dir.exists()
        || fs::read_dir(&dir).map_err(|e| e.to_string())?.next().is_none();
    if should_initialize {
        ensure_vault(&dir).map(|mut s| { s.is_default = is_default; s })
    } else {
        Ok(status(&dir, is_default))
    }
}

#[tauri::command]
pub fn vault_status(shell: tauri::State<'_, crate::Shell>) -> Result<VaultStatus, String> {
    let (dir, is_default) = active_vault_dir(&shell.config());
    Ok(status(&dir, is_default))
}

#[tauri::command]
pub async fn vault_pick_folder(app: tauri::AppHandle) -> Result<Option<VaultStatus>, String> {
    let picked = tauri::async_runtime::spawn_blocking(pick_folder_native)
        .await.map_err(|e| format!("Falha ao abrir o seletor de pastas: {e}"))??;
    let Some(dir) = picked else { return Ok(None) };
    if dir.as_os_str().is_empty() || !dir.is_absolute() {
        return Err("A pasta escolhida não é válida.".into());
    }
    if !dir.exists() {
        fs::create_dir_all(&dir).map_err(|e| format!("Não consegui acessar a pasta: {e}"))?;
    }
    if !dir.is_dir() { return Err("O caminho escolhido não é uma pasta.".into()); }
    let empty = fs::read_dir(&dir).map_err(|e| e.to_string())?.next().is_none();
    if empty { ensure_vault(&dir)?; }
    let mut patch = serde_json::Map::new();
    patch.insert("vaultPath".into(), serde_json::Value::String(dir.to_string_lossy().into_owned()));
    let config = crate::config::update(&app, &patch)?;
    let (active, is_default) = active_vault_dir(&config);
    Ok(Some(status(&active, is_default)))
}

fn pick_folder_native() -> Result<Option<PathBuf>, String> {
    let script = r#"$ErrorActionPreference='Stop'; [Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false); Add-Type -AssemblyName System.Windows.Forms; $d=New-Object System.Windows.Forms.FolderBrowserDialog; $d.Description='Escolha o LowFly Vault'; $d.ShowNewFolderButton=$true; if($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK){ [Console]::Out.Write($d.SelectedPath) }"#;
    let mut command = std::process::Command::new("powershell.exe");
    command.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", script]);
    #[cfg(windows)]
    { use std::os::windows::process::CommandExt; command.creation_flags(0x0800_0000); }
    let output = command.output().map_err(|e| format!("Não consegui abrir o seletor de pastas: {e}"))?;
    if !output.status.success() { return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned()); }
    let text = String::from_utf8(output.stdout).map_err(|e| e.to_string())?;
    let path = text.trim().trim_start_matches('\u{feff}');
    Ok((!path.is_empty()).then(|| PathBuf::from(path)))
}

#[tauri::command]
pub fn vault_open(shell: tauri::State<'_, crate::Shell>, open_obsidian: Option<bool>) -> Result<(), String> {
    let (dir, _) = active_vault_dir(&shell.config());
    if open_obsidian == Some(true) {
        let encoded: String = url::form_urlencoded::byte_serialize(dir.to_string_lossy().as_bytes()).collect();
        crate::win32::shell_open(&format!("obsidian://open?path={encoded}"))
    } else {
        crate::win32::shell_open(&dir.to_string_lossy())
    }
}

#[tauri::command]
pub fn vault_recall(shell: tauri::State<'_, crate::Shell>, query: String, limit: Option<u32>) -> Result<Vec<VaultHit>, String> {
    let (dir, _) = active_vault_dir(&shell.config());
    recall_dir(&dir, &query, limit)
}

fn recall_dir(dir: &Path, query: &str, limit: Option<u32>) -> Result<Vec<VaultHit>, String> {
    if !dir.is_dir() { return Ok(Vec::new()); }
    let query = normalize(&query);
    if query.is_empty() { return Ok(Vec::new()); }
    let mut files = Vec::new();
    collect_markdown(&dir, &dir, &mut files, 400);
    let mut hits = Vec::new();
    for path in files {
        let Ok(body) = read_limited(&path) else { continue };
        let title = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let tags = extract_tags(&body);
        let title_n = normalize(&title);
        let tags_n = normalize(&tags.join(" "));
        let body_n = normalize(&body);
        let mut score = 0.0;
        for term in query.split_whitespace() {
            if title_n.contains(term) { score += 5.0; }
            if tags_n.contains(term) { score += 3.0; }
            if body_n.contains(term) { score += 1.0; }
        }
        if score > 0.0 {
            let snippet = scrub_secrets(body.lines().find(|l| normalize(l).contains(query.split_whitespace().next().unwrap_or(""))).unwrap_or(&body).trim());
            let clean_title = scrub_secrets(&title);
            let clean_tags = tags.into_iter().map(|t| scrub_secrets(&t)).collect();
            hits.push(VaultHit { title: clean_title, relative_path: relative(&dir, &path), snippet: truncate(&snippet, 280), tags: clean_tags, score });
        }
    }
    hits.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.title.cmp(&b.title)));
    hits.truncate(limit.unwrap_or(8).clamp(1, 50) as usize);
    Ok(hits)
}

#[tauri::command]
pub fn vault_remember(shell: tauri::State<'_, crate::Shell>, title: String, content: String, tags: Option<Vec<String>>, folder: Option<String>) -> Result<VaultSaved, String> {
    let (root, _) = active_vault_dir(&shell.config());
    remember_at(&root, title, content, tags, folder)
}

fn remember_at(root: &Path, title: String, content: String, tags: Option<Vec<String>>, folder: Option<String>) -> Result<VaultSaved, String> {
    if contains_secret(&title) || contains_secret(&content) || tags.as_ref().is_some_and(|ts| ts.iter().any(|t| contains_secret(t))) {
        return Err("A nota parece conter uma chave ou token secreto.".into());
    }
    fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let target_dir = if folder.as_deref().is_some_and(|f| normalize(f) == "perfil") { root.to_path_buf() } else { root.join("Notas") };
    fs::create_dir_all(&target_dir).map_err(|e| e.to_string())?;
    let canonical_root = fs::canonicalize(root).map_err(|e| e.to_string())?;
    let canonical_parent = fs::canonicalize(&target_dir).map_err(|e| e.to_string())?;
    if !canonical_parent.starts_with(&canonical_root) { return Err("Caminho fora do vault.".into()); }
    let is_profile = target_dir == root.to_path_buf();
    let target = if is_profile {
        let p = canonical_parent.join("Perfil.md");
        if p.exists() && !fs::canonicalize(&p).map_err(|e| e.to_string())?.starts_with(&canonical_root) {
            return Err("Caminho fora do vault.".into());
        }
        p
    } else {
        let base = slug(&title);
        let mut candidate = canonical_parent.join(format!("{base}.md"));
        let mut n = 2u32;
        while candidate.exists() && n < 1000 {
            candidate = canonical_parent.join(format!("{base}-{n}.md"));
            n += 1;
        }
        candidate
    };
    let tag_yaml = tags.unwrap_or_default().into_iter().map(|t| format!("  - {}", yaml_quote(&t))).collect::<Vec<_>>().join("\n");
    let text = format!("---\ntitle: {}\ntags:\n{}\n---\n\n{}\n", yaml_quote(title.trim()), tag_yaml, content.trim());
    let nonce = std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let tmp = canonical_parent.join(format!(".lowfly-{}-{nonce}.tmp", std::process::id()));
    {
        use std::io::Write;
        let mut f = fs::OpenOptions::new().write(true).create_new(true).open(&tmp).map_err(|e| e.to_string())?;
        f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    }
    if let Err(e) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(VaultSaved { title: title.trim().to_owned(), relative_path: relative(&canonical_root, &target), updated: now_string() })
}

#[tauri::command]
pub fn vault_summary(shell: tauri::State<'_, crate::Shell>) -> Result<VaultSummary, String> {
    let (root, _) = active_vault_dir(&shell.config());
    let canonical_root = fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
    let profile_path = root.join("Perfil.md");
    let profile = fs::symlink_metadata(&profile_path)
        .ok()
        .filter(|m| !m.file_type().is_symlink())
        .and_then(|_| fs::canonicalize(&profile_path).ok())
        .filter(|p| p.starts_with(&canonical_root))
        .and_then(|p| read_limited(&p).ok())
        .unwrap_or_default();
    let profile_excerpt = truncate(&scrub_secrets(profile.trim()), 700);
    let mut files = Vec::new();
    collect_markdown(&root.join("Notas"), &canonical_root, &mut files, 400);
    let mut recent = files.into_iter().filter_map(|p| {
        let meta = fs::metadata(&p).ok()?;
        let updated_at = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64;
        let title = scrub_secrets(&p.file_stem()?.to_string_lossy());
        Some(VaultRecentNote { title, relative_path: relative(&canonical_root, &p), updated_at })
    }).collect::<Vec<_>>();
    recent.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    recent.truncate(12);
    let mut text = String::new();
    if !profile_excerpt.is_empty() { text.push_str("Perfil: "); text.push_str(&profile_excerpt); }
    for n in &recent { if !text.is_empty() { text.push_str("\n"); } text.push_str("Nota recente: "); text.push_str(&n.title); }
    text = truncate(&text, 1400);
    Ok(VaultSummary { profile_excerpt, recent_notes: recent, text })
}

fn collect_markdown(base: &Path, root: &Path, out: &mut Vec<PathBuf>, max: usize) {
    if out.len() >= max || !base.is_dir() { return; }
    let Ok(canonical_root) = fs::canonicalize(root) else { return };
    let Ok(canonical_base) = fs::canonicalize(base) else { return };
    if !canonical_base.starts_with(&canonical_root) { return; }
    let Ok(entries) = fs::read_dir(&canonical_base) else { return };
    for entry in entries.flatten() {
        if out.len() >= max { break; }
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() { continue; }
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { continue };
        if name.starts_with('.') || [".obsidian", ".trash", ".git"].contains(&name) { continue; }
        let Ok(canon) = fs::canonicalize(&path) else { continue };
        if !canon.starts_with(&canonical_root) { continue; }
        if ft.is_dir() { collect_markdown(&canon, &canonical_root, out, max); }
        else if ft.is_file() && canon.extension().is_some_and(|e| e.eq_ignore_ascii_case("md")) { out.push(canon); }
    }
}

fn read_limited(path: &Path) -> Result<String, String> {
    let f = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new(); f.take(512 * 1024).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}
fn relative(root: &Path, path: &Path) -> String { path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/") }
fn normalize(s: &str) -> String { s.chars().flat_map(|c| { let c = c.to_lowercase().next().unwrap_or(c); match c { 'á'|'à'|'â'|'ã'|'ä'|'å' => "a".chars().collect::<Vec<_>>(), 'é'|'è'|'ê'|'ë' => vec!['e'], 'í'|'ì'|'î'|'ï' => vec!['i'], 'ó'|'ò'|'ô'|'õ'|'ö' => vec!['o'], 'ú'|'ù'|'û'|'ü' => vec!['u'], 'ç' => vec!['c'], 'ñ' => vec!['n'], _ => vec![c] } }).collect() }
fn extract_tags(body: &str) -> Vec<String> { let mut tags = Vec::new(); if let Some(front) = body.strip_prefix("---").and_then(|s| s.split("---").next()) { let mut active = false; for line in front.lines() { let t = line.trim(); if t.starts_with("tags:") { active = true; if let Some(v) = t.strip_prefix("tags:").map(str::trim).filter(|v| !v.is_empty()) { tags.extend(v.trim_matches(['[',']']).split(',').map(|x| x.trim().trim_matches(['\'', '"']).to_owned())); } } else if active && t.starts_with('-') { tags.push(t[1..].trim().trim_matches(['\'', '"']).to_owned()); } else if active && !t.is_empty() { active = false; } } } tags }
const SECRET_PATTERNS: &[&str] = &[
    "sk-", "gsk_", "xai-", "ghp_", "github_pat_", "aiza", "aq.", "rrt_", "xoxb-", "xoxp-",
    "api_key=", "apikey=", "api-key:", "secret_key=", "password=", "password:", "senha=", "senha:",
];
fn contains_secret(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    lower.contains("bearer ") || SECRET_PATTERNS.iter().any(|p| lower.contains(p))
}
fn scrub_secrets(s: &str) -> String {
    let words = s.split_whitespace().collect::<Vec<_>>();
    let mut out = Vec::new(); let mut redact_next = false;
    for word in words {
        let lower = word.to_ascii_lowercase();
        if redact_next { out.push("[REDACTED]"); redact_next = false; continue; }
        if matches!(lower.as_str(), "bearer" | "senha:" | "password:" | "senha" | "password") {
            out.push(if lower == "bearer" { "Bearer" } else { "[REDACTED]" });
            redact_next = true;
            continue;
        }
        if lower.starts_with("bearer:") || lower.starts_with("bearer=") { out.push("Bearer [REDACTED]"); continue; }
        if SECRET_PATTERNS.iter().any(|p| lower.contains(p)) { out.push("[REDACTED]"); }
        else { out.push(word); }
    }
    out.join(" ")
}
fn slug(s: &str) -> String { let mut out = String::new(); let mut dash = false; for c in normalize(s).chars() { if c.is_ascii_alphanumeric() { out.push(c); dash = false; } else if !dash && !out.is_empty() { out.push('-'); dash = true; } } let out = out.trim_matches('-'); if out.is_empty() { "nota".into() } else { out.chars().take(72).collect() } }
fn yaml_quote(s: &str) -> String { format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', " ")) }
fn truncate(s: &str, max: usize) -> String { let mut chars = s.chars(); let result: String = chars.by_ref().take(max).collect(); if chars.next().is_some() { format!("{result}…") } else { result } }
fn now_string() -> String { format!("{}", std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ensure_remember_recall_and_secret_scrubbing() {
        let dir = std::env::temp_dir().join(format!("lowfly-vault-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap(); fs::write(dir.join("Perfil.md"), "keep me").unwrap();
        ensure_vault(&dir).unwrap(); assert_eq!(fs::read_to_string(dir.join("Perfil.md")).unwrap(), "keep me");
        let saved = remember_at(&dir, "Reunião amanhã".into(), "Projeto importante para amanhã.".into(), Some(vec!["trabalho".into()]), None).unwrap();
        assert_eq!(saved.relative_path, "Notas/reuniao-amanha.md");
        let hits = recall_dir(&dir, "reuniao", Some(4)).unwrap(); assert_eq!(hits.len(), 1); assert_eq!(hits[0].tags, vec!["trabalho"]);
        let traversal = remember_at(&dir, "../../fora".into(), "conteúdo".into(), None, None).unwrap();
        assert_eq!(traversal.relative_path, "Notas/fora.md");
        assert!(!dir.parent().unwrap().join("fora.md").exists());
        assert!(remember_at(&dir, "segredo".into(), "Bearer abc123".into(), None, None).is_err());
        assert!(scrub_secrets("token Bearer abc123").contains("Bearer [REDACTED]"));
        assert!(!scrub_secrets("api_key=supersecret").contains("supersecret"));
        assert!(slug("../../segredo").chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
        let _ = fs::remove_dir_all(dir);
    }
}
