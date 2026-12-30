//! Scheduled checks read the signed Windows x64 manifest. Only the main
//! recorder can offer a user-initiated restart, and only while idle.
mod http;
pub(crate) mod install;
mod manifest;

use std::sync::{Arc, Weak};

use gpui_kit::component::WindowExt;
use gpui_kit::component::notification::NotificationType;
use gpui_kit::*;

use crate::state::AppState;
use manifest::Release;

const PRIMARY_ONLY: &str = "Check for updates in the first running copy of Audio Recorder.";
const BUSY: &str = "An update check is already in progress.";
const MISSING: &str = "The latest release has no Windows update.";

#[derive(Default)]
struct Updater {
    // The operation holds the strong reference. Cleanup needs no live window
    // or app context, even if a future is cancelled partway through.
    active: Weak<()>,
}
impl Global for Updater {}

impl Updater {
    fn begin(&mut self) -> Option<Arc<()>> {
        if self.active.upgrade().is_some() {
            return None;
        }
        let active = Arc::new(());
        self.active = Arc::downgrade(&active);
        Some(active)
    }
}

pub fn init(cx: &mut App) {
    cx.set_global(Updater::default());
}

enum Feed {
    Missing,
    Verified(Option<Release>),
}

async fn latest(cx: &AsyncApp, active: &Arc<()>) -> Result<Feed, String> {
    if !cfg!(all(target_arch = "x86_64", target_env = "msvc")) {
        return Err("Windows updates are available only for x64 MSVC builds.".into());
    }
    // Synchronous WinHTTP can outlive a cancelled scheduler task.
    let active = Arc::clone(active);
    cx.background_spawn(async move {
        let result = match http::get("latest/download/windows-x64.json", 16384)? {
            Some(raw) => manifest::check(&raw).map(Feed::Verified),
            None => Ok(Feed::Missing),
        };
        drop(active);
        result
    })
    .await
}

/// Only a verified manifest can clear a previously discovered update.
pub async fn probe(cx: &mut AsyncApp) -> Result<Option<String>, String> {
    let active = cx.update(|cx| {
        if !cx.has_global::<Updater>() {
            return Err(PRIMARY_ONLY);
        }
        cx.global_mut::<Updater>().begin().ok_or(BUSY)
    })?;
    match latest(cx, &active).await? {
        Feed::Missing => Err(MISSING.into()),
        Feed::Verified(release) => Ok(release.map(|release| release.version)),
    }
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
    if !cx.has_global::<Updater>() {
        window.push_notification((NotificationType::Warning, PRIMARY_ONLY), cx);
        return;
    }
    let Some(active) = cx.global_mut::<Updater>().begin() else {
        window.push_notification((NotificationType::Info, BUSY), cx);
        return;
    };
    window.push_notification((NotificationType::Info, "Checking for updates…"), cx);
    window
        .spawn(cx, async move |cx| {
            let outcome = check_and_install(cx, &active).await;
            let _ = cx.update(|window, cx| match outcome {
                Err(e) => window.push_notification((NotificationType::Error, e), cx),
                Ok(Some(note)) => window.push_notification((NotificationType::Info, note), cx),
                Ok(None) => {}
            });
        })
        .detach();
}

fn prepare(release: &Release) -> Result<install::Pending, String> {
    let bytes = http::get(&release.path(), release.length)?.ok_or("The Windows download is unavailable.")?;
    release.validate(&bytes)?;
    install::stage(&bytes)
}

async fn check_and_install(cx: &mut AsyncWindowContext, active: &Arc<()>) -> Result<Option<&'static str>, String> {
    let Feed::Verified(release) = latest(cx, active).await? else {
        return Ok(Some(MISSING));
    };
    // Record the signed result even if the initiating window has since closed.
    let version = release.as_ref().map(|release| release.version.clone());
    AsyncApp::update(cx, |cx| crate::update_check::manual_result(version, cx));
    let Some(release) = release else {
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

#[cfg(test)]
mod tests {
    use super::Updater;

    #[test]
    fn a_cancelled_check_stays_busy_only_until_its_worker_finishes() {
        let mut updater = Updater::default();
        let task = updater.begin().expect("idle");
        let worker = task.clone();
        assert!(updater.begin().is_none());
        drop(task);
        assert!(updater.begin().is_none());
        drop(worker);
        assert!(updater.begin().is_some());
    }
}
