//! Resolve a literal application and let the Windows shell report launch status.
//! The optional PowerShell helper only enumerates registered Start entries.
use std::{
    env,
    ffi::{OsStr, OsString, c_void},
    io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    process::Stdio,
    ptr::{null, null_mut},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use tokio::{process::Command, sync::OnceCell};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use super::{
    DesktopError, backend,
    win32_plan::{
        AppAlias, AppTarget, StartApp, app_alias, app_target, executable, start_app, start_path,
    },
};

pub(super) struct Launcher {
    search: Vec<PathBuf>,
    powershell: Option<PathBuf>,
    apps: OnceCell<Vec<StartApp>>,
}

enum Destination {
    File(PathBuf),
    Start(String),
}

impl Launcher {
    pub(super) fn discover() -> Self {
        let search = env::split_paths(&env::var_os("PATH").unwrap_or_default()).collect();
        let mut buffer = [0; 260];
        let len = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
        let powershell = (0 < len && len < buffer.len())
            .then(|| {
                PathBuf::from(OsString::from_wide(&buffer[..len]))
                    .join(r"WindowsPowerShell\v1.0\powershell.exe")
            })
            .filter(|path| path.is_file());
        Self {
            search,
            powershell,
            apps: OnceCell::new(),
        }
    }

    pub(super) async fn launch(&self, target: &str) -> Result<(), DesktopError> {
        let missing =
            || DesktopError::Unavailable(format!("Cannot resolve application {target:?}"));
        let destination = match app_target(target)? {
            AppTarget::Executable(path) => {
                if !Path::new(path).is_file() {
                    return Err(missing());
                }
                Destination::File(path.into())
            }
            AppTarget::Name(name) => {
                if let Some(path) = executable(name, &self.search, app_path) {
                    Destination::File(path)
                } else if let Some(alias) = app_alias(name)
                    && let Some(path) = alias_executable(alias, &self.search)
                {
                    Destination::File(path)
                } else if let Some(alias) = app_alias(name)
                    && let Some(path) = start_menu_shortcut(alias)
                {
                    Destination::File(path)
                } else {
                    let alias = app_alias(name);
                    let (apps, lookup_error) = match self.powershell.as_deref() {
                        Some(helper) => {
                            match self.apps.get_or_try_init(|| start_apps(helper)).await {
                                Ok(apps) => (Some(apps), None),
                                Err(error) => (None, Some(error)),
                            }
                        }
                        None => (None, None),
                    };

                    if let Some(apps) = apps
                        && let Some(id) = start_app(name, apps)
                    {
                        Destination::Start(start_path(id))
                    } else if let Some(id) = alias.and_then(|alias| {
                        alias
                            .start_apps
                            .iter()
                            .find_map(|candidate| start_app(candidate, apps?))
                    }) {
                        Destination::Start(start_path(id))
                    } else if let Some(error) = lookup_error {
                        return Err(error);
                    } else {
                        return Err(missing());
                    }
                }
            }
        };
        // Shell extensions and DDE can block. Do not leave a queued launch
        // behind if the controller cancelled while waiting for a worker.
        struct CancelOnDrop(Arc<AtomicBool>);
        impl Drop for CancelOnDrop {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        let _guard = CancelOnDrop(cancelled.clone());
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::task::spawn_blocking(move || {
            if !tx.is_closed() && !cancelled.load(Ordering::Acquire) {
                let _ = tx.send(shell_execute(destination, &cancelled));
            }
        });
        rx.await
            .map_err(|error| DesktopError::Backend(error.to_string()))?
            .map_err(backend)
    }
}

fn local_program(alias: &AppAlias, local_app_data: &Path) -> Option<PathBuf> {
    alias.local_programs.iter().find_map(|relative| {
        let path = local_app_data.join("Programs").join(relative);
        path.is_file().then_some(path)
    })
}

fn alias_executable(alias: &AppAlias, search: &[PathBuf]) -> Option<PathBuf> {
    if let Some(path) = alias_registry_install(alias) {
        return Some(path);
    }
    if let Some(local_app_data) = env::var_os("LOCALAPPDATA").map(PathBuf::from)
        && let Some(path) = local_program(alias, &local_app_data)
    {
        return Some(path);
    }
    alias
        .executables
        .iter()
        .find_map(|name| executable(name, search, app_path))
}

fn alias_registry_install(alias: &AppAlias) -> Option<PathBuf> {
    alias.registry_install_keys.iter().find_map(|key| {
        ["InstallPath", "SteamPath"].into_iter().find_map(|value| {
            let install = PathBuf::from(registry_string(key, value)?);
            let executable = if install.is_dir() {
                install.join("steam.exe")
            } else {
                install
            };
            executable.is_file().then_some(executable)
        })
    })
}

fn start_menu_shortcut(alias: &AppAlias) -> Option<PathBuf> {
    let names = alias
        .start_apps
        .iter()
        .map(|name| name.to_lowercase())
        .collect::<Vec<_>>();
    let mut roots = Vec::new();
    if let Some(app_data) = env::var_os("APPDATA") {
        roots.push(PathBuf::from(app_data).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Some(program_data) = env::var_os("PROGRAMDATA") {
        roots.push(PathBuf::from(program_data).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    roots
        .iter()
        .find_map(|root| start_menu_shortcut_in(root, &names, 4))
}

fn start_menu_shortcut_in(root: &Path, names: &[String], depth: u8) -> Option<PathBuf> {
    for entry in std::fs::read_dir(root).ok()?.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_file()
            && path
                .extension()
                .and_then(OsStr::to_str)
                .is_some_and(|extension| extension.eq_ignore_ascii_case("lnk"))
            && path
                .file_stem()
                .and_then(OsStr::to_str)
                .is_some_and(|stem| names.iter().any(|name| name == &stem.to_lowercase()))
        {
            return Some(path);
        }
        if kind.is_dir()
            && depth > 0
            && let Some(shortcut) = start_menu_shortcut_in(&path, names, depth - 1)
        {
            return Some(shortcut);
        }
    }
    None
}

async fn start_apps(powershell: &Path) -> Result<Vec<StartApp>, DesktopError> {
    const LIST: &str = r#"$ErrorActionPreference='Stop'
[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false)
ConvertTo-Json -Compress -InputObject @(Get-StartApps | Select-Object Name,AppID)"#;
    let output = Command::new(powershell)
        .env_remove("PSModulePath")
        .args(["-NoProfile", "-NonInteractive", "-Command", LIST])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(backend)?;
    if !output.status.success() {
        return Err(DesktopError::Backend(format!(
            "Get-StartApps: {}",
            output.status
        )));
    }
    serde_json::from_slice(&output.stdout)
        .map_err(|err| DesktopError::Backend(format!("Get-StartApps: {err}")))
}

fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().chain([0]).collect()
}

fn app_path(exe: &str) -> Option<PathBuf> {
    let key = format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{exe}");
    let raw = registry_string(&key, "")?;
    if let Ok(AppTarget::Executable(path)) = app_target(raw.trim_end_matches('\0'))
        && Path::new(path).is_file()
    {
        return Some(path.into());
    }
    None
}

fn registry_string(key_name: &str, value_name: &str) -> Option<String> {
    const HKCU: isize = -2147483647;
    const HKLM: isize = -2147483646;
    // RegGetValue expands REG_EXPAND_SZ unless RRF_NOEXPAND is set.
    const STRINGS: u32 = 0x02 | 0x04;
    let key = wide(key_name);
    let value_name = (!value_name.is_empty()).then(|| wide(value_name));
    let value_ptr = value_name.as_ref().map_or(null(), |value| value.as_ptr());
    let mut value = vec![0u16; 32768];
    for hive in [HKCU, HKLM] {
        let mut bytes = (value.len() * size_of::<u16>()) as u32;
        let result = unsafe {
            RegGetValueW(
                hive as *mut _,
                key.as_ptr(),
                value_ptr,
                STRINGS,
                null_mut(),
                value.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        if result == 0 && bytes >= size_of::<u16>() as u32 {
            let units = &value[..(bytes as usize / size_of::<u16>()).min(value.len())];
            if let Ok(raw) = String::from_utf16(units) {
                return Some(raw.trim_end_matches('\0').to_owned());
            }
        }
    }
    None
}

fn shell_execute(destination: Destination, cancelled: &AtomicBool) -> io::Result<()> {
    const COINIT_APARTMENTTHREADED: u32 = 2;
    const SEE_MASK_NOASYNC: u32 = 0x100;
    const SEE_MASK_FLAG_NO_UI: u32 = 0x400;
    const SEE_MASK_INVOKEIDLIST: u32 = 0x0c;
    let result = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED) };
    if result < 0 {
        return Err(io::Error::other(format!("CoInitializeEx: {result:#x}")));
    }
    let mut info = ShellExecuteInfo {
        size: size_of::<ShellExecuteInfo>() as u32,
        mask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        show: SW_SHOWNORMAL,
        ..Default::default()
    };
    let name = match destination {
        Destination::File(path) => {
            let name = wide(path);
            info.file = name.as_ptr();
            name
        }
        Destination::Start(id) => {
            let name = wide(id);
            info.mask |= SEE_MASK_INVOKEIDLIST;
            let mut item = null_mut();
            let result =
                unsafe { SHParseDisplayName(name.as_ptr(), null_mut(), &mut item, 0, null_mut()) };
            if result < 0 || item.is_null() {
                unsafe { CoUninitialize() };
                return Err(io::Error::other(format!("SHParseDisplayName: {result:#x}")));
            }
            info.item = item;
            name
        }
    };
    if cancelled.load(Ordering::Acquire) {
        unsafe {
            CoTaskMemFree(info.item);
            CoUninitialize();
        }
        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
    }
    // Do not request a process handle. A successful activation can reuse a
    // running process. The API's BOOL is authoritative even in that case.
    let ok = unsafe { ShellExecuteExW(&mut info) };
    let error = (ok == 0).then(io::Error::last_os_error);
    drop(name);
    unsafe {
        CoTaskMemFree(info.item);
        CoUninitialize();
    }
    error.map_or(Ok(()), Err)
}

// shellapi.h SHELLEXECUTEINFOW. The shell and registry bindings are not
// part of this crate's windows-sys feature set.
#[repr(C)]
#[cfg_attr(target_arch = "x86", repr(packed(1)))]
#[derive(Default)]
struct ShellExecuteInfo {
    size: u32,
    mask: u32,
    owner: *mut c_void,
    verb: *const u16,
    file: *const u16,
    parameters: *const u16,
    directory: *const u16,
    show: i32,
    instance: *mut c_void,
    item: *mut c_void,
    class: *const u16,
    class_key: *mut c_void,
    hot_key: u32,
    icon: *mut c_void,
    process: *mut c_void,
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn ShellExecuteExW(info: *mut ShellExecuteInfo) -> i32;
    fn SHParseDisplayName(
        name: *const u16,
        context: *mut c_void,
        item: *mut *mut c_void,
        mask: u32,
        attrs: *mut u32,
    ) -> i32;
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *const c_void, flags: u32) -> i32;
    fn CoUninitialize();
    fn CoTaskMemFree(ptr: *mut c_void);
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegGetValueW(
        hive: *mut c_void,
        key: *const u16,
        value: *const u16,
        flags: u32,
        kind: *mut u32,
        data: *mut c_void,
        bytes: *mut u32,
    ) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetSystemDirectoryW(buffer: *mut u16, capacity: u32) -> u32;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::win32_plan::app_alias;

    #[test]
    fn shell_reports_failed_activation_for_a_missing_executable() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("Missing Application.exe");
        let error = shell_execute(Destination::File(missing), &AtomicBool::new(false)).unwrap_err();
        assert!(error.raw_os_error().is_some(), "{error}");
    }

    #[test]
    fn opera_alias_checks_local_programs_install_paths() {
        let local_app_data = tempfile::tempdir().unwrap();
        let alias = app_alias("Opera GX").unwrap();
        let installed = local_app_data
            .path()
            .join("Programs")
            .join(r"Opera GX\opera.exe");
        std::fs::create_dir_all(installed.parent().unwrap()).unwrap();
        std::fs::write(&installed, []).unwrap();

        assert_eq!(local_program(alias, local_app_data.path()), Some(installed));
    }

    #[test]
    fn start_menu_shortcut_scan_finds_nested_case_insensitive_aliases() {
        let start_menu = tempfile::tempdir().unwrap();
        let folder = start_menu.path().join("Valve");
        std::fs::create_dir_all(&folder).unwrap();
        let shortcut = folder.join("STEAM.LNK");
        std::fs::write(&shortcut, []).unwrap();
        assert_eq!(
            start_menu_shortcut_in(start_menu.path(), &["steam".into()], 4),
            Some(shortcut)
        );
    }
}
