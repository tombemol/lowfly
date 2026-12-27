//! Windows input and app selection rules, independent of the calling thread's DPI and layout.
use std::path::PathBuf;

use super::{DesktopError, Rect};

pub fn pill_hit(region: Option<Rect>, x: i32, y: i32) -> bool {
    region.is_some_and(|r| r.contains(x, y))
}

/// Upload only the intersections. The compositor takes a single bounding box.
pub fn dirty_union(
    width: u32,
    height: u32,
    damage: &[Rect],
    mut upload: impl FnMut(Rect),
) -> Option<Rect> {
    let (mut left, mut top, mut right, mut bottom) = (width, height, 0, 0);
    for r in damage {
        let x = r.x.max(0) as u32;
        let y = r.y.max(0) as u32;
        let end_x = (r.x.saturating_add_unsigned(r.width).max(0) as u32).min(width);
        let end_y = (r.y.saturating_add_unsigned(r.height).max(0) as u32).min(height);
        if x >= end_x || y >= end_y {
            continue;
        }
        upload(Rect {
            x: x as i32,
            y: y as i32,
            width: end_x - x,
            height: end_y - y,
        });
        left = left.min(x);
        top = top.min(y);
        right = right.max(end_x);
        bottom = bottom.max(end_y);
    }
    (right > left).then(|| Rect {
        x: left as i32,
        y: top as i32,
        width: right - left,
        height: bottom - top,
    })
}

/// Convert a clipped rectangle between equal-size premultiplied surfaces.
pub fn copy_bgra(dst: &mut [u8], src: &[u8], width: u32, r: Rect) {
    let dst = dst.as_chunks_mut::<4>().0;
    let src = src.as_chunks::<4>().0;
    for y in r.y as usize..r.y as usize + r.height as usize {
        let start = y * width as usize + r.x as usize;
        let row = start..start + r.width as usize;
        for (out, &[red, green, blue, alpha]) in dst[row.clone()].iter_mut().zip(&src[row]) {
            *out = [blue, green, red, alpha];
        }
    }
}

#[cfg(any(target_os = "windows", test))]
pub(super) fn edit_style_editable(style: i32, last_error: u32) -> Option<bool> {
    const ES_READONLY: i32 = 0x0800;
    (style != 0 || last_error == 0).then_some(style & ES_READONLY == 0)
}

#[cfg(any(target_os = "windows", test))]
pub(super) mod overlay_presses {
    use std::collections::VecDeque;
    use tokio::time::Instant;

    pub struct OverlayPress {
        pub window: usize,
        pub time: u32,
        pub x: i32,
        pub y: i32,
        pub at: Instant,
    }

    pub fn record(queue: &mut VecDeque<OverlayPress>, press: OverlayPress) {
        if queue.len() == 16 {
            queue.pop_front();
        }
        queue.push_back(press);
    }

    pub fn take(
        queue: &mut VecDeque<OverlayPress>,
        window: usize,
        time: u32,
        x: i32,
        y: i32,
    ) -> Option<Instant> {
        let index = queue
            .iter()
            .position(|p| (p.window, p.time, p.x, p.y) == (window, time, x, y))?;
        queue.remove(index).map(|p| p.at)
    }
}

/// Preserve layout-specific strokes until their individual key-ups succeed.
#[derive(Default)]
pub struct Keys<T>(Vec<(String, Vec<T>)>);

impl<T: Copy> Keys<T> {
    pub fn held(&self, key: &str) -> bool {
        self.0.iter().any(|(name, _)| name == key)
    }

    pub fn strokes(&self) -> impl Iterator<Item = &T> {
        self.0.iter().flat_map(|(_, strokes)| strokes)
    }

    pub fn take(&mut self, key: &str) -> Option<Vec<T>> {
        self.0
            .iter()
            .position(|(name, _)| name == key)
            .map(|index| self.0.remove(index).1)
    }

    pub fn record(&mut self, key: &str, strokes: Vec<T>) {
        if !strokes.is_empty() {
            self.0.push((key.to_owned(), strokes));
        }
    }

