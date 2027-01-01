//! Obsidian vault access and persistent LowFly memories.
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    io::{ErrorKind, Read, Write},
    path::{Component, Path, PathBuf},
    time::{Duration, Instant, UNIX_EPOCH},
};
use tauri::Manager;

const MAX_SCAN_FILES: usize = 400;
const MAX_SCAN_DEPTH: usize = 6;
const MAX_SCAN_BYTES: usize = 8 * 1024 * 1024;
const MAX_SCAN_DURATION: Duration = Duration::from_millis(1500);
const MAX_FILE_BYTES: usize = 512 * 1024;
const MAX_PINNED_NOTES: usize = 20;
const MAX_PINNED_SUMMARY_NOTES: usize = 5;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct VaultStatus {
    pub path: String,
    pub exists: bool,
    pub note_count: u32,
    pub is_obsidian_vault: bool,
    pub is_default: bool,
    pub is_broad_folder: bool,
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
pub struct VaultNote {
    pub title: String,
    pub relative_path: String,
    pub content: String,
    pub tags: Vec<String>,
    pub updated_at: u64,
    pub pinned: bool,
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

struct ScanBudget {
    started: Instant,
    bytes_read: usize,
    visited: HashSet<PathBuf>,
}

impl ScanBudget {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            bytes_read: 0,
            visited: HashSet::new(),
        }
    }

    fn expired(&self) -> bool {
        self.started.elapsed() >= MAX_SCAN_DURATION
    }
}

#[cfg(windows)]
fn known_folder(id: &windows::core::GUID) -> Option<PathBuf> {
    use windows::Win32::UI::Shell::{KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoTaskMemFree(pv: *const std::ffi::c_void);
    }
    unsafe {
        let raw = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        if raw.is_null() {
            return None;
        }
        let text = raw.to_string().ok();
        CoTaskMemFree(raw.0.cast());
        text.filter(|s| !s.trim().is_empty()).map(PathBuf::from)
    }
}

fn documents_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    if let Some(dir) = known_folder(&windows::Win32::UI::Shell::FOLDERID_Documents) {
        return Some(dir);
    }
    std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .map(|p| PathBuf::from(p).join("Documents"))
}

pub fn default_vault_dir() -> PathBuf {
    documents_dir()
        .map(|p| p.join("LowFly Vault"))
        .unwrap_or_else(|| crate::paths::data_dir().join("vault"))
}

/// Resolves the configured vault root or the default `Documents\LowFly Vault` via Known Folders.
pub fn resolve_vault_root(config: &crate::config::AppConfig) -> Option<PathBuf> {
    match config
        .vault_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(path) => Some(PathBuf::from(path)),
        None => documents_dir().map(|p| p.join("LowFly Vault")),
    }
}

pub fn active_vault_dir(config: &crate::config::AppConfig) -> (PathBuf, bool) {
    let default = default_vault_dir();
    match config
        .vault_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(path) => {
            let candidate = PathBuf::from(path);
            let same = normalized_path_key(&candidate) == normalized_path_key(&default);
            (candidate, same)
        }
        None => (default, true),
    }
}

fn normalized_path_key(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw = resolved.to_string_lossy().replace('/', "\\");
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    stripped.trim_end_matches('\\').to_ascii_lowercase()
}

fn is_drive_root(path: &Path) -> bool {
    let key = normalized_path_key(path);
    let bytes = key.as_bytes();
    (bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        || (path.parent().is_none() && !key.is_empty())
}

fn broad_system_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(windows)]
    {
        use windows::Win32::UI::Shell::{
            FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Profile,
        };
        for id in [
            &FOLDERID_Profile,
            &FOLDERID_Documents,
            &FOLDERID_Desktop,
            &FOLDERID_Downloads,
        ] {
            if let Some(dir) = known_folder(id) {
                dirs.push(dir);
            }
        }
    }
    if let Some(profile) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
        let base = PathBuf::from(profile);
        dirs.push(base.join("Documents"));
        dirs.push(base.join("Desktop"));
        dirs.push(base.join("Downloads"));
        dirs.push(base);
    }
    for env_var in [
        "SystemRoot",
        "WINDIR",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
        "APPDATA",
        "LOCALAPPDATA",
    ] {
        if let Some(val) = std::env::var_os(env_var).filter(|v| !v.is_empty()) {
            dirs.push(PathBuf::from(val));
        }
    }
    for literal in [
        r"C:\Windows",
        r"C:\Program Files",
        r"C:\Program Files (x86)",
        r"C:\ProgramData",
        r"C:\Users",
    ] {
        dirs.push(PathBuf::from(literal));
    }
    dirs
}

/// True when `dir` is not an Obsidian vault and points at a broad user/system root.
pub fn is_broad_folder(dir: &Path, is_obsidian_vault: bool) -> bool {
    if is_obsidian_vault {
        return false;
    }
    if is_drive_root(dir) {
        return true;
    }
    let target = normalized_path_key(dir);
    if target.is_empty() {
        return false;
    }
    broad_system_dirs()
        .iter()
        .any(|candidate| normalized_path_key(candidate) == target)
}

pub fn is_broad_vault(dir: &Path) -> bool {
    is_broad_folder(dir, dir.join(".obsidian").is_dir())
}

fn note_count(dir: &Path) -> u32 {
    if !dir.is_dir() {
        return 0;
    }
    let Ok(canonical_root) = fs::canonicalize(dir) else {
        return 0;
    };
    let mut files = Vec::new();
    let mut budget = ScanBudget::new();
    collect_markdown(&canonical_root, &canonical_root, &mut files, MAX_SCAN_FILES, 0, &mut budget);
    files.len() as u32
}

