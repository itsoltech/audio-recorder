//! Built-in effects can use a rendered cache. When VST3 effects are enabled,
//! playback streams through their live instances and export renders offline.
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;
use parameters::{Changed, Parameters};

pub(super) struct Controls {
    pub view: Entity<Parameters>,
    dirty: bool,
    preview: Option<tempfile::NamedTempFile>,
    _subscription: Subscription,
}

#[derive(Default)]
pub(super) struct Rack {
    pub open: bool,
    pub live: plugins::Plugins,
    pub index: usize,
    pub controls: Option<Controls>,
    pub cache: Option<Arc<tempfile::NamedTempFile>>,
    pub plugins: Vec<PathBuf>,
    pub job: Option<Arc<AtomicBool>>,
    pub scroll: ScrollHandle,
    trusted: HashSet<PathBuf>,
}

impl Drop for Rack {
    fn drop(&mut self) {
        self.stop_work();
    }
}

impl Rack {
    pub fn dirty(&self) -> bool {
        self.controls.as_ref().is_some_and(|c| c.dirty)
    }

    pub fn stop_work(&self) {
        if let Some(flag) = &self.job {
            flag.store(true, Ordering::Release);
        }
    }

    pub fn ready(&self, timeline: &Timeline) -> bool {
        self.cache.is_some()
            || !timeline.effects.iter().any(|e| e.enabled)
            || (plugins::uses_vst(timeline) && self.live.loaded(timeline))
    }

    pub fn audio(&self, path: &Path, timeline: &Timeline) -> Option<(PathBuf, Timeline)> {
        if !self.ready(timeline) || self.dirty() || self.live.editing() {
            return None;
        }
        Some(if let Some(cache) = &self.cache {
            (cache.path().to_owned(), Timeline::new(timeline.frames()))
        } else {
            (path.to_owned(), timeline.clone())
        })
    }

    pub fn playable(&self, timeline: &Timeline) -> bool {
        self.ready(timeline) && (!self.dirty() || timeline.effects.get(self.index).is_some_and(|e| e.enabled))
    }

    pub fn preview_audio(&self, path: &Path, timeline: &Timeline) -> Option<(PathBuf, Timeline)> {
        if let Some(c) = &self.controls
            && c.dirty
        {
            let file = c.preview.as_ref()?;
            return Some((file.path().to_owned(), Timeline::new(timeline.frames())));
        }
        self.audio(path, timeline)
    }

    pub fn pending<'a>(&'a self, timeline: &'a Timeline) -> impl Iterator<Item = &'a PathBuf> {
        timeline.effects.iter().filter_map(|e| match &e.kind {
            EffectKind::Vst3(p) if e.enabled && !self.trusted.contains(&p.path) => Some(&p.path),
            _ => None,
        })
    }
}