    pub fn press<E>(
        &mut self,
        key: &str,
        strokes: impl IntoIterator<Item = T>,
        mut send: impl FnMut(T, bool) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut held = Vec::new();
        for stroke in strokes {
            if let Err(error) = send(stroke, true) {
                let _ = Self::unwind(&mut held, |s| send(s, false));
                if !held.is_empty() {
                    self.0.push((key.to_owned(), held));
                }
                return Err(error);
            }
            held.push(stroke);
        }
        if !held.is_empty() {
            self.0.push((key.to_owned(), held));
        }
        Ok(())
    }

    pub fn release<E>(&mut self, key: &str, up: impl FnMut(T) -> Result<(), E>) -> Result<(), E> {
        if let Some(index) = self.0.iter().position(|(name, _)| name == key) {
            Self::unwind(&mut self.0[index].1, up)?;
            self.0.remove(index);
        }
        Ok(())
    }

    fn unwind<E>(held: &mut Vec<T>, mut up: impl FnMut(T) -> Result<(), E>) -> Result<(), E> {
        let mut result = Ok(());
        for index in (0..held.len()).rev() {
            match up(held[index]) {
                Ok(()) => {
                    held.remove(index);
                }
                Err(error) => result = Err(error),
            }
        }
        result
    }
}

/// Aim at the center of an addressable physical pixel in SendInput's 16-bit axis.
/// The virtual desktop can start to the left of or above the primary display.
pub fn absolute(pixel: i32, origin: i32, extent: u32) -> Result<i32, DesktopError> {
    let offset = i64::from(pixel) - i64::from(origin);
    if !(0..i64::from(extent)).contains(&offset) || extent > 65536 {
        return Err(DesktopError::InvalidInput(format!(
            "Screen coordinate {pixel}"
        )));
    }
    let offset = offset as u64;
    let extent = u64::from(extent);
    let first = (offset << 16).div_ceil(extent);
    let center = ((2 * offset + 1) << 15) / extent;
    Ok(center.max(first) as i32)
}

// WinUser.h defines VK_PRIOR through VK_DOWN consecutively, followed by
// VK_INSERT / VK_DELETE in a separate range. Some layouts omit the E0 prefix
// for these keys, leaving a scan code shared with the numeric keypad.
pub fn is_extended_key(vk: u16, scan: u32) -> bool {
    matches!(vk, 0x21..=0x28 | 0x2d | 0x2e | 0xa5) || scan >> 8 == 0xe0
}

/// Decode the modifier byte of VkKeyScan[Ex]W. AltGr is reported as Ctrl+Alt.
/// Skip modifiers already pressed by the surrounding chord or the user.
pub fn symbol_keys(code: i16, held: impl Fn(u16) -> bool) -> Option<Vec<u16>> {
    const SHIFT: u16 = 0x10;
    const CTRL: u16 = 0x11;
    const ALT: u16 = 0x12;
    const RIGHT_ALT: u16 = 0xa5;
    let [vk, modifiers] = code.to_le_bytes();
    if modifiers & !7 != 0 || vk == 0 || vk == 0xff {
        return None;
    }
    let mut keys = Vec::with_capacity(4);
    if modifiers & 2 != 0 && !held(CTRL) {
        keys.push(CTRL);
    }
    if modifiers & 4 != 0 && !held(ALT) && !held(RIGHT_ALT) {
        keys.push(if modifiers & 2 != 0 { RIGHT_ALT } else { ALT });
    }
    if modifiers & 1 != 0 && !held(SHIFT) {
        keys.push(SHIFT);
    }
    keys.push(u16::from(vk));
    Some(keys)
}

/// A single installed application or a local executable, never a command line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppTarget<'a> {
    Name(&'a str),
    Executable(&'a str),
}

pub fn app_target(input: &str) -> Result<AppTarget<'_>, DesktopError> {
    let invalid = || DesktopError::InvalidInput("Expected an application name or .exe path".into());
    let text = input.trim();
    let value = text
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(text);
    if value.trim().is_empty()
        || value.trim_start().starts_with('-')
        || value.contains("--")
        || input.contains(char::is_control)
        || value.contains(['"', '*', '?', '|', '<', '>'])
    {
        return Err(invalid());
    }
    // Get-StartApps can return a known-folder GUID plus a relative suffix.
    // This is an opaque registered ID, never a path to search on disk.
    if let Some((folder, suffix)) = value.split_once('\\')
        && folder.starts_with('{')
        && uuid::Uuid::try_parse(folder).is_ok()
        && !suffix.contains(['/', ':'])
        && suffix
            .split('\\')
            .all(|part| !matches!(part, "" | "." | ".."))
    {
        return Ok(AppTarget::Name(value));
    }
    if value.contains(['/', '\\', ':']) {
        let bytes = value.as_bytes();
        if !bytes[0].is_ascii_alphabetic()
            || bytes.get(1) != Some(&b':')
            || !matches!(bytes.get(2), Some(b'/' | b'\\'))
            || value[2..].contains(':')
            || !value.to_ascii_lowercase().ends_with(".exe")
            || value.split(['/', '\\']).any(|s| s == "..")
        {
            return Err(invalid());
        }
        Ok(AppTarget::Executable(value))
    } else {
        Ok(AppTarget::Name(value))
    }
}