fn status(dir: &Path, is_default: bool) -> VaultStatus {
    let is_obsidian_vault = dir.join(".obsidian").is_dir();
    VaultStatus {
        path: dir.to_string_lossy().into_owned(),
        exists: dir.is_dir(),
        note_count: note_count(dir),
        is_obsidian_vault,
        is_default,
        is_broad_folder: is_broad_folder(dir, is_obsidian_vault),
    }
}

pub fn ensure_vault(dir: &Path) -> Result<VaultStatus, String> {
    fs::create_dir_all(dir).map_err(|e| format!("Não consegui criar o vault: {e}"))?;
    fs::create_dir_all(dir.join("Notas")).map_err(|e| e.to_string())?;
    fs::create_dir_all(dir.join("Relatorios")).map_err(|e| e.to_string())?;
    create_if_missing(
        &dir.join("Bem-vindo.md"),
        "# Bem-vindo ao LowFly Vault\n\nEste vault guarda memórias e notas que você pedir para salvar.\n",
    )?;
    create_if_missing(
        &dir.join("Perfil.md"),
        "# Perfil\n\nAdicione aqui informações úteis sobre você.\n",
    )?;
    Ok(status(
        dir,
        normalized_path_key(dir) == normalized_path_key(&default_vault_dir()),
    ))
}

fn create_if_missing(path: &Path, text: &str) -> Result<(), String> {
    let mut file = match fs::OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::AlreadyExists => return Ok(()),
        Err(e) => return Err(e.to_string()),
    };
    file.write_all(text.as_bytes()).map_err(|e| e.to_string())
}

fn write_atomic_checked(parent: &Path, target: &Path, text: &str) -> Result<(), String> {
    let nonce = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let tmp = parent.join(format!(".lowfly-{}-{nonce}.tmp", std::process::id()));
    {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| e.to_string())?;
        if let Err(e) = f.write_all(text.as_bytes()) {
            drop(f);
            let _ = fs::remove_file(&tmp);
            return Err(e.to_string());
        }
    }
    if let Err(e) = fs::rename(&tmp, target) {
        let _ = fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}

fn normalize_relative_input(relative_path: &str) -> Result<PathBuf, String> {
    let trimmed = relative_path.trim();
    if trimmed.is_empty() || trimmed.contains('\0') || trimmed.contains(':') {
        return Err("Caminho da nota inválido.".into());
    }
    let normalized = trimmed.replace('\\', "/");
    let rel = Path::new(&normalized);
    if rel.is_absolute() {
        return Err("Caminho fora do vault.".into());
    }
    let mut clean = PathBuf::new();
    for component in rel.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err("Caminho fora do vault.".into());
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err("Caminho da nota inválido.".into());
    }
    if !clean
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("md"))
    {
        return Err("Apenas arquivos Markdown (.md) são permitidos.".into());
    }
    Ok(clean)
}

fn resolve_note_path(root: &Path, relative_path: &str) -> Result<(PathBuf, PathBuf, String), String> {
    let clean_rel = normalize_relative_input(relative_path)?;
    let canonical_root = fs::canonicalize(root).map_err(|e| format!("Vault inacessível: {e}"))?;
    let candidate = canonical_root.join(&clean_rel);
    let meta = fs::symlink_metadata(&candidate).map_err(|_| "Nota não encontrada.".to_owned())?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("Caminho inválido para nota.".into());
    }
    let canonical_target =
        fs::canonicalize(&candidate).map_err(|_| "Nota não encontrada.".to_owned())?;
    if !canonical_target.starts_with(&canonical_root) {
        return Err("Caminho fora do vault.".into());
    }
    let rel_str = relative(&canonical_root, &canonical_target);
    Ok((canonical_root, canonical_target, rel_str))
}

