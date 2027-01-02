//! Small COM and wide-string helpers.

use std::sync::Once;

use windows::Win32::System::Com::{
    COINIT, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoIncrementMTAUsage, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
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

/// Gives every thread without an apartment the shared one, for good. Windows would close it 30 s after its last thread and
/// unload the DLLs behind it, but the `windows` crate keeps pointers into those: the next WinRT call would crash.
pub(crate) fn keep_mta() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| drop(unsafe { CoIncrementMTAUsage() }));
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