/// Search an explicit PATH snapshot before consulting App Paths. Relative and
/// empty PATH entries must not introduce a working-directory search.
pub fn executable(
    name: &str,
    search: &[PathBuf],
    registered: impl FnOnce(&str) -> Option<PathBuf>,
) -> Option<PathBuf> {
    if name.contains('\\') {
        return None;
    }
    let exe = if name.to_ascii_lowercase().ends_with(".exe") {
        name.to_owned()
    } else {
        format!("{name}.exe")
    };
    search
        .iter()
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(&exe))
        .find(|path| path.is_file())
        .or_else(|| registered(&exe))
}

#[derive(Debug, serde::Deserialize)]
pub struct StartApp {
    #[serde(rename = "Name")]
    pub name: String,
    #[serde(rename = "AppID")]
    pub id: String,
}

pub fn start_path(id: &str) -> String {
    format!(r"shell:AppsFolder\{id}")
}

/// Fold common Latin diacritics to stable lowercase search keys.
///
/// This intentionally avoids locale-dependent rules and external Unicode
/// normalization dependencies. Combining marks are discarded so decomposed
/// spellings compare the same way as precomposed Portuguese names.
pub fn fold_ascii_ptbr(value: &str) -> String {
    let mut folded = String::with_capacity(value.len());
    for ch in value.chars() {
        for lower in ch.to_lowercase() {
            if matches!(
                lower as u32,
                0x0300..=0x036f | 0x1ab0..=0x1aff | 0x1dc0..=0x1dff | 0x20d0..=0x20ff | 0xfe20..=0xfe2f
            ) {
                continue;
            }
            match lower {
                'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' | 'ǎ' | 'ǟ' | 'ǡ' | 'ǻ'
                | 'ȁ' | 'ȃ' | 'ȧ' | 'ạ' | 'ả' | 'ấ' | 'ầ' | 'ẩ' | 'ẫ' | 'ậ' | 'ắ' | 'ằ' | 'ẳ'
                | 'ẵ' | 'ặ' => folded.push('a'),
                'æ' => folded.push_str("ae"),
                'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => folded.push('c'),
                'ď' | 'đ' | 'ð' => folded.push('d'),
                'é' | 'è' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' | 'ȅ' | 'ȇ' | 'ẹ' | 'ẻ'
                | 'ẽ' | 'ế' | 'ề' | 'ể' | 'ễ' | 'ệ' => folded.push('e'),
                'ĝ' | 'ğ' | 'ġ' | 'ģ' | 'ǧ' | 'ǵ' => folded.push('g'),
                'ĥ' | 'ħ' => folded.push('h'),
                'í' | 'ì' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' | 'ǐ' | 'ȉ' | 'ȋ' | 'ị'
                | 'ỉ' => folded.push('i'),
                'ĵ' => folded.push('j'),
                'ķ' => folded.push('k'),
                'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => folded.push('l'),
                'ñ' | 'ń' | 'ņ' | 'ň' | 'ŉ' | 'ŋ' => folded.push('n'),
                'ó' | 'ò' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' | 'ǒ' | 'ǫ' | 'ǭ' | 'ǿ'
                | 'ȍ' | 'ȏ' | 'ọ' | 'ỏ' | 'ố' | 'ồ' | 'ổ' | 'ỗ' | 'ộ' | 'ớ' | 'ờ' | 'ở' | 'ỡ'
                | 'ợ' => folded.push('o'),
                'ŕ' | 'ŗ' | 'ř' => folded.push('r'),
                'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => folded.push('s'),
                'ß' => folded.push_str("ss"),
                'ţ' | 'ť' | 'ŧ' | 'ț' | 'þ' => folded.push('t'),
                'ú' | 'ù' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' | 'ǔ' | 'ǖ' | 'ǘ'
                | 'ǚ' | 'ǜ' | 'ȕ' | 'ȗ' | 'ụ' | 'ủ' | 'ứ' | 'ừ' | 'ử' | 'ữ' | 'ự' => {
                    folded.push('u')
                }
                'ŵ' => folded.push('w'),
                'ý' | 'ÿ' | 'ŷ' => folded.push('y'),
                'ź' | 'ż' | 'ž' => folded.push('z'),
                'œ' => folded.push_str("oe"),
                other => folded.push(other),
            }
        }
    }
    folded
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppAlias {
    /// Executable basenames, without `.exe`; candidates remain literal names.
    pub executables: &'static [&'static str],
    /// Registered Start Menu display names to try in order.
    pub start_apps: &'static [&'static str],
    /// Relative paths below `%LOCALAPPDATA%\Programs` to try in order.
    pub local_programs: &'static [&'static str],
    /// Registry install locations to try before enumerating Start Apps.
    pub registry_install_keys: &'static [&'static str],
}