#[tauri::command]
pub fn vault_init(app: tauri::AppHandle) -> Result<VaultStatus, String> {
    let config = app.state::<crate::Shell>().config();
    let (dir, is_default) = active_vault_dir(&config);
    let should_initialize = is_default
        || !dir.exists()
        || fs::read_dir(&dir).map_err(|e| e.to_string())?.next().is_none();
    if should_initialize {
        ensure_vault(&dir).map(|mut s| {
            s.is_default = is_default;
            s
        })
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
pub fn vault_use_default(app: tauri::AppHandle) -> Result<VaultStatus, String> {
    let default_dir = default_vault_dir();
    ensure_vault(&default_dir)?;
    let mut patch = serde_json::Map::new();
    patch.insert("vaultPath".into(), serde_json::Value::Null);
    crate::config::update(&app, &patch)?;
    Ok(status(&default_dir, true))
}

#[tauri::command]
pub async fn vault_pick_folder(app: tauri::AppHandle) -> Result<Option<VaultStatus>, String> {
    let picked = tauri::async_runtime::spawn_blocking(pick_folder_native)
        .await
        .map_err(|e| format!("Falha ao abrir o seletor de pastas: {e}"))??;
    let Some(dir) = picked else { return Ok(None) };
    if dir.as_os_str().is_empty() || !dir.is_absolute() {
        return Err("A pasta escolhida não é válida.".into());
    }
    if !dir.exists() {
        fs::create_dir_all(&dir).map_err(|e| format!("Não consegui acessar a pasta: {e}"))?;
    }
    if !dir.is_dir() {
        return Err("O caminho escolhido não é uma pasta.".into());
    }
    let empty = fs::read_dir(&dir).map_err(|e| e.to_string())?.next().is_none();
    if empty {
        ensure_vault(&dir)?;
    }
    let mut patch = serde_json::Map::new();
    patch.insert(
        "vaultPath".into(),
        serde_json::Value::String(dir.to_string_lossy().into_owned()),
    );
    let config = crate::config::update(&app, &patch)?;
    let (active, is_default) = active_vault_dir(&config);
    Ok(Some(status(&active, is_default)))
}

fn pick_folder_native() -> Result<Option<PathBuf>, String> {
    let script = r#"$ErrorActionPreference='Stop'; [Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false); Add-Type -AssemblyName System.Windows.Forms; $d=New-Object System.Windows.Forms.FolderBrowserDialog; $d.Description='Escolha o LowFly Vault'; $d.ShowNewFolderButton=$true; if($d.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK){ [Console]::Out.Write($d.SelectedPath) }"#;
    let mut command = std::process::Command::new("powershell.exe");
    command.args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-WindowStyle",
        "Hidden",
        "-Command",
        script,
    ]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let output = command
        .output()
        .map_err(|e| format!("Não consegui abrir o seletor de pastas: {e}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    let text = String::from_utf8(output.stdout).map_err(|e| e.to_string())?;
    let path = text.trim().trim_start_matches('\u{feff}');
    Ok((!path.is_empty()).then(|| PathBuf::from(path)))
}

#[tauri::command]
pub fn vault_open(
    shell: tauri::State<'_, crate::Shell>,
    open_obsidian: Option<bool>,
) -> Result<(), String> {
    let (dir, _) = active_vault_dir(&shell.config());
    if open_obsidian == Some(true) {
        let encoded: String =
            url::form_urlencoded::byte_serialize(dir.to_string_lossy().as_bytes()).collect();
        crate::win32::shell_open(&format!("obsidian://open?path={encoded}"))
    } else {
        crate::win32::shell_open(&dir.to_string_lossy())
    }
}

#[tauri::command]
pub fn vault_recall(
    shell: tauri::State<'_, crate::Shell>,
    query: String,
    limit: Option<u32>,
) -> Result<Vec<VaultHit>, String> {
    let (dir, _) = active_vault_dir(&shell.config());
    recall_dir(&dir, &query, limit)
}

fn recall_dir(dir: &Path, query: &str, limit: Option<u32>) -> Result<Vec<VaultHit>, String> {
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    let query = normalize(query);
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let canonical_root = fs::canonicalize(dir).map_err(|e| e.to_string())?;
    let mut files = Vec::new();
    let mut budget = ScanBudget::new();
    collect_markdown(&canonical_root, &canonical_root, &mut files, MAX_SCAN_FILES, 0, &mut budget);
    let mut hits = Vec::new();
    for path in files {
        if budget.expired() {
            break;
        }
        let Some(body) = read_limited_budget(&path, &mut budget) else {
            continue;
        };
        let title = path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let tags = extract_tags(&body);
        let title_n = normalize(&title);
        let tags_n = normalize(&tags.join(" "));
        let body_n = normalize(&body);
        let mut score = 0.0;
        for term in query.split_whitespace() {
            if title_n.contains(term) {
                score += 5.0;
            }
            if tags_n.contains(term) {
                score += 3.0;
            }
            if body_n.contains(term) {
                score += 1.0;
            }
        }
        if score > 0.0 {
            let first_term = query.split_whitespace().next().unwrap_or("");
            let raw_snippet = body
                .lines()
                .find(|l| normalize(l).contains(first_term))
                .unwrap_or(&body)
                .trim();
            let snippet = scrub_secrets(raw_snippet);
            let clean_title = scrub_secrets(&title);
            let clean_path = scrub_secrets(&relative(&canonical_root, &path));
            let clean_tags = tags.into_iter().map(|t| scrub_secrets(&t)).collect();
            hits.push(VaultHit {
                title: clean_title,
                relative_path: clean_path,
                snippet: truncate(&snippet, 280),
                tags: clean_tags,
                score,
            });
        }
    }
    hits.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.title.cmp(&b.title))
    });
    hits.truncate(limit.unwrap_or(8).clamp(1, 50) as usize);
    Ok(hits)
}

#[tauri::command]
pub fn vault_read(
    shell: tauri::State<'_, crate::Shell>,
    relative_path: String,
) -> Result<VaultNote, String> {
    let config = shell.config();
    let (root, _) = active_vault_dir(&config);
    read_note_at(&root, &relative_path, &config.pinned_notes)
}

fn read_note_at(root: &Path, relative_path: &str, pinned_notes: &[String]) -> Result<VaultNote, String> {
    let (_, target, rel_str) = resolve_note_path(root, relative_path)?;
    let raw = read_limited(&target)?;
    let meta = fs::metadata(&target).map_err(|e| e.to_string())?;
    let updated_at = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as u64);
    let file_stem = target
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let title = extract_title(&raw).unwrap_or(file_stem);
    let tags = extract_tags(&raw)
        .into_iter()
        .map(|t| scrub_secrets(&t))
        .collect();
    let content = scrub_secrets(strip_frontmatter(&raw).trim());
    let pinned = pinned_notes
        .iter()
        .any(|p| p.replace('\\', "/").eq_ignore_ascii_case(&rel_str));
    Ok(VaultNote {
        title: scrub_secrets(&title),
        relative_path: scrub_secrets(&rel_str),
        content,
        tags,
        updated_at,
        pinned,
    })
}

