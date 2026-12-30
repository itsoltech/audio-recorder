//! Native macOS menu bar. Send snapshots to `AppKit` and enqueue commands
//! for GPUI instead of re-entering the application from an `NSMenu` callback.

use std::cell::RefCell;
use std::ffi::{CStr, c_char};
use std::time::Duration;

use ar_engine::BlockState;
use ar_graph::SessionId;
use gpui_kit::*;
use serde_json::{Value, json};

use crate::live::format_counter;
use crate::quick::{QuickResult, Source};
use crate::state::AppState;
use crate::ui::app_key;

unsafe extern "C" {
    fn ARStatusInstall(callback: extern "C" fn(*const c_char, *const c_char));
    fn ARStatusUpdate(bytes: *const u8, len: usize);
    fn ARStatusShow();
    fn ARStatusRemove();
    fn ARStatusAvailable() -> bool;
}

thread_local! {
    static COMMANDS: RefCell<Option<async_channel::Sender<(String, String)>>> = const { RefCell::new(None) };
}

extern "C" fn enqueue(action: *const c_char, key: *const c_char) {
    // SAFETY: selectItem passes non-null NSString UTF8Strings for the
    // duration of this call. Copy both before returning to AppKit.
    let (action, key) = unsafe { (CStr::from_ptr(action), CStr::from_ptr(key)) };
    if let (Ok(action), Ok(key)) = (action.to_str(), key.to_str()) {
        COMMANDS.with_borrow(|slot| {
            if let Some(tx) = slot {
                let _ = tx.try_send((action.to_owned(), key.to_owned()));
            }
        });
    }
}

fn snapshot(s: &AppState, update: Option<&str>) -> Value {
    let mut active = Vec::new();
    let mut favorites = Vec::new();
    for session in &s.sessions {
        let id = session.id;
        if let Some(rt) = s.runtimes.get(&id) {
            let recording = rt.has_running_recorder(session);
            let has = |state| rt.blocks.values().any(|b| b.telemetry.state() == state);
            let warning = if has(BlockState::Error) {
                "Check session errors"
            } else if has(BlockState::Warning) {
                "Check session connections"
            } else if has(BlockState::Waiting) {
                "Waiting for audio"
            } else {
                ""
            };
            active.push(json!({
                "id": id, "name": session.name, "paused": rt.is_paused(),
                "elapsed": format_counter(rt.seconds()), "recording": recording, "warning": warning
            }));
        } else if s.settings.favorites.contains(&id) && !s.is_finishing(id) {
            favorites.push(json!({"id": id, "name": session.name}));
        }
    }
    let mut apps: Vec<_> = s.apps.iter().collect();
    apps.sort_by_key(|a| (!a.playing, a.app.display_name.to_lowercase()));
    let mut seen = std::collections::HashSet::new();
    let apps: Vec<_> = apps
        .into_iter()
        .filter_map(|a| {
            let key = app_key(&a.app);
            seen.insert(key.clone())
                .then(|| json!({"key": key, "name": a.app.display_name, "playing": a.playing}))
        })
        .collect();
    json!({
        "active": active, "favorites": favorites, "apps": apps,
        "shortcut": s.settings.quick_shortcut, "format": s.settings.default_format.label(),
        "saving": s.saving_count(), "update": update.unwrap_or_default()
    })
}

fn refresh(cx: &App) {
    let state = AppState::global(cx);
    #[cfg(sparkle)]
    let update = crate::update_check::banner(cx);
    #[cfg(not(sparkle))]
    let update = None;
    let bytes = snapshot(state.read(cx), update).to_string();
    // SAFETY: GPUI runs on the main thread. AppKit copies the data immediately.
    unsafe { ARStatusUpdate(bytes.as_ptr(), bytes.len()) }
}

fn notice(message: String, cx: &mut App) {
    cx.activate(true);
    crate::open_sessions_window(cx);
    AppState::global(cx).update(cx, |_, cx| AppState::notice(None, message, cx));
}

