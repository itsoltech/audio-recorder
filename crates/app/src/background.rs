//! Background mode keeps the existing recorder alive. Login registration is
//! owned by the operating system and is only changed by an explicit switch.
#[cfg(target_os = "macos")]
mod mac_login;
#[cfg(target_os = "windows")]
mod tray;
#[cfg(target_os = "windows")]
mod windows_login;

use gpui_kit::*;
#[cfg(target_os = "macos")]
use mac_login as login;
#[cfg(target_os = "windows")]
use windows_login as login;

use crate::state::AppState;

pub fn login_status(cx: &App) -> Result<bool, String> {
    if cx.global::<Recorder>().primary {
        login::status()
    } else {
        Err("Change startup settings in the first running copy of Audio Recorder.".into())
    }
}

pub fn set_login(enabled: bool) -> Result<(), String> {
    login::set_enabled(enabled)
}

pub fn launched_at_login() -> bool {
    #[cfg(target_os = "macos")]
    return login::launched_at_login();
    #[cfg(target_os = "windows")]
    {
        let mut args = std::env::args_os().skip(1);
        args.next().is_some_and(|arg| arg == "--ar-login") && args.next().is_none()
    }
}

#[cfg(target_os = "windows")]
pub fn forward_launch() -> bool {
    // A login launch must never show an existing window. Updater restarts
    // have a separate protocol and always run their own startup check.
    launched_at_login() || (std::env::args_os().len() == 1 && tray::activate_existing())
}

struct Recorder {
    primary: bool,
    #[cfg(target_os = "macos")]
    accessory: bool,
    #[cfg(target_os = "windows")]
    tray: Option<TrayState>,
}
impl Global for Recorder {}

fn start_hidden(at_login: bool, enabled: bool, reachable: bool) -> bool {
    at_login && enabled && reachable
}

/// Only a working menu can replace the initial window.
pub fn install(primary: bool, at_login: bool, cx: &mut App) -> bool {
    cx.set_global(Recorder {
        primary,
        #[cfg(target_os = "macos")]
        accessory: false,
        #[cfg(target_os = "windows")]
        tray: None,
    });
    let enabled = primary && AppState::global(cx).read(cx).settings.run_in_background;
    #[cfg(target_os = "macos")]
    {
        // The window is already removed from GPUI's list at this point.
        // Defer until all close observers have finished switching windows.
        cx.on_window_closed(|cx, _| cx.defer(hide_if_idle)).detach();
    }
    #[cfg(target_os = "windows")]
    if enabled && let Err(error) = enable_tray(cx) {
        report_error(error, cx);
    }

    let hidden = start_hidden(at_login, enabled, reachable(cx));
    #[cfg(target_os = "macos")]
    if hidden {
        hide_if_idle(cx);
    }
    hidden
}

pub fn reachable(cx: &App) -> bool {
    #[cfg(target_os = "macos")]
    return crate::status_menu::available(cx);
    #[cfg(target_os = "windows")]
    return cx.global::<Recorder>().tray.is_some();
}

pub fn close_to_background(cx: &App) -> bool {
    // macOS keeps running even with the preference off, in that case
    // the Dock remains available as before.
    cfg!(target_os = "macos") || reachable(cx)
}

pub fn set_enabled(enabled: bool, cx: &mut App) -> Result<(), String> {
    if !cx.global::<Recorder>().primary {
        return Err("Change background settings in the first running copy of Audio Recorder.".into());
    }
    if enabled {
        #[cfg(target_os = "macos")]
        if !reachable(cx) {
            return Err("The menu bar icon is unavailable. Audio Recorder will stay in the Dock.".into());
        }
        #[cfg(target_os = "windows")]
        enable_tray(cx)?;
    }
    let result = AppState::global(cx).update(cx, |state, cx| {
        let mut next = state.settings.clone();
        next.run_in_background = enabled;
        next.save(&state.paths)
            .map_err(|e| format!("Could not save background settings. {e}"))?;
        state.settings = next;
        cx.notify();
        Ok(())
    });
    #[cfg(target_os = "windows")]
    if !AppState::global(cx).read(cx).settings.run_in_background {
        disable_tray(cx);
    }
    result
}