fn validate_note_fields(title: &str, content: &str, tags: &[String]) -> Result<(), String> {
    if contains_secret(title)
        || contains_secret(content)
        || tags.iter().any(|t| contains_secret(t))
    {
        return Err("A nota parece conter uma chave ou token secreto.".into());
    }
    Ok(())
}

fn format_note_markdown(title: &str, content: &str, tags: &[String]) -> String {
    let tag_yaml = tags
        .iter()
        .map(|t| t.trim())
        .filter(|t| !t.is_empty())
        .map(|t| format!("  - {}", yaml_quote(t)))
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "---\ntitle: {}\ntags:\n{}\n---\n\n{}\n",
        yaml_quote(title.trim()),
        tag_yaml,
        content.trim()
    )
}

#[tauri::command]
pub fn vault_update(
    shell: tauri::State<'_, crate::Shell>,
    relative_path: String,
    title: String,
    content: String,
    tags: Option<Vec<String>>,
) -> Result<VaultSaved, String> {
    let (root, _) = active_vault_dir(&shell.config());
    update_at(&root, &relative_path, title, content, tags)
}

fn update_at(
    root: &Path,
    relative_path: &str,
    title: String,
    content: String,
    tags: Option<Vec<String>>,
) -> Result<VaultSaved, String> {
    let (_, target, rel_str) = resolve_note_path(root, relative_path)?;
    let resolved_tags = match tags {
        Some(ts) => ts,
        None => read_limited(&target).map(|b| extract_tags(&b)).unwrap_or_default(),
    };
    validate_note_fields(&title, &content, &resolved_tags)?;
    let parent = target.parent().ok_or("Pasta da nota inválida.")?;
    let text = format_note_markdown(&title, &content, &resolved_tags);
    write_atomic_checked(parent, &target, &text)?;
    Ok(VaultSaved {
        title: scrub_secrets(title.trim()),
        relative_path: scrub_secrets(&rel_str),
        updated: now_string(),
    })
}

#[tauri::command]
pub fn vault_delete(
    shell: tauri::State<'_, crate::Shell>,
    relative_path: String,
) -> Result<(), String> {
    let (root, _) = active_vault_dir(&shell.config());
    delete_at(&root, &relative_path)
}

fn delete_at(root: &Path, relative_path: &str) -> Result<(), String> {
    let (_, target, _) = resolve_note_path(root, relative_path)?;
    fs::remove_file(&target).map_err(|e| format!("Não consegui remover a nota: {e}"))
}

#[tauri::command]
pub fn vault_pin(
    app: tauri::AppHandle,
    relative_path: String,
    pinned: bool,
) -> Result<crate::config::AppConfig, String> {
    let config = app.state::<crate::Shell>().config();
    let (root, _) = active_vault_dir(&config);
    let normalized = if pinned {
        let (_, _, rel_str) = resolve_note_path(&root, &relative_path)?;
        rel_str
    } else {
        relative_path.trim().replace('\\', "/")
    };
    let mut pins = config.pinned_notes;
    pins.retain(|p| !p.replace('\\', "/").eq_ignore_ascii_case(&normalized));
    if pinned {
        pins.insert(0, normalized);
        pins.truncate(MAX_PINNED_NOTES);
    }
    let mut patch = serde_json::Map::new();
    patch.insert(
        "pinnedNotes".into(),
        serde_json::to_value(pins).map_err(|e| e.to_string())?,
    );
    crate::config::update(&app, &patch)
}

#[tauri::command]
pub fn vault_remember(
    shell: tauri::State<'_, crate::Shell>,
    title: String,
    content: String,
    tags: Option<Vec<String>>,
    folder: Option<String>,
) -> Result<VaultSaved, String> {
    let (root, _) = active_vault_dir(&shell.config());
    remember_at(&root, title, content, tags, folder)
}

fn remember_at(
    root: &Path,
    title: String,
    content: String,
    tags: Option<Vec<String>>,
    folder: Option<String>,
) -> Result<VaultSaved, String> {
    let tags = tags.unwrap_or_default();
    validate_note_fields(&title, &content, &tags)?;
    fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let is_profile = folder
        .as_deref()
        .is_some_and(|f| normalize(f) == "perfil");
    let target_dir = if is_profile {
        root.to_path_buf()
    } else {
        root.join("Notas")
    };
    fs::create_dir_all(&target_dir).map_err(|e| e.to_string())?;
    let canonical_root = fs::canonicalize(root).map_err(|e| e.to_string())?;
    let canonical_parent = fs::canonicalize(&target_dir).map_err(|e| e.to_string())?;
    if !canonical_parent.starts_with(&canonical_root) {
        return Err("Caminho fora do vault.".into());
    }
    let text = format_note_markdown(&title, &content, &tags);
    let target = if is_profile {
        let p = canonical_parent.join("Perfil.md");
        if let Ok(meta) = fs::symlink_metadata(&p) {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err("Caminho inválido para Perfil.md.".into());
            }
            if !fs::canonicalize(&p)
                .map_err(|e| e.to_string())?
                .starts_with(&canonical_root)
            {
                return Err("Caminho fora do vault.".into());
            }
        }
        write_atomic_checked(&canonical_parent, &p, &text)?;
        p
    } else {
        let base = slug(&title);
        let mut created = None;
        for n in 1u32..=1000 {
            let name = if n == 1 {
                format!("{base}.md")
            } else {
                format!("{base}-{n}.md")
            };
            let candidate = canonical_parent.join(name);
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(mut file) => {
                    if let Err(e) = file.write_all(text.as_bytes()) {
                        drop(file);
                        let _ = fs::remove_file(&candidate);
                        return Err(e.to_string());
                    }
                    created = Some(candidate);
                    break;
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.to_string()),
            }
        }
        created.ok_or_else(|| "Não consegui criar um nome único para a nota.".to_owned())?
    };
    Ok(VaultSaved {
        title: scrub_secrets(title.trim()),
        relative_path: scrub_secrets(&relative(&canonical_root, &target)),
        updated: now_string(),
    })
}

