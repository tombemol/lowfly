//! Where LowFly keeps its files, and the atomic write they all use.
use std::{fs, io, path::{Path, PathBuf}};

/// %APPDATA%\LowFly, or LOWFLY_DATA_DIR when set (end-to-end tests).
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("LOWFLY_DATA_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("LowFly")
}

pub fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, text)?;
    fs::rename(&tmp, path)
}

/// Keeps a broken file next to the new one instead of losing it.
pub fn set_aside(path: &Path) {
    let _ = fs::rename(path, path.with_extension("json.broken"));
}