pub fn shutdown(cx: &mut App) {
    if cx.has_global::<Recorder>() {
        cx.remove_global::<Recorder>();
    }
}

#[cfg(target_os = "macos")]
fn hide_if_idle(cx: &mut App) {
    let Some(recorder) = cx.try_global::<Recorder>() else { return };
    // Only normal GPUI windows have a Root. Transient call suggestions
    // must not change the Dock or keep the app in the foreground.
    if !recorder.primary
        || recorder.accessory
        || cx
            .windows()
            .iter()
            .any(|w| w.downcast::<base::Root>().is_some())
        || !AppState::global(cx).read(cx).settings.run_in_background
        || !reachable(cx)
    {
        return;
    }
    cx.global_mut::<Recorder>().accessory = true;
    cx.set_activation_policy(ActivationPolicy::Accessory);
}

#[cfg(target_os = "macos")]
pub fn foreground(cx: &mut App) {
    if cx.try_global::<Recorder>().is_some_and(|r| r.accessory) {
        cx.global_mut::<Recorder>().accessory = false;
        cx.set_activation_policy(ActivationPolicy::Regular);
        cx.activate(true);
    }
}

#[cfg(target_os = "windows")]
struct TrayState {
    icon: tray::Tray,
    _watch: Subscription,
    _events: Task<()>,
}

#[cfg(target_os = "windows")]
fn refresh_tray(cx: &App) {
    if let Some(tray) = cx.try_global::<Recorder>().and_then(|r| r.tray.as_ref()) {
        let state = AppState::global(cx);
        let state = state.read(cx);
        let paused = state.runtimes.values().filter(|rt| rt.is_paused()).count();
        tray.icon.update(
            state.running_count(),
            paused,
            state.saving_count(),
            crate::update_check::banner(cx).is_some(),
        );
    }
}

#[cfg(target_os = "windows")]
fn report_error(error: String, cx: &mut App) {
    tracing::warn!("{error}");
    cx.defer(move |cx| {
        if cx.has_global::<Recorder>() {
            crate::open_sessions_window(cx);
            AppState::global(cx).update(cx, |_, cx| AppState::notice(None, error, cx));
        }
    });
}

#[cfg(target_os = "windows")]
fn enable_tray(cx: &mut App) -> Result<(), String> {
    if reachable(cx) {
        return Ok(());
    }
    let (tx, rx) = async_channel::unbounded();
    let icon = tray::install(tx)?;
    let watch = cx.observe(&AppState::global(cx), |_, cx| refresh_tray(cx));
    let events = cx.spawn(async move |cx| {
        while let Ok(event) = rx.recv().await {
            cx.update(|cx| match event {
                tray::Event::Open => crate::open_sessions_window(cx),
                tray::Event::Library => crate::library_window::open(cx),
                tray::Event::Quit => crate::confirm_quit(cx),
                tray::Event::Lost => cx.defer(|cx| {
                    if cx.has_global::<Recorder>() {
                        disable_tray(cx);
                        report_error(
                            "The tray icon is unavailable. Keep Sessions open to continue recording.".into(),
                            cx,
                        );
                    }
                }),
            });
        }
    });
    cx.global_mut::<Recorder>().tray = Some(TrayState {
        icon,
        _watch: watch,
        _events: events,
    });
    cx.set_quit_mode(QuitMode::Explicit);
    refresh_tray(cx);
    Ok(())
}

#[cfg(target_os = "windows")]
fn disable_tray(cx: &mut App) {
    cx.global_mut::<Recorder>().tray = None;
    cx.set_quit_mode(QuitMode::Default);
}

#[cfg(test)]
mod tests {
    use super::start_hidden;

    #[test]
    fn only_a_login_with_a_working_way_back_can_skip_sessions() {
        for at_login in [false, true] {
            for enabled in [false, true] {
                for reachable in [false, true] {
                    assert_eq!(
                        start_hidden(at_login, enabled, reachable),
                        (at_login, enabled, reachable) == (true, true, true)
                    );
                }
            }
        }
    }
}