#[tauri::command]
pub fn vault_summary(shell: tauri::State<'_, crate::Shell>) -> Result<VaultSummary, String> {
    let config = shell.config();
    let (root, _) = active_vault_dir(&config);
    summary_at(&root, &config.pinned_notes)
}

fn summary_at(root: &Path, pinned_notes: &[String]) -> Result<VaultSummary, String> {
    let canonical_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut budget = ScanBudget::new();
    let profile_path = root.join("Perfil.md");
    let profile = fs::symlink_metadata(&profile_path)
        .ok()
        .filter(|m| !m.file_type().is_symlink() && m.is_file())
        .and_then(|_| fs::canonicalize(&profile_path).ok())
        .filter(|p| p.starts_with(&canonical_root))
        .and_then(|p| read_limited_budget(&p, &mut budget))
        .unwrap_or_default();
    let profile_excerpt = truncate(&scrub_secrets(profile.trim()), 700);

    let mut pinned_lines = Vec::new();
    for rel in pinned_notes.iter().take(MAX_PINNED_SUMMARY_NOTES) {
        if budget.expired() {
            break;
        }
        let Ok((_, target, _)) = resolve_note_path(&canonical_root, rel) else {
            continue;
        };
        let Some(body) = read_limited_budget(&target, &mut budget) else {
            continue;
        };
        let title = extract_title(&body)
            .unwrap_or_else(|| target.file_stem().unwrap_or_default().to_string_lossy().into_owned());
        let excerpt = truncate(&scrub_secrets(strip_frontmatter(&body).trim()), 200);
        if !excerpt.is_empty() {
            pinned_lines.push(format!("Nota fixada ({}): {excerpt}", scrub_secrets(&title)));
        }
    }

    let mut files = Vec::new();
    collect_markdown(
        &root.join("Notas"),
        &canonical_root,
        &mut files,
        MAX_SCAN_FILES,
        0,
        &mut budget,
    );
    let mut recent = files
        .into_iter()
        .filter_map(|p| {
            let meta = fs::metadata(&p).ok()?;
            let updated_at = meta
                .modified()
                .ok()?
                .duration_since(UNIX_EPOCH)
                .ok()?
                .as_millis() as u64;
            let title = scrub_secrets(&p.file_stem()?.to_string_lossy());
            let rel = scrub_secrets(&relative(&canonical_root, &p));
            Some(VaultRecentNote {
                title,
                relative_path: rel,
                updated_at,
            })
        })
        .collect::<Vec<_>>();
    recent.sort_by_key(|note| std::cmp::Reverse(note.updated_at));
    recent.truncate(12);

    let mut text = String::new();
    if !profile_excerpt.is_empty() {
        text.push_str("Perfil: ");
        text.push_str(&profile_excerpt);
    }
    for line in pinned_lines {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&line);
    }
    for n in &recent {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str("Nota recente: ");
        text.push_str(&n.title);
    }
    text = truncate(&text, 1600);
    Ok(VaultSummary {
        profile_excerpt,
        recent_notes: recent,
        text,
    })
}

fn collect_markdown(
    base: &Path,
    canonical_root: &Path,
    out: &mut Vec<PathBuf>,
    max: usize,
    depth: usize,
    budget: &mut ScanBudget,
) {
    if out.len() >= max || depth > MAX_SCAN_DEPTH || budget.expired() || !base.is_dir() {
        return;
    }
    let Ok(canonical_base) = fs::canonicalize(base) else {
        return;
    };
    if !canonical_base.starts_with(canonical_root) || !budget.visited.insert(canonical_base.clone())
    {
        return;
    }
    let Ok(entries) = fs::read_dir(&canonical_base) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= max || budget.expired() {
            break;
        }
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || matches!(name, ".obsidian" | ".trash" | ".git" | "node_modules") {
            continue;
        }
        let Ok(canon) = fs::canonicalize(&path) else {
            continue;
        };
        if !canon.starts_with(canonical_root) {
            continue;
        }
        if ft.is_dir() {
            collect_markdown(&canon, canonical_root, out, max, depth + 1, budget);
        } else if ft.is_file() && canon.extension().is_some_and(|e| e.eq_ignore_ascii_case("md")) {
            out.push(canon);
        }
    }
}

