//! Application state shared by all windows: sessions, settings, the
//! recordings library and running session runtimes.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use ar_graph::{BlockId, BlockKind, GraphError, Session, SessionId};
use ar_library::{Library, Paths, RecordingEntry, RecordingMetadata, RecordingStatus, SessionStore, Settings};
use ar_recorder::FinishedRecording;
use gpui_kit::*;

use crate::player::Player;
use crate::runtime::{SessionRuntime, StartOptions};

pub struct AppState {
    pub paths: Paths,
    pub settings: Settings,
    store: SessionStore,
    pub library: Library,
    pub sessions: Vec<Session>,
    pub runtimes: HashMap<SessionId, SessionRuntime>,
    // Stop can outlive the last window. Quit also drains these receivers.
    finishing: HashMap<SessionId, mpsc::Receiver<Vec<FinishedRecording>>>,
    pub windows: HashMap<SessionId, AnyWindowHandle>,
    pub load_errors: Vec<String>,
    pub local_offset: time::UtcOffset,
    pub player: Player,
    pub apps: Vec<ar_capture::AppInfo>,
    /// Installed applications, for choosing one that is not running yet.
    pub installed: Vec<ar_capture::AppInfo>,
    pub inputs: Vec<ar_capture::DeviceInfo>,
    pub outputs: Vec<ar_capture::DeviceInfo>,
    /// Apps recording from the microphone, confirmed over two refreshes.
    mic_users: HashSet<String>,
    /// Refreshes in a row an app has differed from `mic_users`.
    mic_changing: HashMap<String, u8>,
    icons: HashMap<String, Arc<Image>>,
    dirty: HashSet<SessionId>,
    save_task: Option<Task<()>>,
}

pub enum AppEvent {
    /// Shown as a notification in the window of the session (or any window).
    Notice(Option<SessionId>, String),
}

impl EventEmitter<AppEvent> for AppState {}

pub struct GlobalAppState(pub Entity<AppState>);

impl Global for GlobalAppState {}

impl AppState {
    pub fn global(cx: &App) -> Entity<AppState> {
        cx.global::<GlobalAppState>().0.clone()
    }

