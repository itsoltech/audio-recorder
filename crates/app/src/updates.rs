//! Main-thread entry points into the Sparkle controller in updates.m.

use std::cell::RefCell;
use std::ffi::{CStr, c_char};

use gpui_kit::*;

actions!(audio_recorder, [CheckForUpdates]);

unsafe extern "C" {
    fn ARProbeForUpdates(result: extern "C" fn(*const c_char, *const c_char));
    fn ARCheckForUpdates(editor_open: bool, result: extern "C" fn(*const c_char));
    fn ARBeginSession() -> bool;
    fn AREndSession();
}

type ProbeResult = Result<Option<String>, String>;

thread_local! {
    static PROBE: RefCell<Option<async_channel::Sender<ProbeResult>>> = const { RefCell::new(None) };
    static MANUAL: RefCell<Option<async_channel::Sender<Option<String>>>> = const { RefCell::new(None) };
}

fn copy_string(value: *const c_char) -> Option<String> {
    if value.is_null() {
        return None;
    }
    // SAFETY: The native callbacks pass UTF-8 C strings valid until they return.
    Some(unsafe { CStr::from_ptr(value) }.to_string_lossy().into_owned())
}

extern "C" fn probe_result(version: *const c_char, error: *const c_char) {
    if let Some(tx) = PROBE.with_borrow_mut(Option::take) {
        let result = match copy_string(error) {
            Some(error) => Err(error),
            None => Ok(copy_string(version)),
        };
        let _ = tx.try_send(result);
    }
}

pub async fn probe() -> Result<Option<String>, String> {
    if objc2::MainThreadMarker::new().is_none() {
        return Err("Sparkle requires the main thread.".into());
    }
    if PROBE.with_borrow(Option::is_some) {
        return Err("An update check is already in progress.".into());
    }
    let (tx, rx) = async_channel::bounded(1);
    PROBE.with_borrow_mut(|slot| *slot = Some(tx));
    // SAFETY: We are on the main thread. The callback is static and can
    // complete synchronously, including when Sparkle is busy.
    unsafe { ARProbeForUpdates(probe_result) }
    rx.recv().await.map_err(|_| "The update check was cancelled.")?
}

extern "C" fn manual_result(version: *const c_char) {
    MANUAL.with_borrow(|slot| {
        if let Some(tx) = slot {
            let _ = tx.try_send(copy_string(version));
        }
    });
}

pub fn init(cx: &mut App) {
    // Never re-enter GPUI from a Sparkle delegate callback.
    let (tx, rx) = async_channel::unbounded();
    MANUAL.with_borrow_mut(|slot| *slot = Some(tx));
    cx.spawn(async move |cx| {
        while let Ok(version) = rx.recv().await {
            cx.update(|cx| crate::update_check::manual_result(version, cx));
        }
    })
    .detach();
}

pub fn check(_: &CheckForUpdates, cx: &mut App) {
    let editor_open = crate::has_open_editor(cx);
    // SAFETY: GPUI dispatches actions on the AppKit main thread. The callback is static.
    unsafe { ARCheckForUpdates(editor_open, manual_result) }
}

pub fn begin_session(_: &App) -> bool {
    // SAFETY: an App reference confines calls to the main thread.
    unsafe { ARBeginSession() }
}

pub fn end_session(_: &App) {
    // SAFETY: as above, once per successfully started session.
    unsafe { AREndSession() }
}