fn read_limited(path: &Path) -> Result<String, String> {
    let f = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    f.take(MAX_FILE_BYTES as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn read_limited_budget(path: &Path, budget: &mut ScanBudget) -> Option<String> {
    if budget.expired() {
        return None;
    }
    let remaining = MAX_SCAN_BYTES.saturating_sub(budget.bytes_read);
    if remaining == 0 {
        return None;
    }
    let cap = remaining.min(MAX_FILE_BYTES);
    let f = fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    f.take(cap as u64).read_to_end(&mut bytes).ok()?;
    budget.bytes_read = budget.bytes_read.saturating_add(bytes.len());
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

fn normalize(s: &str) -> String {
    s.chars()
        .flat_map(|c| {
            let c = c.to_lowercase().next().unwrap_or(c);
            match c {
                'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' => vec!['a'],
                'é' | 'è' | 'ê' | 'ë' => vec!['e'],
                'í' | 'ì' | 'î' | 'ï' => vec!['i'],
                'ó' | 'ò' | 'ô' | 'õ' | 'ö' => vec!['o'],
                'ú' | 'ù' | 'û' | 'ü' => vec!['u'],
                'ç' => vec!['c'],
                'ñ' => vec!['n'],
                _ => vec![c],
            }
        })
        .collect()
}

fn frontmatter(body: &str) -> Option<&str> {
    let rest = body
        .strip_prefix("---\r\n")
        .or_else(|| body.strip_prefix("---\n"))?;
    let end = rest.find("\n---").or_else(|| rest.find("\r\n---"))?;
    Some(&rest[..end])
}

fn strip_frontmatter(body: &str) -> &str {
    let Some(rest) = body
        .strip_prefix("---\r\n")
        .or_else(|| body.strip_prefix("---\n"))
    else {
        return body;
    };
    if let Some(pos) = rest.find("\n---\r\n") {
        &rest[pos + 6..]
    } else if let Some(pos) = rest.find("\n---\n") {
        &rest[pos + 5..]
    } else if let Some(pos) = rest.find("\r\n---\r\n") {
        &rest[pos + 7..]
    } else if let Some(pos) = rest.find("\r\n---\n") {
        &rest[pos + 6..]
    } else {
        body
    }
}

fn extract_title(body: &str) -> Option<String> {
    let front = frontmatter(body)?;
    for line in front.lines() {
        let t = line.trim();
        if let Some(v) = t.strip_prefix("title:") {
            let value = v.trim().trim_matches(['\'', '"']).trim();
            if !value.is_empty() {
                return Some(value.to_owned());
            }
        }
    }
    None
}

fn extract_tags(body: &str) -> Vec<String> {
    let mut tags = Vec::new();
    if let Some(front) = frontmatter(body) {
        let mut active = false;
        for line in front.lines() {
            let t = line.trim();
            if t.starts_with("tags:") {
                active = true;
                if let Some(v) = t
                    .strip_prefix("tags:")
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                {
                    tags.extend(
                        v.trim_matches(['[', ']'])
                            .split(',')
                            .map(|x| x.trim().trim_matches(['\'', '"']).to_owned())
                            .filter(|x| !x.is_empty()),
                    );
                }
            } else if active && let Some(item) = t.strip_prefix('-') {
                let value = item.trim().trim_matches(['\'', '"']).to_owned();
                if !value.is_empty() {
                    tags.push(value);
                }
            } else if active && !t.is_empty() {
                active = false;
            }
        }
    }
    tags
}

const SECRET_PREFIXES: &[&str] = &[
    "sk-",
    "gsk_",
    "xai-",
    "ghp_",
    "gho_",
    "github_pat_",
    "aiza",
    "aq.",
    "rrt_",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "akia",
    "glpat-",
    "pk_live_",
    "sk_live_",
];

const SECRET_KV_KEYS: &[&str] = &[
    "api_key",
    "apikey",
    "api-key",
    "secret_key",
    "access_token",
    "refresh_token",
    "password",
    "senha",
    "token",
    "secret",
];

fn is_token_boundary(prev: Option<u8>) -> bool {
    prev.is_none_or(|b| !b.is_ascii_alphanumeric())
}

fn value_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while i < bytes.len()
        && !bytes[i].is_ascii_whitespace()
        && !matches!(bytes[i], b'"' | b'\'' | b',' | b';' | b')' | b']' | b'}')
    {
        i += 1;
    }
    i
}

fn luhn_valid(digits: &[u8]) -> bool {
    if !(13..=19).contains(&digits.len()) {
        return false;
    }
    let mut sum = 0u32;
    let mut double = false;
    for &d in digits.iter().rev() {
        let mut n = u32::from(d - b'0');
        if double {
            n *= 2;
            if n > 9 {
                n -= 9;
            }
        }
        sum += n;
        double = !double;
    }
    sum.is_multiple_of(10)
}

fn match_card_end(bytes: &[u8], start: usize) -> Option<usize> {
    if !bytes[start].is_ascii_digit() || start > 0 && bytes[start - 1].is_ascii_digit() {
        return None;
    }
    let mut i = start;
    let mut digits = Vec::with_capacity(19);
    let mut last_digit_end = start;
    while i < bytes.len() && digits.len() <= 19 {
        let b = bytes[i];
        if b.is_ascii_digit() {
            digits.push(b);
            i += 1;
            last_digit_end = i;
        } else if (b == b' ' || b == b'-') && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
            i += 1;
        } else {
            break;
        }
    }
    if last_digit_end < bytes.len() && bytes[last_digit_end].is_ascii_digit() {
        return None;
    }
    luhn_valid(&digits).then_some(last_digit_end)
}

fn parse_quote(bytes: &[u8], pos: usize) -> Option<(usize, u8, bool)> {
    let &b = bytes.get(pos)?;
    if matches!(b, b'"' | b'\'') {
        return Some((pos + 1, b, false));
    }
    if b == b'\\'
        && let Some(&q) = bytes.get(pos + 1)
        && matches!(q, b'"' | b'\'')
    {
        return Some((pos + 2, q, true));
    }
    None
}

fn scan_value_end(bytes: &[u8], start: usize) -> (usize, usize) {
    let Some((after_open, quote, escaped_open)) = parse_quote(bytes, start) else {
        let end = value_end(bytes, start);
        return (start, end);
    };
    let mut val_start = after_open;
    while val_start < bytes.len() && matches!(bytes[val_start], b' ' | b'\t') {
        val_start += 1;
    }
    let mut i = val_start;
    while i < bytes.len() {
        let b = bytes[i];
        if !escaped_open && b == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if escaped_open && b == b'\\' && bytes.get(i + 1) == Some(&quote) {
            return (val_start, i);
        }
        if !escaped_open && b == quote {
            return (val_start, i);
        }
        i += 1;
    }
    (val_start, bytes.len())
}

fn match_secret_span(line: &str, lower: &[u8], i: usize) -> Option<(usize, &'static str)> {
    let prev = if i == 0 { None } else { Some(lower[i - 1]) };
    if is_token_boundary(prev) {
        if let Some(after) = lower[i..].strip_prefix(b"bearer")
            && let Some(&sep) = after.first()
            && matches!(sep, b' ' | b'\t' | b':' | b'=')
        {
            let mut raw_start = i + 6;
            while raw_start < lower.len()
                && matches!(lower[raw_start], b' ' | b'\t' | b':' | b'=')
            {
                raw_start += 1;
            }
            let (val_start, val_end) = scan_value_end(lower, raw_start);
            if val_end > val_start && &line[val_start..val_end] != "[REDACTED]" {
                return Some((val_end, "Bearer [REDACTED]"));
            }
        }
        for key in SECRET_KV_KEYS {
            if lower[i..].starts_with(key.as_bytes()) {
                let mut pos = i + key.len();
                if let Some((next, _, _)) = parse_quote(lower, pos) {
                    pos = next;
                }
                while pos < lower.len() && matches!(lower[pos], b' ' | b'\t') {
                    pos += 1;
                }
                if pos < lower.len() && matches!(lower[pos], b':' | b'=') {
                    pos += 1;
                    while pos < lower.len() && matches!(lower[pos], b' ' | b'\t') {
                        pos += 1;
                    }
                    let (val_start, end) = scan_value_end(lower, pos);
                    if end > val_start && &line[val_start..end] != "[REDACTED]" {
                        return Some((end, "[REDACTED]"));
                    }
                }
            }
        }
        for prefix in SECRET_PREFIXES {
            if lower[i..].starts_with(prefix.as_bytes()) {
                let mut end = value_end(lower, i);
                if end > i + prefix.len() {
                    if let Some(dot) = line[i..end].rfind('.')
                        && line[i + dot..end].eq_ignore_ascii_case(".md")
                    {
                        end = i + dot;
                    }
                    return Some((end, "[REDACTED]"));
                }
            }
        }
    }
    if let Some(end) = match_card_end(lower, i) {
        return Some((end, "[REDACTED]"));
    }
    None
}

fn scrub_line(line: &str) -> (String, bool) {
    let lower_str = line.to_ascii_lowercase();
    let lower = lower_str.as_bytes();
    let mut out = String::with_capacity(line.len());
    let mut found = false;
    let mut i = 0;
    while i < line.len() {
        if let Some((end, replacement)) = match_secret_span(line, lower, i) {
            out.push_str(replacement);
            found = true;
            i = end;
            continue;
        }
        let ch = line[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    (out, found)
}

fn contains_secret(s: &str) -> bool {
    s.split('\n').any(|line| scrub_line(line).1)
}

fn scrub_secrets(s: &str) -> String {
    s.split('\n')
        .map(|line| scrub_line(line).0)
        .collect::<Vec<_>>()
        .join("\n")
}

fn slug(s: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in normalize(s).chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    let out = out.trim_matches('-');
    if out.is_empty() {
        "nota".into()
    } else {
        out.chars().take(72).collect()
    }
}

fn yaml_quote(s: &str) -> String {
    format!(
        "\"{}\"",
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', " ")
    )
}

fn truncate(s: &str, max: usize) -> String {
    let mut chars = s.chars();
    let result: String = chars.by_ref().take(max).collect();
    if chars.next().is_some() {
        format!("{result}…")
    } else {
        result
    }
}

fn now_string() -> String {
    format!(
        "{}",
        std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ensure_remember_recall_and_secret_scrubbing() {
        let dir = std::env::temp_dir().join(format!("lowfly-vault-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Perfil.md"), "keep me").unwrap();
        ensure_vault(&dir).unwrap();
        assert_eq!(fs::read_to_string(dir.join("Perfil.md")).unwrap(), "keep me");

        let saved = remember_at(
            &dir,
            "Reunião amanhã".into(),
            "Projeto importante para amanhã.".into(),
            Some(vec!["trabalho".into()]),
            None,
        )
        .unwrap();
        assert_eq!(saved.relative_path, "Notas/reuniao-amanha.md");

        let duplicate = remember_at(
            &dir,
            "Reunião amanhã".into(),
            "Segunda versão exclusiva.".into(),
            None,
            None,
        )
        .unwrap();
        assert_eq!(duplicate.relative_path, "Notas/reuniao-amanha-2.md");

        let hits = recall_dir(&dir, "reuniao", Some(4)).unwrap();
        assert_eq!(hits.len(), 2);
        assert!(hits.iter().any(|h| h.tags == vec!["trabalho"]));

        let traversal = remember_at(&dir, "../../fora".into(), "conteúdo".into(), None, None).unwrap();
        assert_eq!(traversal.relative_path, "Notas/fora.md");
        assert!(!dir.parent().unwrap().join("fora.md").exists());

        assert!(remember_at(&dir, "segredo".into(), "Bearer abc123".into(), None, None).is_err());
        assert!(remember_at(&dir, "segredo".into(), "Bearer \"abc123\"".into(), None, None).is_err());
        assert!(remember_at(&dir, "segredo".into(), "\"api_key\": \"secret\"".into(), None, None).is_err());
        assert!(remember_at(&dir, "segredo".into(), "password: \"secret\"".into(), None, None).is_err());
        assert!(remember_at(&dir, "segredo".into(), "token='xyz'".into(), None, None).is_err());
        assert!(remember_at(&dir, "segredo".into(), "senha : minha123".into(), None, None).is_err());
        assert!(remember_at(&dir, "segredo".into(), "token: xyz987".into(), None, None).is_err());
        assert!(remember_at(&dir, "segredo".into(), "secret: s3cr3t".into(), None, None).is_err());
        assert!(remember_at(&dir, "cartao".into(), "4111 1111 1111 1111".into(), None, None).is_err());
        assert!(remember_at(&dir, "ok".into(), "task-list e data 2026-12-27".into(), None, None).is_ok());

        assert!(scrub_secrets("token Bearer abc123").contains("Bearer [REDACTED]"));
        assert!(!scrub_secrets("Bearer \"abc123\"").contains("abc123"));
        assert!(scrub_secrets("Bearer \"abc123\"").contains("Bearer [REDACTED]"));
        assert!(!scrub_secrets("\"api_key\": \"supersecret\"").contains("supersecret"));
        assert!(!scrub_secrets("password: \"secretvalue\"").contains("secretvalue"));
        assert!(!scrub_secrets("token='xyz987'").contains("xyz987"));
        assert!(!contains_secret("password: \"\" next"));
        assert!(!contains_secret("password: \"   \" next"));
        assert!(!contains_secret("Bearer \"\" next"));
        assert!(contains_secret(r#"\"api_key\": \"secret123\""#));
        assert!(!scrub_secrets(r#"\"api_key\": \"secret123\""#).contains("secret123"));
        assert!(!scrub_secrets(r#"{"api_key": "\"secret123\""}"#).contains("secret123"));
        assert!(!scrub_secrets(r#"password: \"secret123\""#).contains("secret123"));
        assert!(!scrub_secrets(r#"Bearer \"abc123\""#).contains("abc123"));
        assert!(!scrub_secrets("{\"api_key\": \"abc\\\"def\"}").contains("def"));
        assert!(contains_secret("password: \" secret123\""));
        assert!(!scrub_secrets("password: \" secret123\"").contains("secret123"));
        assert!(!scrub_secrets("Bearer \" abc123\"").contains("abc123"));
        assert!(!scrub_secrets("password: \"my secret phrase\"").contains("phrase"));
        assert!(!scrub_secrets("api_key=supersecret").contains("supersecret"));
        assert!(!scrub_secrets("senha : minha123").contains("minha123"));
        assert!(!scrub_secrets("password: secretvalue").contains("secretvalue"));
        assert!(!scrub_secrets("token: tok123456").contains("tok123456"));
        assert!(!scrub_secrets("secret: sec999").contains("sec999"));
        assert!(!scrub_secrets("4242-4242-4242-4242").contains("4242"));
        assert!(!scrub_secrets("Notas/sk-abc123.md").contains("abc123"));
        assert!(slug("../../segredo").chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
        assert!(normalize_relative_input("foo:bar.md").is_err());
        assert!(normalize_relative_input("Notas/foo:stream.md").is_err());

        let note = read_note_at(&dir, "Notas/reuniao-amanha.md", &["Notas/reuniao-amanha.md".into()]).unwrap();
        assert!(note.pinned);
        assert_eq!(note.title, "Reunião amanhã");

        let summary = summary_at(&dir, &["Notas/reuniao-amanha.md".into()]).unwrap();
        assert!(summary.text.contains("Nota fixada (Reunião amanhã)"));

        let updated = update_at(
            &dir,
            "Notas/reuniao-amanha.md",
            "Reunião atualizada".into(),
            "Conteúdo atualizado.".into(),
            None,
        )
        .unwrap();
        assert_eq!(updated.title, "Reunião atualizada");
        let after = read_note_at(&dir, "Notas/reuniao-amanha.md", &[]).unwrap();
        assert_eq!(after.tags, vec!["trabalho"]);
        assert!(update_at(&dir, "../escape.md", "x".into(), "y".into(), None).is_err());

        delete_at(&dir, "Notas/reuniao-amanha-2.md").unwrap();
        assert!(!dir.join("Notas/reuniao-amanha-2.md").exists());

        assert!(is_broad_folder(Path::new("C:\\"), false));
        assert!(!is_broad_folder(Path::new("C:\\"), true));
        assert!(is_broad_folder(Path::new(r"C:\Windows"), false));
        assert!(is_broad_folder(Path::new(r"C:\Program Files"), false));
        assert!(is_broad_folder(Path::new(r"C:\Program Files (x86)"), false));
        assert!(is_broad_folder(Path::new(r"C:\ProgramData"), false));
        assert!(is_broad_folder(Path::new(r"C:\Users"), false));
        if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            assert!(is_broad_folder(Path::new(&appdata), false));
        }
        if let Some(local_appdata) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            assert!(is_broad_folder(Path::new(&local_appdata), false));
        }
        let _ = fs::remove_dir_all(dir);
    }
}
