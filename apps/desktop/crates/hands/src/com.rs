//! Small COM and wide-string helpers.

use windows::Win32::System::Com::{COINIT, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows::core::PWSTR;

/// Keeps COM initialised on this thread while it lives. When the thread already picked another apartment,
/// that one is used as it is.
pub(crate) struct Com(bool);

impl Com {
    fn init(model: COINIT) -> Self {
        Self(unsafe { CoInitializeEx(None, model) }.is_ok())
    }

    pub(crate) fn sta() -> Self {
        Self::init(COINIT_APARTMENTTHREADED)
    }

    pub(crate) fn mta() -> Self {
        Self::init(COINIT_MULTITHREADED)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

/// Copies and frees a string that COM allocated.
pub(crate) fn take_pwstr(value: PWSTR) -> Option<String> {
    if value.is_null() {
        return None;
    }
    let text = unsafe { value.to_string() }.ok();
    unsafe { CoTaskMemFree(Some(value.0 as *const _)) };
    text.filter(|t| !t.is_empty())
}