    pub fn load(paths: Paths, local_offset: time::UtcOffset, primary: bool) -> Self {
        let settings = Settings::load(&paths);
        let store = SessionStore::new(&paths);
        let mut library = Library::load(&paths);
        let mut sessions = Vec::new();
        let mut load_errors = Vec::new();
        for loaded in store.load_all() {
            match loaded.result {
                Ok(s) => sessions.push(s),
                Err(e) => load_errors.push(format!(
                    "{}: {e}",
                    loaded
                        .path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_default()
                )),
            }
        }
        // Repair recordings interrupted by a crash.
        let mut folders = library.folders();
        folders.push(settings.recordings_folder.clone());
        for s in &sessions {
            for b in &s.blocks {
                if let BlockKind::Recorder(p) = &b.kind
                    && let Some(f) = &p.folder
                {
                    folders.push(f.clone());
                }
            }
        }
        folders.sort();
        folders.dedup();
        if !primary {
            tracing::warn!("another instance is running; skipping recovery");
            folders.clear();
        }
        for r in ar_recorder::recover_all(&folders) {
            tracing::info!("recovered {}", r.path.display());
            library.add(
                RecordingEntry {
                    id: r.journal.id,
                    session_id: r.journal.session_id,
                    path: r.path.clone(),
                    started_at: r.journal.started_at,
                    duration_ms: r.duration_ms,
                    format: r.journal.format,
                    channels: r.journal.channels,
                    metadata: RecordingMetadata {
                        session_name: r.journal.session_name,
                        applications: r.journal.applications,
                        ..Default::default()
                    },
                    status: RecordingStatus::Recovered,
                    error: None,
                },
                &[],
            );
        }
        Self {
            paths,
            settings,
            store,
            library,
            sessions,
            runtimes: HashMap::new(),
            windows: HashMap::new(),
            finishing: HashMap::new(),
            load_errors,
            local_offset,
            player: Player::default(),
            apps: Vec::new(),
            installed: Vec::new(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            mic_users: HashSet::new(),
            mic_changing: HashMap::new(),
            icons: HashMap::new(),
            dirty: HashSet::new(),
            save_task: None,
        }
    }

    pub fn app_icon(&self, app: &ar_graph::AppRef) -> Option<Arc<Image>> {
        self.icons.get(&crate::ui::app_key(app)).cloned()
    }

    /// Refreshes running apps and audio devices in the background every few
    /// seconds while the app runs.
    pub fn start_catalog_refresh(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let (apps, inputs, outputs) = cx
                    .background_spawn(async move {
                        (ar_capture::list_apps(), ar_capture::list_inputs(), ar_capture::list_outputs())
                    })
                    .await;
                let alive = this.update(cx, |s, cx| {
                    s.add_icons(&apps);
                    let calls = s.track_microphone(&apps);
                    let changed = s.inputs != inputs
                        || s.outputs != outputs
                        || s.apps.len() != apps.len()
                        || s.apps
                            .iter()
                            .zip(&apps)
                            .any(|(a, b)| a.app != b.app || a.playing != b.playing);
                    s.apps = apps;
                    s.inputs = inputs;
                    s.outputs = outputs;
                    if changed {
                        cx.notify();
                    }
                    calls
                });
                let Ok((started, stopped)) = alive else {
                    break;
                };
                if !started.is_empty() || !stopped.is_empty() {
                    cx.update(|cx| crate::call_prompt::microphone_changed(started, &stopped, cx));
                }
                cx.background_executor().timer(Duration::from_secs(3)).await;
            }
        })
        .detach();
        // Installed applications change rarely; icons are cached after the
        // first scan.
        cx.spawn(async move |this, cx| {
            loop {
                let installed = cx
                    .background_spawn(async move { ar_capture::list_installed_apps() })
                    .await;
                let alive = this.update(cx, |s, cx| {
                    s.add_icons(&installed);
                    let changed = s.installed.len() != installed.len()
                        || s.installed.iter().zip(&installed).any(|(a, b)| a.app != b.app);
                    s.installed = installed;
                    if changed {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(60)).await;
            }
        })
        .detach();
    }

    /// Apps that started and stopped using the microphone: a call starting
    /// or ending. A change counts once it holds for two refreshes, so an
    /// app that opens the microphone briefly (e.g. to list devices) does
    /// not raise a suggestion.
    fn track_microphone(&mut self, apps: &[ar_capture::AppInfo]) -> (Vec<ar_graph::AppRef>, Vec<String>) {
        const HOLD: u8 = 2;
        let now: HashMap<String, &ar_graph::AppRef> = apps
            .iter()
            .filter(|a| a.using_mic)
            .map(|a| (crate::ui::app_key(&a.app), &a.app))
            .collect();
        let differing: HashSet<String> = now
            .keys()
            .filter(|k| !self.mic_users.contains(*k))
            .chain(self.mic_users.iter().filter(|k| !now.contains_key(*k)))
            .cloned()
            .collect();
        self.mic_changing.retain(|k, _| differing.contains(k));
        let mut started = Vec::new();
        let mut stopped = Vec::new();
        for key in differing {
            let count = self.mic_changing.entry(key.clone()).or_default();
            *count += 1;
            if *count < HOLD {
                continue;
            }
            self.mic_changing.remove(&key);
            if let Some(app) = now.get(&key) {
                tracing::info!("{} started using the microphone", app.display_name);
                self.mic_users.insert(key);
                started.push((*app).clone());
            } else {
                tracing::info!("{key} stopped using the microphone");
                self.mic_users.remove(&key);
                stopped.push(key);
            }
        }
        (started, stopped)
    }

    fn add_icons(&mut self, apps: &[ar_capture::AppInfo]) {
        for a in apps {
            let key = crate::ui::app_key(&a.app);
            if let Some(png) = &a.icon_png
                && !self.icons.contains_key(&key)
            {
                self.icons
                    .insert(key, Arc::new(Image::from_bytes(ImageFormat::Png, png.to_vec())));
            }
        }
    }

    pub fn session(&self, id: SessionId) -> Option<&Session> {
        self.sessions.iter().find(|s| s.id == id)
    }

    pub fn is_running(&self, id: SessionId) -> bool {
        self.runtimes.contains_key(&id)
    }

    pub fn is_finishing(&self, id: SessionId) -> bool {
        self.finishing.contains_key(&id)
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub fn saving_count(&self) -> usize {
        self.finishing.len()
    }

    pub fn running_count(&self) -> usize {
        self.runtimes.len()
    }

    fn unique_name(&self, base: &str) -> String {
        if !self.sessions.iter().any(|s| s.name == base) {
            return base.to_string();
        }
        // With n sessions one of "base 2" … "base n+1" is free.
        (2..=self.sessions.len() + 1)
            .map(|n| format!("{base} {n}"))
            .find(|n| !self.sessions.iter().any(|s| &s.name == n))
            .expect("free name")
    }

    pub fn create_session(&mut self, cx: &mut Context<Self>) -> SessionId {
        let name = self.unique_name("New Session");
        let session = Session::new(name);
        let id = session.id;
        if let Err(e) = self.store.save(&session) {
            Self::notice(None, format!("Could not save session: {e}"), cx);
        }
        self.sessions.push(session);
        cx.notify();
        id
    }

    pub fn duplicate_session(&mut self, id: SessionId, cx: &mut Context<Self>) {
        let Some(src) = self.session(id) else { return };
        let name = self.unique_name(&format!("{} copy", src.name));
        let copy = src.duplicate(name);
        if let Err(e) = self.store.save(&copy) {
            Self::notice(None, format!("Could not save session: {e}"), cx);
        }
        self.sessions.push(copy);
        cx.notify();
    }

    /// Persist a new graph with fresh IDs before exposing it in the UI.
    pub fn add_session(&mut self, mut session: Session, cx: &mut Context<Self>) -> std::io::Result<SessionId> {
        session.name = self.unique_name(&session.name);
        self.store.save(&session)?;
        let id = session.id;
        self.sessions.push(session);
        cx.notify();
        Ok(id)
    }

    pub fn rename_session(&mut self, id: SessionId, name: &str, cx: &mut Context<Self>) {
        let name = name.trim().to_string();
        if name.is_empty() {
            return;
        }
        self.update_session(id, cx, |s| s.name = name);
        if let Some(w) = self.windows.get(&id) {
            let title = self.session(id).map(|s| s.name.clone()).unwrap_or_default();
            let _ = w.update(cx, |_, window, _| window.set_window_title(&title));
        }
    }

    pub fn delete_session(&mut self, id: SessionId, cx: &mut Context<Self>) {
        if self.is_running(id) || self.finishing.contains_key(&id) {
            return;
        }
        let Some(session) = self.sessions.iter().find(|s| s.id == id) else { return };
        if let Err(e) = self.library.retain_session_takes(id, &session.name) {
            Self::notice(None, format!("Could not preserve recording details: {e}"), cx);
            return;
        }
        if let Err(e) = self.store.delete(id) {
            Self::notice(None, format!("Could not delete session file: {e}"), cx);
            return;
        }
        if let Some(w) = self.windows.remove(&id) {
            let _ = w.update(cx, |_, window, _| window.remove_window());
        }
        self.sessions.retain(|s| s.id != id);
        let favorite = self.settings.favorites.remove(&id);
        if self.settings.quick_sessions.remove(&id) || favorite {
            self.save_settings(cx);
        }
        self.dirty.remove(&id);
        cx.notify();
    }

    /// Applies a change to a session and schedules saving it.
    pub fn update_session(&mut self, id: SessionId, cx: &mut Context<Self>, f: impl FnOnce(&mut Session)) {
        if let Some(s) = self.sessions.iter_mut().find(|s| s.id == id) {
            f(s);
            self.dirty.insert(id);
            self.schedule_save(cx);
            cx.notify();
        }
    }

    /// Structural edits are refused while the session runs.
    pub fn edit_graph(
        &mut self,
        id: SessionId,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Session) -> Result<(), GraphError>,
    ) -> Result<(), GraphError> {
        if self.is_running(id) {
            return Err(GraphError::SessionRunning);
        }
        let mut result = Ok(());
        self.update_session(id, cx, |s| result = f(s));
        result
    }

    /// Updates block parameters; applied live when the session runs.
    pub fn set_block_kind(&mut self, session: SessionId, block: BlockId, kind: BlockKind, cx: &mut Context<Self>) {
        if let Some(rt) = self.runtimes.get(&session) {
            rt.set_params(block, &kind);
        }
        self.update_session(session, cx, |s| {
            if let Some(b) = s.block_mut(block) {
                b.kind = kind;
            }
        });
    }

    pub fn set_block_enabled(&mut self, session: SessionId, block: BlockId, enabled: bool, cx: &mut Context<Self>) {
        if let Some(rt) = self.runtimes.get(&session) {
            rt.set_enabled(block, enabled);
        }
        self.update_session(session, cx, |s| {
            if let Some(b) = s.block_mut(block) {
                b.enabled = enabled;
            }
        });
    }

    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        self.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(500)).await;
            let _ = this.update(cx, AppState::flush_saves);
        }));
    }

    pub fn flush_saves(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<SessionId> = self.dirty.drain().collect();
        for id in ids {
            if let Some(s) = self.session(id)
                && let Err(e) = self.store.save(s)
            {
                Self::notice(Some(id), format!("Could not save session: {e}"), cx);
            }
        }
    }

    pub fn save_settings(&mut self, cx: &mut Context<Self>) {
        if let Err(e) = self.settings.save(&self.paths) {
            Self::notice(None, format!("Could not save settings: {e}"), cx);
        }
        cx.notify();
    }

    pub fn notice(session: Option<SessionId>, msg: String, cx: &mut Context<Self>) {
        cx.emit(AppEvent::Notice(session, msg));
    }

    pub fn start_session(&mut self, id: SessionId, cx: &mut Context<Self>) {
        if self.is_running(id) || self.finishing.contains_key(&id) {
            return;
        }
        self.flush_saves(cx);
        let Some(session) = self.session(id).cloned() else {
            return;
        };
        #[cfg(sparkle)]
        if !crate::updates::begin_session(cx) {
            return;
        }
        let opts = StartOptions {
            default_folder: self.settings.recordings_folder.clone(),
            local_offset: self.local_offset,
        };
        // Problems with single modules show on the modules; the session
        // itself always starts.
        self.runtimes.insert(id, SessionRuntime::start(&session, &opts));
        cx.notify();
    }

    pub fn set_paused(&mut self, id: SessionId, paused: bool, cx: &mut Context<Self>) {
        if let Some(rt) = self.runtimes.get(&id) {
            rt.set_paused(paused);
            cx.notify();
        }
    }

    pub fn stop_session(&mut self, id: SessionId, cx: &mut Context<Self>) {
        let Some(rt) = self.runtimes.remove(&id) else {
            return;
        };
        cx.notify();
        // Keep ownership of the result in AppState until the library has
        // indexed it, including when Quit immediately follows Stop.
        let (send, receive) = mpsc::channel();
        self.finishing.insert(id, receive);
        let task = cx.background_spawn(async move {
            let _ = send.send(rt.stop());
        });
        cx.spawn(async move |this, cx| {
            task.await;
            let _ = this.update(cx, |state, cx| {
                if let Some(receive) = state.finishing.remove(&id) {
                    for f in receive.recv().unwrap_or_default() {
                        if let Some(err) = &f.error {
                            Self::notice(Some(f.session_id), err.clone(), cx);
                        }
                        state.add_recording(f);
                    }
                    #[cfg(sparkle)]
                    crate::updates::end_session(cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn add_recording(&mut self, f: FinishedRecording) {
        self.library.add(
            RecordingEntry {
                id: f.id,
                session_id: f.session_id,
                path: f.path,
                started_at: f.started_at,
                duration_ms: Some(f.duration_ms),
                format: f.format,
                channels: f.channels,
                metadata: RecordingMetadata {
                    session_name: f.session_name,
                    applications: f.applications,
                    ..Default::default()
                },
                status: RecordingStatus::Complete,
                error: f.error,
            },
            &f.peaks,
        );
    }

    /// Stops every session synchronously (used when quitting).
    pub fn stop_all_blocking(&mut self) {
        for (_, rt) in std::mem::take(&mut self.runtimes) {
            for f in rt.stop() {
                self.add_recording(f);
            }
        }
        for (_, receive) in std::mem::take(&mut self.finishing) {
            for f in receive.recv().unwrap_or_default() {
                self.add_recording(f);
            }
        }
    }
}