impl TakeEditor {
    pub(super) fn scan_plugins(cx: &mut Context<Self>) {
        let scan = cx.background_spawn(async { crate::vst::discover() });
        cx.spawn(async move |this, cx| {
            let plugins = scan.await;
            let _ = this.update(cx, |this, cx| {
                this.rack.plugins = plugins;
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn sync_controls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.rack.open || self.rack.controls.is_some() {
            return;
        }
        let Some(h) = &self.history else { return };
        let Some(Effect {
            kind: EffectKind::Block(kind),
            ..
        }) = h.now.timeline.effects.get(self.rack.index)
        else {
            return;
        };
        let view = cx.new(|cx| Parameters::new(kind.clone(), window, cx));
        let subscription = cx.subscribe(&view, |this, view, _: &Changed, cx| {
            if let Some(c) = &mut this.rack.controls
                && c.view == view
            {
                c.dirty = true;
                c.preview = None;
                stop(this.preview, cx);
                cx.notify();
            }
        });
        self.rack.controls = Some(Controls {
            view,
            dirty: false,
            preview: None,
            _subscription: subscription,
        });
    }

    pub(super) fn load_selected(&mut self, cx: &mut Context<Self>) {
        if self.busy.is_some() || self.rack.live.editing() {
            return;
        }
        self.rack.live.show_after_load = true;
        self.process_again(cx);
    }

    pub(super) fn process_again(&mut self, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let Some(h) = &self.history else { return };
        // Explicit consent is scoped to one plug-in and this editor window.
        let next = self.rack.pending(&h.now.timeline).next().cloned();
        if let Some(path) = next {
            self.rack.trusted.insert(path);
        }
        self.rebuild(cx);
        cx.notify();
    }

    pub(super) fn rebuild(&mut self, cx: &mut Context<Self>) {
        self.rack.cache = None;
        self.refresh(cx);
        let Some(h) = &self.history else { return };
        let timeline = &h.now.timeline;
        self.rack.index = self.rack.index.min(timeline.effects.len().saturating_sub(1));
        let live = plugins::uses_vst(timeline);
        if !live {
            self.rack.live.clear();
            if self.rack.ready(timeline) {
                return;
            }
        }
        self.error = None;
        self.message = None;
        if self.rack.pending(timeline).next().is_some() {
            self.rack.live.clear();
            return;
        }
        if live {
            self.prepare_hosts(cx);
            return;
        }
        self.render_effects(timeline.clone(), false, cx);
    }

    pub(super) fn preview_draft(&mut self, cx: &mut Context<Self>) {
        let Some(h) = &self.history else { return };
        if self.busy.is_some() || !self.rack.playable(&h.now.timeline) {
            return;
        }
        let Some(c) = &self.rack.controls else { return };
        let mut timeline = h.now.timeline.clone();
        timeline.effects[self.rack.index].kind = EffectKind::Block(c.view.read(cx).value());
        self.error = None;
        self.message = None;
        self.render_effects(timeline, true, cx);
        cx.notify();
    }

    pub(super) fn apply_draft(&mut self, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let Some(mut ctrl) = self.rack.controls.take() else { return };
        let block = ctrl.view.read(cx).value();
        self.modify(|fx, i| fx[i].kind = EffectKind::Block(block), cx);
        if self.error.is_none() {
            ctrl.dirty = false;
            ctrl.preview = None;
        }
        // Preserve the selected EQ band across Apply.
        self.rack.controls = Some(ctrl);
    }

    fn render_effects(&mut self, timeline: Timeline, draft: bool, cx: &mut Context<Self>) {
        let Some(entry) = AppState::global(cx).read(cx).library.get(self.id) else { return };
        let path = entry.path.clone();
        let draft_kind = draft.then(|| timeline.effects[self.rack.index].kind.clone());
        let frames = timeline.frames();
        let cancel = Arc::new(AtomicBool::new(false));
        self.rack.job = Some(cancel.clone());
        self.busy = Some(if draft { "Preparing preview…" } else { "Processing effects…" });
        let job = cx.background_spawn(async move { crate::effects::render(&path, &timeline, &cancel) });
        cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |this, cx| {
                if !this.finish_job(cx) {
                    return;
                }
                if let Some(kind) = draft_kind {
                    let Some(c) = &mut this.rack.controls else { return };
                    if !c.dirty || kind != EffectKind::Block(c.view.read(cx).value()) {
                        return;
                    }
                    match result {
                        Ok(rendered) => {
                            c.preview = Some(rendered.file);
                            this.play(cx);
                        }
                        Err(e) => this.error = Some(format!("Cannot preview settings. {e}")),
                    }
                    return;
                }
                match result {
                    Ok(rendered) => {
                        this.rack.cache = Some(Arc::new(rendered.file));
                        this.waveform
                            .update(cx, |wave, cx| wave.set_audio(frames, Arc::new(rendered.peaks), cx));
                    }
                    Err(e) => {
                        this.error = Some(format!("Cannot process effects. {e}"));
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn finish_job(&mut self, cx: &mut Context<Self>) -> bool {
        self.busy = None;
        cx.notify();
        let cancelled = self
            .rack
            .job
            .take()
            .is_none_or(|flag| flag.load(Ordering::Acquire));
        if self.history.is_none() {
            return false;
        }
        if cancelled {
            self.message = Some("Cancelled.".into());
        }
        !cancelled
    }

    pub(super) fn modify(&mut self, action: impl FnOnce(&mut Vec<Effect>, usize), cx: &mut Context<Self>) {
        let Some(h) = &self.history else { return };
        if self.busy.is_some() || self.rack.index >= h.now.timeline.effects.len() {
            return;
        }
        let mut effects = h.now.timeline.effects.clone();
        action(&mut effects, self.rack.index);
        self.change(Change::Effects(effects), cx);
    }

    pub(super) fn move_effect(&mut self, up: bool, cx: &mut Context<Self>) {
        if self.busy.is_some() || self.rack.live.editing() {
            return;
        }
        let index = self.rack.index;
        let to = if up { index.saturating_sub(1) } else { index + 1 };
        if self
            .history
            .as_ref()
            .is_some_and(|h| to < h.now.timeline.effects.len())
        {
            self.modify(|fx, i| fx.swap(i, to), cx);
            if self.error.is_none() {
                self.rack.index = to;
                self.rack.scroll.scroll_to_item(to);
            }
        }
    }

    pub(super) fn add_effect(&mut self, kind: EffectKind, cx: &mut Context<Self>) {
        let Some(h) = &self.history else { return };
        if self.busy.is_some() || self.rack.dirty() || self.rack.live.editing() {
            return;
        }
        if let EffectKind::Vst3(p) = &kind {
            self.rack.trusted.insert(p.path.clone());
            self.rack.live.show_after_load = true;
            self.rack.live.resume = AppState::global(cx).read(cx).player.is_playing(self.preview);
        }
        let mut effects = h.now.timeline.effects.clone();
        let index = effects.len();
        effects.push(Effect {
            kind,
            enabled: true,
            range: h.now.selection.clone(),
        });
        self.change(Change::Effects(effects), cx);
        if self.error.is_some() {
            self.rack.live.show_after_load = false;
            self.rack.live.resume = false;
        } else {
            // Normalize also adds an effect when the panel is closed.
            // Only the toolbar or its shortcut should expand it.
            self.rack.index = index;
            self.rack.scroll.scroll_to_item(index);
        }
    }
}

#[cfg(test)]
mod tests {
    use ar_library::edits::VstPlugin;

    use super::{Arc, Edit, Effect, EffectKind, Path, PathBuf, Rack, Result, Timeline};

    #[test]
    fn reopening_needs_consent_and_render_before_using_audio() -> Result<()> {
        let path = Path::new("source.wav");
        let plugin = PathBuf::from("Demo.vst3");
        let mut rack = Rack::default();
        let mut timeline = Timeline::new(240);
        timeline
            .apply(20..60, Edit::Cut)
            .map_err(std::io::Error::other)?;
        timeline.effects.push(Effect {
            enabled: true,
            range: None,
            kind: EffectKind::Vst3(VstPlugin {
                path: plugin.clone(),
                state: String::new(),
            }),
        });
        assert_eq!(rack.pending(&timeline).next(), Some(&plugin));
        assert!(rack.audio(path, &timeline).is_none());
        rack.trusted.insert(plugin);
        assert!(rack.pending(&timeline).next().is_none());
        assert!(rack.preview_audio(path, &timeline).is_none());
        let cache = Arc::new(tempfile::NamedTempFile::new()?);
        rack.cache = Some(cache.clone());
        // A rendered take already contains the cut. Don't apply it twice.
        let expected = Some((cache.path().to_owned(), Timeline::new(200)));
        assert_eq!(rack.audio(path, &timeline), expected);
        assert_eq!(rack.preview_audio(path, &timeline), expected);
        let reopened = Rack::default();
        timeline.effects[0].enabled = false;
        assert!(reopened.pending(&timeline).next().is_none());
        assert_eq!(reopened.audio(path, &timeline), Some((path.to_owned(), timeline)));
        Ok(())
    }
}
