//! Only the process holding the library lock runs scheduled checks. A probe
//! reads release metadata. Only the user's manual action can start an install.
pub mod view;

use std::time::Duration;

use ar_library::{UpdateChecks, UpdateInterval};
use gpui_kit::*;
use time::OffsetDateTime;

use crate::state::AppState;

#[derive(Default)]
struct Schedule {
    timer: Option<Task<()>>,
    checking: bool,
    revision: u64,
    failed_at: Option<i64>,
    dismissed: Option<String>,
}
impl Global for Schedule {}

impl Schedule {
    fn start(&mut self, checks: &UpdateChecks, now: i64) -> Option<u64> {
        if self.checking || !checks.due(now) || self.failed_at.is_some_and(|t| (0..3600).contains(&(now - t))) {
            return None;
        }
        self.checking = true;
        Some(self.revision)
    }

    fn finish(&mut self, token: u64) -> bool {
        self.checking = false;
        token == self.revision
    }

    fn invalidate(&mut self) {
        self.revision += 1;
        self.failed_at = None;
    }
}

fn now() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}

pub fn init(cx: &mut App) {
    #[cfg(sparkle)]
    crate::updates::init(cx);
    #[cfg(target_os = "windows")]
    crate::windows_update::init(cx);
    cx.set_global(Schedule::default());
    schedule(cx);
}

fn schedule(cx: &mut App) {
    let enabled = AppState::global(cx).read(cx).settings.update_checks.interval != UpdateInterval::Never;
    let timer = enabled.then(|| {
        cx.spawn(async move |cx| {
            // Check a wall-clock deadline, including after sleep or a restart.
            // Leave startup responsive and coalesce quick edits to the hour count.
            cx.background_executor().timer(Duration::from_secs(3)).await;
            loop {
                cx.update(tick);
                cx.background_executor().timer(Duration::from_secs(60)).await;
            }
        })
    });
    cx.global_mut::<Schedule>().timer = timer;
}

fn tick(cx: &mut App) {
    let state = AppState::global(cx).read(cx);
    if state.running_count() != 0 || state.saving_count() != 0 {
        return;
    }
    let checks = state.settings.update_checks.clone();
    let Some(token) = cx.global_mut::<Schedule>().start(&checks, now()) else { return };
    cx.refresh_windows();
    // Changing the interval can cancel the timer. Always let the platform
    // finish its request and release the updater, even after selecting Never.
    cx.spawn(async move |cx| {
        #[cfg(sparkle)]
        let result = crate::updates::probe().await;
        #[cfg(target_os = "windows")]
        let result = crate::windows_update::probe(cx).await;
        cx.update(|cx| {
            if cx.global_mut::<Schedule>().finish(token) {
                match result {
                    Ok(version) => manual_result(version, cx),
                    Err(error) => {
                        tracing::warn!("Automatic update check failed: {error}");
                        cx.global_mut::<Schedule>().failed_at = Some(now());
                    }
                }
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

/// Manual and scheduled checks share a deadline. An older response must
/// never overwrite the result of a newer manual check.
pub fn manual_result(version: Option<String>, cx: &mut App) {
    if !cx.has_global::<Schedule>() {
        return;
    }
    cx.global_mut::<Schedule>().invalidate();
    AppState::global(cx).update(cx, |state, cx| {
        let checks = &mut state.settings.update_checks;
        if checks.interval == UpdateInterval::Never {
            return;
        }
        checks.checked_at = Some(now());
        checks.available = version;
        if let Err(error) = state.settings.save(&state.paths) {
            tracing::warn!("Could not save update check time: {error}");
        }
        cx.notify();
    });
    cx.refresh_windows();
}

pub fn set_interval(interval: UpdateInterval, cx: &mut App) -> Result<(), String> {
    if !cx.has_global::<Schedule>() {
        return Err("Change update settings in the first running copy of Audio Recorder.".into());
    }
    AppState::global(cx).update(cx, |state, cx| {
        let mut settings = state.settings.clone();
        settings.update_checks.interval = interval;
        if interval == UpdateInterval::Never {
            settings.update_checks = UpdateChecks::default();
        }
        settings
            .save(&state.paths)
            .map_err(|e| format!("Could not save update settings. {e}"))?;
        state.settings = settings;
        cx.notify();
        Ok::<_, String>(())
    })?;
    if interval == UpdateInterval::Never {
        let schedule = cx.global_mut::<Schedule>();
        schedule.invalidate();
        schedule.dismissed = None;
    }
    schedule(cx);
    Ok(())
}

pub fn available(cx: &App) -> Option<&str> {
    cx.try_global::<Schedule>()?;
    AppState::global(cx)
        .read(cx)
        .settings
        .update_checks
        .newer_than(env!("CARGO_PKG_VERSION"))
}

pub fn banner(cx: &App) -> Option<&str> {
    let version = available(cx)?;
    (cx.global::<Schedule>().dismissed.as_deref() != Some(version)).then_some(version)
}

pub fn dismiss(cx: &mut App) {
    cx.global_mut::<Schedule>().dismissed = available(cx).map(str::to_owned);
    AppState::global(cx).update(cx, |_, cx| cx.notify());
}

pub fn status(cx: &App) -> String {
    let Some(schedule) = cx.try_global::<Schedule>() else {
        return "Use the first running copy to check for updates.".into();
    };
    if let Some(version) = available(cx) {
        return format!("Version {version} available");
    }
    if schedule.checking && schedule.timer.is_some() {
        return "Checking for updates…".into();
    }
    if schedule.failed_at.is_some() {
        return "Check failed. Retrying in an hour.".into();
    }
    let state = AppState::global(cx).read(cx);
    let last = state
        .settings
        .update_checks
        .checked_at
        .and_then(|t| OffsetDateTime::from_unix_timestamp(t).ok());
    if let Some(t) = last.and_then(|t| t.checked_to_offset(state.local_offset)) {
        return format!("Last checked {} {:02} at {:02}:{:02}", t.month(), t.day(), t.hour(), t.minute());
    }
    format!("Audio Recorder {}", env!("CARGO_PKG_VERSION"))
}

pub fn check(window: &mut Window, cx: &mut App) {
    #[cfg(sparkle)]
    {
        let _ = window;
        crate::updates::check(&crate::updates::CheckForUpdates, cx);
    }
    #[cfg(target_os = "windows")]
    crate::windows_update::check(window, cx);
}

#[cfg(test)]
mod tests {
    use super::{Schedule, UpdateChecks, UpdateInterval};

    #[test]
    fn only_one_request_at_a_time_and_ignore_results_after_disabling() {
        let mut schedule = Schedule::default();
        let mut checks = UpdateChecks::default();
        assert_eq!(schedule.start(&checks, 900), None);
        checks.interval = UpdateInterval::Daily;
        let token = schedule.start(&checks, 900).expect("first check");
        assert_eq!(schedule.start(&checks, 901), None);
        schedule.invalidate();
        assert!(!schedule.finish(token));
        let next = schedule.start(&checks, 950).expect("new check");
        assert!(schedule.finish(next));
    }

    #[test]
    fn transient_failures_back_off_and_do_not_erase_the_known_update() {
        let mut schedule = Schedule {
            failed_at: Some(5_000),
            ..Schedule::default()
        };
        let checks = UpdateChecks {
            interval: UpdateInterval::Weekly,
            checked_at: None,
            available: Some("0.8.0".into()),
        };
        assert_eq!(schedule.start(&checks, 8_599), None);
        assert!(schedule.start(&checks, 8_600).is_some());
        assert_eq!(checks.newer_than("0.5.0"), Some("0.8.0"));
    }
}