fn dispatch(action: &str, key: &str, cx: &mut App) {
    let state = AppState::global(cx);
    let source = match action {
        "mic" => Some(Source::Microphone),
        "system" => Some(Source::System),
        "mix" => Some(Source::Mix),
        "app" => {
            let found = state.read(cx).apps.iter().find(|a| app_key(&a.app) == key);
            let Some(app) = found else {
                return notice("This application is no longer running.".into(), cx);
            };
            Some(Source::Application(app.app.clone()))
        }
        _ => None,
    };
    if let Some(source) = source {
        match state.update(cx, |s, cx| s.quick_record(source, cx)) {
            Ok(QuickResult::Started(id)) => tracing::debug!(%id, "Quick Record started"),
            Ok(QuickResult::AlreadyActive(id)) => {
                cx.activate(true);
                crate::session_window::open_session_window(id, cx);
            }
            Err(e) => notice(format!("Could not start Quick Record: {e}"), cx),
        }
        return;
    }
    match action {
        "open" => {
            cx.activate(true);
            crate::open_sessions_window(cx);
        }
        "library" => crate::library_window::open(cx),
        "folder" => {
            let path = &state.read(cx).settings.recordings_folder;
            match std::fs::create_dir_all(path) {
                Ok(()) => cx.open_with_system(path),
                Err(e) => notice(format!("Could not open recordings folder: {e}"), cx),
            }
        }
        "shortcut" => state.update(cx, |s, cx| {
            s.settings.quick_shortcut = !s.settings.quick_shortcut;
            s.save_settings(cx);
        }),
        "quit" => crate::confirm_quit(cx),
        _ => {
            let Ok(id) = key.parse::<SessionId>() else { return };
            if state.read(cx).session(id).is_none() {
                return;
            }
            if action == "session" {
                cx.activate(true);
                crate::session_window::open_session_window(id, cx);
                return;
            }
            state.update(cx, |s, cx| match action {
                "start" if s.settings.favorites.contains(&id) => s.start_session(id, cx),
                "pause" | "resume" => s.set_paused(id, action == "pause", cx),
                "stop" => s.stop_session(id, cx),
                _ => {}
            });
        }
    }
}

#[derive(Default)]
struct MenuTimer(Option<Task<()>>);
impl Global for MenuTimer {}

pub fn install(cx: &mut App) {
    let (tx, rx) = async_channel::unbounded();
    COMMANDS.with_borrow_mut(|slot| *slot = Some(tx));
    // SAFETY: on the main thread. The function pointer is static.
    unsafe { ARStatusInstall(enqueue) }
    refresh(cx);
    cx.spawn(async move |cx| {
        while let Ok((action, key)) = rx.recv().await {
            cx.update(|cx| dispatch(&action, &key, cx));
        }
    })
    .detach();
    // State notifications handle edits and start/stop immediately. The
    // elapsed counter needs a timer only while a session is active.
    cx.observe(&AppState::global(cx), |state, cx| {
        refresh(cx);
        let running = state.read(cx).running_count() > 0;
        if !running {
            cx.default_global::<MenuTimer>().0 = None;
        } else if cx.default_global::<MenuTimer>().0.is_none() {
            let timer = cx.spawn(async move |cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    cx.update(|cx| refresh(cx));
                }
            });
            cx.global_mut::<MenuTimer>().0 = Some(timer);
        }
    })
    .detach();
}

pub fn show(_: &mut App) {
    // SAFETY: GPUI dispatches the menu action on the main thread.
    unsafe { ARStatusShow() }
}

pub fn available(_: &App) -> bool {
    // SAFETY: GPUI confines this status item query to the AppKit thread.
    unsafe { ARStatusAvailable() }
}

pub fn remove(cx: &mut App) {
    COMMANDS.with_borrow_mut(|slot| *slot = None);
    cx.default_global::<MenuTimer>().0 = None;
    // SAFETY: called at shutdown on the AppKit main thread.
    unsafe { ARStatusRemove() }
}
