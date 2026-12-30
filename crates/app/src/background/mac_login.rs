//! Open at Login is a system preference. Read it again after changes in System Settings.

use std::ffi::CStr;

unsafe extern "C" {
    fn ARLoginItem(update: bool, enabled: *mut bool, message: *mut u8, capacity: usize) -> bool;
    fn ARLaunchedAtLogin() -> bool;
}

fn login_item(request: Option<bool>) -> Result<bool, String> {
    let mut enabled = request.unwrap_or_default();
    let mut message = [0; 1024];
    // SAFETY: Both outputs are writable for the duration of this synchronous call.
    // The bridge bounds its UTF-8 error message by the supplied buffer size.
    if unsafe { ARLoginItem(request.is_some(), &raw mut enabled, message.as_mut_ptr(), message.len()) } {
        Ok(enabled)
    } else {
        Err(CStr::from_bytes_until_nul(&message)
            .unwrap_or(c"Open at Login is unavailable.")
            .to_string_lossy()
            .into_owned())
    }
}

pub(super) fn status() -> Result<bool, String> {
    login_item(None)
}

pub(super) fn set_enabled(enabled: bool) -> Result<(), String> {
    login_item(Some(enabled)).map(drop)
}

/// Call inside the GPUI launch callback, before deferring any startup work.
pub(super) fn launched_at_login() -> bool {
    // SAFETY: The bridge reads the current thread's Apple event and keeps no references.
    unsafe { ARLaunchedAtLogin() }
}

#[cfg(test)]
mod tests {
    #[test]
    fn unbundled_test_binary_has_no_login_item() {
        assert!(super::status().is_err());
    }

    #[test]
    fn no_apple_event_is_a_normal_launch() {
        assert!(!super::launched_at_login());
    }
}