const OPERA: AppAlias = AppAlias {
    executables: &["opera"],
    start_apps: &["Opera Browser", "Opera GX"],
    local_programs: &[r"Opera\opera.exe", r"Opera GX\opera.exe"],
    registry_install_keys: &[],
};
const OPERA_BROWSER: AppAlias = AppAlias {
    executables: &["opera"],
    start_apps: &["Opera Browser", "Opera"],
    local_programs: &[r"Opera\opera.exe"],
    registry_install_keys: &[],
};
const OPERA_GX: AppAlias = AppAlias {
    executables: &["opera gx"],
    start_apps: &["Opera GX"],
    local_programs: &[r"Opera GX\opera.exe"],
    registry_install_keys: &[],
};
const CHROME: AppAlias = AppAlias {
    executables: &["chrome"],
    start_apps: &["Google Chrome"],
    local_programs: &[],
    registry_install_keys: &[],
};
const EDGE: AppAlias = AppAlias {
    executables: &["msedge"],
    start_apps: &["Microsoft Edge"],
    local_programs: &[],
    registry_install_keys: &[],
};
const EXPLORER: AppAlias = AppAlias {
    executables: &["explorer"],
    start_apps: &["File Explorer", "Explorador de Arquivos"],
    local_programs: &[],
    registry_install_keys: &[],
};
const NOTEPAD: AppAlias = AppAlias {
    executables: &["notepad"],
    start_apps: &["Notepad", "Bloco de Notas"],
    local_programs: &[],
    registry_install_keys: &[],
};
const CALCULATOR: AppAlias = AppAlias {
    executables: &["calc"],
    start_apps: &["Calculator", "Calculadora"],
    local_programs: &[],
    registry_install_keys: &[],
};
const TASK_MANAGER: AppAlias = AppAlias {
    executables: &["taskmgr"],
    start_apps: &["Task Manager", "Gerenciador de Tarefas"],
    local_programs: &[],
    registry_install_keys: &[],
};
const CONTROL_PANEL: AppAlias = AppAlias {
    executables: &["control"],
    start_apps: &["Control Panel", "Painel de Controle"],
    local_programs: &[],
    registry_install_keys: &[],
};
const COMMAND_PROMPT: AppAlias = AppAlias {
    executables: &["cmd"],
    start_apps: &["Command Prompt", "Prompt de Comando"],
    local_programs: &[],
    registry_install_keys: &[],
};
const POWERSHELL: AppAlias = AppAlias {
    executables: &["powershell"],
    start_apps: &["Windows PowerShell", "PowerShell"],
    local_programs: &[],
    registry_install_keys: &[],
};
const TERMINAL: AppAlias = AppAlias {
    executables: &["wt"],
    start_apps: &["Windows Terminal", "Terminal"],
    local_programs: &[],
    registry_install_keys: &[],
};
const STEAM: AppAlias = AppAlias {
    executables: &["steam"],
    start_apps: &["Steam"],
    local_programs: &[],
    registry_install_keys: &[r"Software\Valve\Steam"],
};

