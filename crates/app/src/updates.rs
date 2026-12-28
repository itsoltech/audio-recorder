//! Main-thread entry points into the Sparkle controller in updates.m.

use gpui_kit::*;

actions!(audio_recorder, [CheckForUpdates]);

unsafe extern "C" {
    fn ARCheckForUpdates();
    fn ARBeginSession() -> bool;
    fn AREndSession();
}

pub fn check(_: &CheckForUpdates, _: &mut App) {
    // SAFETY: GPUI dispatches menu actions on the AppKit main thread.
    unsafe { ARCheckForUpdates() }
}

pub fn begin_session(_: &App) -> bool {
    // SAFETY: an App reference confines calls to the main thread.
    unsafe { ARBeginSession() }
}

pub fn end_session(_: &App) {
    // SAFETY: as above, once per successfully started session.
    unsafe { AREndSession() }
}
