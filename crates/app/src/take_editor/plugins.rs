//! Own the live processors for one edit window. A native editor borrows its
//! slot's processor. Opening and closing it must not rebuild the audio graph.
use super::*;
use crate::vst::{Events, LiveHost};
use ar_library::edits::VstPlugin;
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(any(target_os = "macos", target_os = "windows"))]
use crate::vst::embedded::Embedded;

#[cfg(any(target_os = "macos", target_os = "windows"))]
mod native;

enum Host {
    Remote(Arc<LiveHost>),
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    Local(Arc<Embedded>),
}

impl Host {
    fn stopped(&self) -> bool {
        match self {
            Self::Remote(h) => h.is_stopped(),
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            Self::Local(h) => h.is_stopped(),
        }
    }

    fn audio(&self) -> Arc<dyn crate::audition::Plugin> {
        match self {
            Self::Remote(h) => h.clone(),
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            Self::Local(h) => h.clone(),
        }
    }

    fn remote(&self) -> Option<&Arc<LiveHost>> {
        match self {
            Self::Remote(h) => Some(h),
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            Self::Local(_) => None,
        }
    }
}

struct Slot {
    saved: VstPlugin,
    host: Host,
    has_editor: bool,
}

impl Slot {
    fn load(saved: VstPlugin, cancel: &AtomicBool) -> Result<Self, String> {
        let host = Arc::new(LiveHost::launch(&saved, cancel)?);
        let has_editor = host.poll()?.has_editor;
        Ok(Self {
            saved,
            host: Host::Remote(host),
            has_editor,
        })
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        match &self.host {
            Host::Remote(host) => host.terminate(),
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            Host::Local(host) => host.terminate(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Opening,
    Open,
    Closing,
    ClosingEditor,
}

#[derive(Default)]
pub(super) struct Plugins {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    pub native: native::Panel,
    slots: Vec<Option<Slot>>,
    pub phase: Option<Phase>,
    pub unsaved: Option<VstPlugin>,
    pub compare: bool,
    pub show_after_load: bool,
    pub resume: bool,
}

fn active(fx: &Effect) -> Option<&VstPlugin> {
    if let EffectKind::Vst3(p) = &fx.kind
        && fx.enabled
    {
        Some(p)
    } else {
        None
    }
}

impl Plugins {
    pub fn editing(&self) -> bool {
        self.phase.is_some() || self.unsaved.is_some()
    }

    pub fn supports_editor(&self, index: usize) -> Option<bool> {
        self.slots.get(index)?.as_ref().map(|s| s.has_editor)
    }

    pub fn loaded(&self, timeline: &Timeline) -> bool {
        timeline.effects.iter().enumerate().all(|(i, e)| {
            active(e).is_none()
                || self
                    .slots
                    .get(i)
                    .and_then(Option::as_ref)
                    .is_some_and(|s| !s.host.stopped())
        })
    }

    pub fn hosts(&self) -> Vec<Option<Arc<dyn crate::audition::Plugin>>> {
        self.slots
            .iter()
            .map(|s| s.as_ref().map(|slot| slot.host.audio()))
            .collect()
    }

    /// Keep a distinct instance per occurrence, even for identical presets.
    /// Drop removed, bypassed and changed instances. Undoing a preset change
    /// must never audition the newer settings.
    fn reconcile(&mut self, timeline: &Timeline) -> Vec<(usize, VstPlugin)> {
        let mut old = std::mem::take(&mut self.slots);
        let mut missing = Vec::new();
        for (i, e) in timeline.effects.iter().enumerate() {
            let slot = active(e).and_then(|plugin| {
                let found = old.iter_mut().find(|s| {
                    s.as_ref()
                        .is_some_and(|s| s.saved == *plugin && !s.host.stopped())
                });
                if let Some(slot) = found {
                    slot.take()
                } else {
                    missing.push((i, plugin.clone()));
                    None
                }
            });
            self.slots.push(slot);
        }
        missing
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

pub(super) fn uses_vst(timeline: &Timeline) -> bool {
    timeline.effects.iter().any(|e| active(e).is_some())
}

impl TakeEditor {
    pub(super) fn prepare_hosts(&mut self, cx: &mut Context<Self>) {
        let Some(h) = &self.history else { return };
        let missing = self.rack.live.reconcile(&h.now.timeline);
        let show = std::mem::take(&mut self.rack.live.show_after_load);
        let resume = std::mem::take(&mut self.rack.live.resume);
        if missing.is_empty() {
            return;
        }
        let flag = Arc::new(AtomicBool::new(false));
        self.rack.job = Some(flag.clone());
        self.busy = Some("Loading plug-ins…");
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if crate::editor_process::is_editor() {
            Self::load_native(missing, flag, show, resume, cx);
            return;
        }
        let job = cx.background_spawn(async move {
            let mut loaded = Vec::new();
            for (index, plugin) in missing {
                if flag.load(Ordering::Acquire) {
                    break;
                }
                loaded.push((index, Slot::load(plugin, &flag)?));
            }
            Ok::<_, String>(loaded)
        });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                if !this.finish_job(cx) {
                    return;
                }
                match result {
                    Ok(loaded) => {
                        for (index, slot) in loaded {
                            this.rack.live.slots[index] = Some(slot);
                        }
                        this.hosts_ready(show, resume, cx);
                    }
                    Err(e) => this.error = Some(format!("Cannot load plug-in. {e}")),
                }
            });
        })
        .detach();
    }

    fn hosts_ready(&mut self, show: bool, resume: bool, cx: &mut Context<Self>) {
        if show && self.rack.live.supports_editor(self.rack.index) == Some(true) {
            self.configure(cx);
        }
        if resume && !AppState::global(cx).read(cx).player.any_playing() {
            self.play(cx);
        }
    }

    /// Closing the parent window must not throw away the latest gestures.
    pub(super) fn close_after_save(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.rack.live.editing() {
            return false;
        }
        stop(self.preview, cx);
        if self.rack.live.unsaved.is_some() {
            self.rack.open = true;
        } else {
            self.rack.live.phase = Some(Phase::ClosingEditor);
        }
        cx.notify();
        true
    }

    pub(super) fn configure(&mut self, cx: &mut Context<Self>) {
        if self.busy.is_some() || self.rack.dirty() {
            return;
        }
        let index = self.rack.index;
        let live = &mut self.rack.live;
        if live.phase == Some(Phase::Open) {
            live.phase = Some(Phase::Closing);
            cx.notify();
            return;
        }
        if live.editing() {
            return;
        }
        let Some(slot) = live.slots.get(index).and_then(Option::as_ref) else { return };
        if !slot.has_editor {
            return;
        }
        let host = slot.host.remote().cloned();
        live.phase = Some(Phase::Opening);
        self.error = None;
        self.message = None;
        cx.notify();
        let Some(host) = host else {
            self.rack.open = true;
            return;
        };
        // Window commands and polling share the socket with the decoder.
        // Never hold the GPUI thread while waiting for third-party code.
        cx.spawn(async move |this, cx| {
            let mut command = Phase::Opening;
            loop {
                let client = host.clone();
                let result = cx
                    .background_spawn(async move {
                        match command {
                            Phase::Opening => client.open()?,
                            Phase::Closing | Phase::ClosingEditor => client.close()?,
                            Phase::Open => {}
                        }
                        client.poll()
                    })
                    .await;
                let next = this.update(cx, |this, cx| {
                    if !this.rack.live.editing()
                        || this.history.is_none()
                        || !this
                            .rack
                            .live
                            .slots
                            .get(index)
                            .and_then(Option::as_ref)
                            .and_then(|slot| slot.host.remote())
                            .is_some_and(|current| Arc::ptr_eq(current, &host))
                    {
                        return None;
                    }
                    match result {
                        Ok(events) => this.plugin_events(index, events, cx),
                        Err(error) if command == Phase::Opening && !host.is_stopped() => {
                            // A working processor can lack a usable native view.
                            this.rack.live.phase = None;
                            this.error = Some(error);
                            cx.notify();
                        }
                        Err(error) => this.plugin_failed(error, cx),
                    }
                    this.rack.live.phase
                });
                let Ok(Some(next)) = next else { break };
                cx.background_executor().timer(Duration::from_millis(32)).await;
                command = next;
            }
        })
        .detach();
    }

    fn plugin_events(&mut self, index: usize, events: Events, cx: &mut Context<Self>) {
        if events.toggle {
            self.play(cx);
        }
        if events.open {
            if self.rack.live.phase == Some(Phase::Opening) {
                self.rack.live.phase = Some(Phase::Open);
                cx.notify();
            }
            return;
        }
        let Some(state) = events.state else {
            self.plugin_failed("The plug-in closed without returning its settings.".into(), cx);
            return;
        };
        self.store_plugin(index, state, cx);
    }

    fn store_plugin(&mut self, index: usize, state: String, cx: &mut Context<Self>) {
        let closing_editor = self.rack.live.phase.take() == Some(Phase::ClosingEditor);
        let compared = std::mem::take(&mut self.rack.live.compare);
        let Some(slot) = self.rack.live.slots.get(index).and_then(Option::as_ref) else { return };
        if slot.saved.state != state {
            self.rack.live.unsaved = Some(VstPlugin {
                path: slot.saved.path.clone(),
                state,
            });
            self.save_plugin(cx);
        }
        if closing_editor && self.rack.live.unsaved.is_none() {
            stop(self.preview, cx);
            if let Some(EditorWindow { handle, .. }) = cx.global_mut::<Windows>().0.remove(&self.id) {
                let _ = handle.update(cx, |_, window, _| window.remove_window());
            }
        } else if compared {
            self.restart_preview(cx);
        }
        cx.notify();
    }

    /// The helper delivers each preset once. Retain it until the index write
    /// succeeds, even when the close was requested by the parent window.
    pub(super) fn save_plugin(&mut self, cx: &mut Context<Self>) {
        let Some(plugin) = &self.rack.live.unsaved else { return };
        let Some(h) = &self.history else { return };
        let index = self.rack.index;
        let mut effects = h.now.timeline.effects.clone();
        let Some(fx) = effects.get_mut(index) else { return };
        fx.kind = EffectKind::Vst3(plugin.clone());
        if self.save_change(Change::Effects(effects), cx) {
            if let Some(plugin) = self.rack.live.unsaved.take()
                && let Some(slot) = self.rack.live.slots.get_mut(index).and_then(Option::as_mut)
            {
                slot.saved = plugin;
            }
        } else {
            self.rack.open = true;
        }
        cx.notify();
    }

    pub(super) fn discard_plugin(&mut self, cx: &mut Context<Self>) {
        if self.rack.live.unsaved.take().is_none() {
            return;
        }
        stop(self.preview, cx);
        self.rack.live.slots[self.rack.index] = None;
        self.rebuild(cx);
        cx.notify();
    }

    fn plugin_failed(&mut self, error: String, cx: &mut Context<Self>) {
        stop(self.preview, cx);
        self.rack.live.clear();
        self.error = Some(error);
        cx.notify();
    }

    pub(super) fn compare_plugin(&mut self, cx: &mut Context<Self>) {
        if self.rack.live.phase == Some(Phase::Open) {
            self.rack.live.compare = !self.rack.live.compare;
            self.restart_preview(cx);
            cx.notify();
        }
    }

    pub(super) fn toggle_repeat(&mut self, cx: &mut Context<Self>) {
        self.repeat = !self.repeat;
        self.restart_preview(cx);
        cx.notify();
    }

    fn restart_preview(&mut self, cx: &mut Context<Self>) {
        if self.pause_preview(cx) {
            self.play(cx);
        }
    }
}