/// Return only fixed, trusted candidates for a recognized application alias.
pub fn app_alias(target: &str) -> Option<&'static AppAlias> {
    let folded = fold_ascii_ptbr(target);
    let key = folded.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(match key.as_str() {
        "opera" => &OPERA,
        "opera browser" => &OPERA_BROWSER,
        "opera gx" => &OPERA_GX,
        "chrome" | "google chrome" => &CHROME,
        "edge" | "microsoft edge" => &EDGE,
        "explorer" | "explorador" | "explorador de arquivos" | "file explorer" => &EXPLORER,
        "bloco de notas" | "notepad" => &NOTEPAD,
        "calculadora" | "calculator" => &CALCULATOR,
        "gerenciador de tarefas" | "task manager" => &TASK_MANAGER,
        "painel de controle" | "control panel" => &CONTROL_PANEL,
        "prompt de comando" | "command prompt" | "cmd" => &COMMAND_PROMPT,
        "powershell" | "windows powershell" => &POWERSHELL,
        "terminal" | "windows terminal" => &TERMINAL,
        "steam" => &STEAM,
        _ => return None,
    })
}

/// Prefer an exact registered ID, then an exact display name. Ambiguous
/// and accent-folded substring matches must not start an arbitrary application.
pub fn start_app<'a>(target: &str, apps: &'a [StartApp]) -> Option<&'a str> {
    let needle = target.trim().to_lowercase();
    if needle.is_empty() {
        return None;
    }
    let folded_needle = fold_ascii_ptbr(&needle);
    let mut best = None;
    let mut rank = 0;
    for app in apps {
        if app.id.is_empty() || app.id.contains(char::is_control) {
            continue;
        }
        if app.id.to_lowercase() == needle {
            return Some(&app.id);
        }
        if needle.contains('\\') {
            continue;
        }
        let name = app.name.to_lowercase();
        let folded_name = fold_ascii_ptbr(&name);
        let score = if name == needle {
            4
        } else if name.contains(&needle) {
            3
        } else if folded_name == folded_needle {
            2
        } else if folded_name.contains(&folded_needle) {
            1
        } else {
            continue;
        };
        if score > rank {
            best = Some(app.id.as_str());
            rank = score;
        } else if score == rank && best != Some(&app.id) {
            best = None;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::{CoordinateMapper, LogicalPoint, MonitorInfo, Rect};

    #[test]
    fn physical_pixels_round_trip_through_virtual_desktop() {
        let origin = -2560;
        for extent in [1_u32, 1920, 2560 + 3840, 32769, 65535, 65536] {
            for offset in 0..extent {
                let axis = absolute(origin + offset as i32, origin, extent).unwrap();
                assert_eq!((axis as u32 * extent) >> 16, offset);
            }
            assert!(absolute(origin - 1, origin, extent).is_err());
            assert!(absolute(origin + extent as i32, origin, extent).is_err());
        }
        assert!(absolute(0, 0, 0).is_err());
        assert!(absolute(0, 0, 65537).is_err());
    }

    #[test]
    fn mixed_dpi_keeps_global_origin_and_fractional_local_scale() {
        let map = CoordinateMapper::new(vec![
            MonitorInfo {
                id: "main".into(),
                bounds: Rect {
                    x: 0,
                    y: 0,
                    width: 3840,
                    height: 2160,
                },
                scale_factor: 1.5,
                primary: true,
                work_area: None,
            },
            MonitorInfo {
                id: "left".into(),
                bounds: Rect {
                    x: -1920,
                    y: -317,
                    width: 1920,
                    height: 1080,
                },
                scale_factor: 1.0,
                primary: false,
                work_area: None,
            },
        ])
        .unwrap();
        let desktop = map.bounds(None).unwrap();
        // #106: the last pixel of a monitor crop uses the same SendInput
        // coordinate as that pixel on the full desktop, even at a DPI seam.
        for (id, x, y, expected) in [
            ("main", 101., 153., (152, 230)),
            ("left", 101., 153., (-1819, -164)),
            ("left", 1919., 1079., (-1, 762)),
            ("main", 0., 0., (0, 0)),
            ("main", 3839. / 1.5, 2159. / 1.5, (3839, 2159)),
        ] {
            let local = LogicalPoint {
                monitor_id: id.into(),
                x,
                y,
            };
            for scope in [None, Some(id)] {
                let point = map.from_logical(scope, &local).unwrap();
                let (x, y) = map.to_physical(scope, point).unwrap();
                assert_eq!((x, y), expected);
                let decode = |v, start, size| {
                    start + ((absolute(v, start, size).unwrap() as u32 * size) >> 16) as i32
                };
                assert_eq!(
                    (
                        decode(x, desktop.x, desktop.width),
                        decode(y, desktop.y, desktop.height)
                    ),
                    expected
                );
            }
        }
    }

    #[test]
    fn symbols_honor_layout_modifiers_and_the_outer_chord() {
        let keys = |code| symbol_keys(code, |_| false).unwrap();
        assert_eq!(keys(0x0131), [0x10, 0x31]);
        assert_eq!(keys(0x0651), [0x11, 0xa5, 0x51]);
        assert_eq!(keys(0x0745), [0x11, 0xa5, 0x10, 0x45]);
        assert_eq!(
            symbol_keys(0x0751, |k| matches!(k, 0x10..=0x12)).unwrap(),
            [0x51]
        );
        assert!(symbol_keys(-1, |_| false).is_none());
        assert!(symbol_keys(0x0841, |_| false).is_none());
    }

    #[test]
    fn overlay_presses_match_once_out_of_order_and_evict_only_the_oldest() {
        use super::overlay_presses::{OverlayPress, record, take};
        use tokio::time::Instant;
        let mut queue = std::collections::VecDeque::new();
        let at = Instant::now();
        for time in 0..17 {
            record(
                &mut queue,
                OverlayPress {
                    window: 7,
                    time,
                    x: -10,
                    y: 20,
                    at,
                },
            );
        }
        assert_eq!(take(&mut queue, 7, 0, -10, 20), None);
        assert_eq!(take(&mut queue, 8, 1, -10, 20), None);
        assert_eq!(take(&mut queue, 7, 1, -9, 20), None);
        assert_eq!(take(&mut queue, 7, 1, -10, 19), None);
        assert_eq!(take(&mut queue, 7, 16, -10, 20), Some(at));
        assert_eq!(take(&mut queue, 7, 16, -10, 20), None);
        for time in 1..16 {
            assert_eq!(take(&mut queue, 7, time, -10, 20), Some(at));
        }
    }

    #[test]
    fn edit_style_distinguishes_a_zero_style_from_a_failed_query() {
        assert_eq!(edit_style_editable(0, 5), None);
        assert_eq!(edit_style_editable(0, 0), Some(true));
        assert_eq!(edit_style_editable(0x0800, 0), Some(false));
        assert_eq!(edit_style_editable(0x0004, 5), Some(true));
    }

    #[test]
    fn extended_navigation_and_editing_keys_are_distinct_from_keypad() {
        for vk in [
            0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x2d, 0x2e, 0xa5,
        ] {
            assert!(is_extended_key(vk, 0x004d));
        }
        assert!(is_extended_key(0x5b, 0xe05b));
        assert!(!is_extended_key(0x66, 0x004d));
        assert!(!is_extended_key(0x0d, 0x001c));
    }

    #[test]
    fn app_target_accepts_one_literal_name_or_executable() {
        assert_eq!(
            app_target(r#" "Photo Viewer" "#).unwrap(),
            AppTarget::Name("Photo Viewer")
        );
        assert_eq!(
            app_target(r#""C:\Program Files\My App.EXE""#).unwrap(),
            AppTarget::Executable(r"C:\Program Files\My App.EXE")
        );
        assert_eq!(
            app_target("org.example!App").unwrap(),
            AppTarget::Name("org.example!App")
        );
        for invalid in [
            "",
            "-h",
            "notepad --help",
            "foo--bar",
            "notepad\0.exe",
            r#""calc.exe" -arg"#,
            "https://example.org",
            r"..\cmd.exe",
            r"\\host\app.exe",
            r"C:\test.cmd",
            r"C:\app.exe -arg",
            r"C:\app:other.exe",
        ] {
            assert!(app_target(invalid).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn path_order_precedes_app_paths_and_ignores_directories() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let dirs = [first.path().to_owned(), second.path().to_owned()];
        let app = second.path().join("Photo Editor.exe");
        std::fs::create_dir(first.path().join("Photo Editor.exe")).unwrap();
        std::fs::write(&app, []).unwrap();
        assert_eq!(
            executable("Photo Editor", &dirs, |_| panic!()),
            Some(app.clone())
        );
        assert_eq!(
            executable("Photo Editor.exe", &dirs, |_| panic!()),
            Some(app.clone())
        );
        let registered = executable("Viewer", &dirs, |exe| {
            assert_eq!(exe, "Viewer.exe");
            Some(app.clone())
        });
        assert_eq!(registered, Some(app));
    }

    #[test]
    fn start_apps_use_ids_and_unambiguous_names() {
        let apps: Vec<StartApp> = serde_json::from_str(r#"[{"Name":"Photo Editor","AppID":"One!App"},{"Name":"Photo","AppID":"Two!App"},{"Name":"Two!App","AppID":"Three!App"}]"#).unwrap();
        assert_eq!(start_app("two!app", &apps), Some("Two!App"));
        assert_eq!(start_app("photo", &apps), Some("Two!App"));
        assert_eq!(start_app("EDITOR", &apps), Some("One!App"));
        assert_eq!(start_app("pho", &apps), None);
        assert_eq!(start_app("missing", &apps), None);
    }

    #[test]
    fn start_apps_fold_portuguese_accents_only_after_literal_matches() {
        let apps: Vec<StartApp> = serde_json::from_str(
            r#"[
                {"Name":"Configurações","AppID":"settings-accent!App"},
                {"Name":"Configuracoes","AppID":"settings-literal!App"},
                {"Name":"Relógio","AppID":"clock!App"}
            ]"#,
        )
        .unwrap();

        assert_eq!(
            start_app("Configuracoes", &apps),
            Some("settings-literal!App")
        );
        assert_eq!(
            start_app("configuracoes", &apps),
            Some("settings-literal!App")
        );
        assert_eq!(start_app("Relogio", &apps), Some("clock!App"));
        assert_eq!(start_app("Relógio", &apps), Some("clock!App"));
    }

    #[test]
    fn unaccented_queries_find_accented_start_menu_names() {
        let apps: Vec<StartApp> = serde_json::from_str(
            r#"[
                {"Name":"Configura\u00e7\u00f5es","AppID":"settings!App"},
                {"Name":"Rel\u00f3gio","AppID":"clock!App"}
            ]"#,
        )
        .unwrap();

        assert_eq!(start_app("Configuracoes", &apps), Some("settings!App"));
        assert_eq!(start_app("Relogio", &apps), Some("clock!App"));
    }

    #[test]
    fn accent_folding_handles_precomposed_and_decomposed_portuguese_text() {
        assert_eq!(fold_ascii_ptbr("Configurações"), "configuracoes");
        assert_eq!(fold_ascii_ptbr("Relógio"), "relogio");
        assert_eq!(fold_ascii_ptbr("AÇÃO, maçã, inglês"), "acao, maca, ingles");
        assert_eq!(fold_ascii_ptbr("Cafe\u{301}"), "cafe");
    }

    #[test]
    fn known_application_aliases_are_fixed_safe_candidates() {
        let explorer = app_alias("Explorador de Arquivos").unwrap();
        assert_eq!(explorer.executables, ["explorer"]);
        assert!(explorer.start_apps.contains(&"File Explorer"));

        let task_manager = app_alias("Gerenciador de Tarefas").unwrap();
        assert_eq!(task_manager.executables, ["taskmgr"]);

        let steam = app_alias("steam").unwrap();
        assert_eq!(steam.executables, ["steam"]);
        assert_eq!(steam.start_apps, ["Steam"]);
        assert_eq!(steam.registry_install_keys, [r"Software\Valve\Steam"]);

        let opera = app_alias("Opera").unwrap();
        assert_eq!(opera.executables, ["opera"]);
        assert_eq!(
            opera.local_programs,
            [r"Opera\opera.exe", r"Opera GX\opera.exe"]
        );
        assert!(opera.start_apps.contains(&"Opera Browser"));
        assert!(opera.start_apps.contains(&"Opera GX"));

        assert_eq!(
            app_alias("Bloco de Notas").unwrap().executables,
            ["notepad"]
        );
        assert_eq!(app_alias("Terminal").unwrap().executables, ["wt"]);
        assert!(app_alias("navegador").is_none());
        assert!(app_alias("cmd --help").is_none());
    }
}
