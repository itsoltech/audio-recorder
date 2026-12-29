//! User-initiated Windows x64 updates. Only the main recorder that owns
//! the library can offer a restart, and only while recording is idle.
mod http;
pub(crate) mod install;
mod manifest;

use gpui_kit::component::WindowExt;
use gpui_kit::component::notification::NotificationType;
use gpui_kit::*;

use crate::state::AppState;
use manifest::Release;

struct Updater {
    busy: bool,
}
impl Global for Updater {}

pub fn init(cx: &mut App) {
    cx.set_global(Updater { busy: false });
}

fn idle(cx: &App) -> Result<(), String> {
    let state = AppState::global(cx);
    let state = state.read(cx);
    if state.running_count() != 0 || state.saving_count() != 0 {
        return Err("Stop all recordings and wait for them to finish saving before updating.".into());
    }
    if crate::has_open_editor(cx) {
        return Err("Close the recording editors before updating.".into());
    }
    Ok(())
}

pub fn check(window: &mut Window, cx: &mut App) {
    let Some(updater) = cx.try_global::<Updater>() else {
        window.push_notification(
            (NotificationType::Warning, "Check for updates in the first running copy of Audio Recorder."),
            cx,
        );
        return;
    };
    if updater.busy {
        window.push_notification((NotificationType::Info, "An update check is already in progress."), cx);
        return;
    }
    cx.global_mut::<Updater>().busy = true;
    window.push_notification((NotificationType::Info, "Checking for updates…"), cx);
    window
        .spawn(cx, async move |cx| {
            let outcome = check_and_install(cx).await;
            let _ = cx.update(|window, cx| {
                cx.global_mut::<Updater>().busy = false;
                match outcome {
                    Err(e) => window.push_notification((NotificationType::Error, e), cx),
                    Ok(Some(note)) => window.push_notification((NotificationType::Info, note), cx),
                    Ok(None) => {}
                }
            });
        })
        .detach();
}

fn prepare(release: &Release) -> Result<install::Pending, String> {
    let bytes = http::get(&release.path(), release.length)?.ok_or("The Windows download is unavailable.")?;
    release.validate(&bytes)?;
    install::stage(&bytes)
}

async fn check_and_install(cx: &mut AsyncWindowContext) -> Result<Option<&'static str>, String> {
    if !cfg!(all(target_arch = "x86_64", target_env = "msvc")) {
        return Err("Windows updates are available only for x64 MSVC builds.".into());
    }
    let Some(raw) = cx
        .background_spawn(async { http::get("latest/download/windows-x64.json", 16384) })
        .await?
    else {
        return Ok(Some("The latest release has no Windows update."));
    };
    let Some(release) = manifest::check(&raw)? else {
        return Ok(Some("Audio Recorder is up to date."));
    };
    let Ok(question) = cx.update(|window, cx| {
        window.prompt(
            PromptLevel::Info,
            &format!("Update Audio Recorder to {}?", release.version),
            Some(&format!(
                "You have {}. The app will download {:.1} MB and restart.",
                env!("CARGO_PKG_VERSION"),
                release.length as f64 / 1_000_000.
            )),
            &["Download and Restart", "Cancel"],
            cx,
        )
    }) else {
        return Ok(None);
    };
    if !matches!(question.await, Ok(0)) {
        return Ok(None);
    }
    let Ok(start) = cx.update(|window, cx| {
        idle(cx)?;
        window.push_notification((NotificationType::Info, "Downloading and verifying the update…"), cx);
        Ok::<_, String>(())
    }) else {
        return Ok(None);
    };
    start?;
    let pending = cx.background_spawn(async move { prepare(&release) }).await?;
    // A session or an editor may have opened during the download.
    if let Ok(result) = cx.update(|_, cx| {
        idle(cx)?;
        pending.launch()?;
        crate::quit_now(cx);
        Ok::<_, String>(())
    }) {
        result?;
    }
    Ok(None)
}
