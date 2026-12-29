//! One non-destructive edit window per recording. Library playback always
//! uses the original. The editor previews the same timeline as export.
mod history;
mod parameters;
mod plugins;
mod rack;
mod rack_view;
mod view;

use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ar_graph::RecordFormat;
use ar_library::edits::{Edit, Effect, EffectKind, Timeline};
use gpui_kit::component::TitleBar;
use gpui_kit::*;
use uuid::Uuid;

use crate::edit_audio;
use crate::edit_waveform::{EditWaveform, WaveEvent};
use crate::state::AppState;
use history::{Change, History};

const RATE: u64 = ar_engine::SAMPLE_RATE as u64;
const BAR: f32 = 48.;

#[derive(Default)]
struct Windows(HashMap<Uuid, EditorWindow>);
struct EditorWindow {
    handle: AnyWindowHandle,
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    view: WeakEntity<TakeEditor>,
}
impl Global for Windows {}

pub fn open(id: Uuid, cx: &mut App) {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if crate::editor_process::open(id, cx) {
        return;
    }
    open_local(id, cx);
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub(crate) fn request_close(id: Uuid, cx: &mut App) {
    let Some(editor) = cx
        .try_global::<Windows>()
        .and_then(|w| w.0.get(&id).map(|w| w.view.clone()))
    else {
        return;
    };
    if editor.update(cx, TakeEditor::close_after_save).unwrap_or(false) {
        return;
    }
    if let Some(preview) = editor.upgrade().map(|view| view.read(cx).preview) {
        stop(preview, cx);
    }
    if let Some(EditorWindow { handle, .. }) = cx.global_mut::<Windows>().0.remove(&id) {
        let _ = handle.update(cx, |_, w, _| w.remove_window());
    }
}

pub(crate) fn open_local(id: Uuid, cx: &mut App) {
    if let Some(handle) = cx
        .try_global::<Windows>()
        .and_then(|w| w.0.get(&id).map(|w| w.handle))
        && handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let state = AppState::global(cx);
    let Some(entry) = state.read(cx).library.get(id) else { return };
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some(format!("Audio Recorder — Edit {}", entry.title()).into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(14.), px((BAR - 14.) / 2.))),
        }),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1100.), px(740.)), cx))),
        window_min_size: Some(size(px(940.), px(630.))),
        ..TitleBar::window_options()
    };
    let path = entry.path.clone();
    let result = open_window(options, cx, |window, cx| {
        let preview = Uuid::new_v4();
        let editor = cx.new(|cx| TakeEditor::new(id, preview, path, window, cx));
        let weak = editor.downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            if weak.update(cx, TakeEditor::close_after_save).unwrap_or(false) {
                return false;
            }
            cx.global_mut::<Windows>().0.remove(&id);
            stop(preview, cx);
            true
        });
        editor
    });
    match result {
        Ok((handle, view)) => {
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            drop(view);
            cx.default_global::<Windows>().0.insert(
                id,
                EditorWindow {
                    handle,
                    #[cfg(any(target_os = "macos", target_os = "windows"))]
                    view: view.downgrade(),
                },
            );
        }
        Err(error) => tracing::error!("opening recording editor: {error}"),
    }
}

fn stop(id: Uuid, cx: &mut App) {
    let state = AppState::global(cx);
    if state.read(cx).player.is_active(id) {
        state.update(cx, |s, cx| {
            s.player.stop();
            cx.notify();
        });
    }
}

struct TakeEditor {
    id: Uuid,
    preview: Uuid,
    focus: FocusHandle,
    waveform: Entity<EditWaveform>,
    source: Arc<Vec<(f32, f32)>>,
    history: Option<History>,
    rack: rack::Rack,
    tick: Option<Task<()>>,
    busy: Option<&'static str>,
    error: Option<String>,
    message: Option<String>,
    export_selection: bool,
    repeat: bool,
    format: RecordFormat,
    _subs: Vec<Subscription>,
}

impl TakeEditor {
    fn new(id: Uuid, preview: Uuid, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let waveform = cx.new(EditWaveform::new);
        let state = AppState::global(cx);
        let subs = vec![
            cx.subscribe(&waveform, |this, _, ev: &WaveEvent, cx| match ev {
                WaveEvent::Seek(at) => this.seek(*at, cx),
                WaveEvent::Select(selection) => {
                    let at = selection
                        .as_ref()
                        .map_or_else(|| this.history.as_ref().map_or(0, |h| h.now.cursor), |r| r.start);
                    this.select(selection.clone(), at, cx);
                }
                WaveEvent::Zoom => cx.notify(),
            }),
            cx.observe(&state, |this, s, cx| {
                if s.read(cx).library.get(this.id).is_none() {
                    stop(this.preview, cx);
                    this.history = None;
                    this.rack.stop_work();
                    this.rack.live.clear();
                    this.rack.cache = None;
                    this.error = Some("This recording was removed from the library.".into());
                }
                cx.notify();
            }),
        ];
        let mut this = Self {
            id,
            preview,
            focus,
            waveform,
            source: Arc::default(),
            history: None,
            rack: rack::Rack::default(),
            tick: None,
            busy: None,
            error: None,
            message: None,
            export_selection: false,
            repeat: false,
            format: RecordFormat::Wav { bits: 24 },
            _subs: subs,
        };
        Self::scan_plugins(cx);
        this.load(path, cx);
        this
    }

    fn load(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.busy = Some("Reading audio…");
        self.error = None;
        let analysis = cx.background_spawn(async move { edit_audio::analyze(&path, None) });
        cx.spawn(async move |this, cx| {
            let result = analysis.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = None;
                let state = AppState::global(cx);
                let Some(entry) = state.read(cx).library.get(this.id) else { return };
                match result {
                    Ok(audio) if audio.frames > 0 => {
                        this.source = Arc::new(audio.peaks);
                        let timeline = entry
                            .metadata
                            .edits
                            .clone()
                            .unwrap_or_else(|| Timeline::new(audio.frames));
                        if timeline.source_frames() == audio.frames && timeline.validate().is_ok() {
                            this.rack.open = !timeline.effects.is_empty();
                            this.history = Some(History::new(timeline));
                            this.rebuild(cx);
                        } else {
                            this.error = Some(
                                "Saved edits do not match this audio. Restore the original file and retry.".into(),
                            );
                        }
                    }
                    Ok(_) => this.error = Some("This recording contains no audio.".into()),
                    Err(e) => this.error = Some(format!("Cannot open this recording. {e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh(&self, cx: &mut Context<Self>) {
        let Some(h) = &self.history else { return };
        let now = &h.now;
        let peaks = if now.saved().is_some() {
            Arc::new(history::overview(&now.timeline, &self.source))
        } else {
            self.source.clone()
        };
        self.waveform.update(cx, |wave, cx| {
            wave.set_audio(now.timeline.frames(), peaks, cx);
            wave.set_selection(now.selection.clone(), cx);
            wave.set_cursor(now.cursor, cx);
        });
    }

    fn seek(&mut self, at: u64, cx: &mut Context<Self>) {
        let playing = AppState::global(cx).read(cx).player.is_playing(self.preview);
        self.select(None, at, cx);
        if playing {
            self.play(cx);
        }
    }

    fn select(&mut self, selection: Option<Range<u64>>, cursor: u64, cx: &mut Context<Self>) {
        let Some(h) = &mut self.history else { return };
        stop(self.preview, cx);
        let end = h.now.timeline.frames();
        h.now.selection = selection.filter(|r| !r.is_empty() && r.end <= end);
        h.now.cursor = cursor.min(end);
        self.export_selection &= h.now.selection.is_some();
        self.waveform.update(cx, |wave, cx| {
            wave.set_selection(h.now.selection.clone(), cx);
            wave.set_cursor(h.now.cursor, cx);
        });
        cx.notify();
    }

    fn change(&mut self, change: Change, cx: &mut Context<Self>) {
        if self.busy.is_some() || self.rack.live.editing() {
            return;
        }
        stop(self.preview, cx);
        if self.save_change(change, cx) {
            self.rack.controls = None;
            self.rebuild(cx);
        }
        cx.notify();
    }

    fn save_change(&mut self, change: Change, cx: &mut Context<Self>) -> bool {
        let Some(h) = &mut self.history else { return false };
        let result = h.change(change, |project| {
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            if crate::editor_process::is_editor() {
                crate::editor_process::save(project, cx).map_err(|e| format!("Cannot save edits. {e}"))?;
                AppState::global(cx).update(cx, |s, cx| {
                    if let Some(entry) = s.library.items.iter_mut().find(|r| r.id == self.id) {
                        entry.metadata.edits = project.cloned();
                    }
                    cx.notify();
                });
                return Ok(());
            }
            AppState::global(cx).update(cx, |s, cx| {
                s.library
                    .update_metadata(self.id, |m| m.edits = project.cloned())
                    .map_err(|e| format!("Cannot save edits. {e}"))?;
                cx.notify();
                Ok(())
            })
        });
        self.message = None;
        self.error = result.err();
        self.export_selection &= h.now.selection.is_some();
        self.error.is_none()
    }

    fn pause_preview(&mut self, cx: &mut Context<Self>) -> bool {
        let state = AppState::global(cx);
        let player = &state.read(cx).player;
        if !player.is_playing(self.preview) {
            return false;
        }
        if let Some(h) = &mut self.history
            && let Some(t) = player.position(self.preview)
        {
            h.now.cursor = to_frame(t).min(h.now.range().end);
            self.waveform.update(cx, |w, cx| w.set_cursor(h.now.cursor, cx));
        }
        stop(self.preview, cx);
        true
    }

    fn play(&mut self, cx: &mut Context<Self>) {
        if self.pause_preview(cx) {
            return;
        }
        let Some(h) = &mut self.history else { return };
        let state = AppState::global(cx);
        let Some(entry) = state.read(cx).library.get(self.id) else { return };
        if self.busy.is_some() || !self.rack.playable(&h.now.timeline) {
            return;
        }
        let range = h.now.range();
        let start = if range.contains(&h.now.cursor) { h.now.cursor } else { range.start };
        let repeat = self.repeat.then_some(range.clone());
        let decoder = if plugins::uses_vst(&h.now.timeline) {
            let mut timeline = h.now.timeline.clone();
            if self.rack.live.compare {
                timeline.effects[self.rack.index].enabled = false;
            }
            if let Some(ctrl) = &self.rack.controls
                && self.rack.dirty()
            {
                timeline.effects[self.rack.index].kind = EffectKind::Block(ctrl.view.read(cx).value());
            }
            crate::audition::decoder(&entry.path, &timeline, self.rack.live.hosts(), range.end)
        } else {
            let Some((path, mut timeline)) = self.rack.preview_audio(&entry.path, &h.now.timeline) else {
                if self.rack.dirty() {
                    self.preview_draft(cx);
                }
                return;
            };
            // Limit the decoder itself so playback stops exactly at the selection end.
            if range.end < timeline.frames()
                && let Err(e) = timeline.apply(0..range.end, Edit::Trim)
            {
                self.error = Some(e);
                cx.notify();
                return;
            }
            crate::player::open_edited(&path, &timeline)
        };
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if decoder.is_ok() {
            crate::editor_process::will_play(cx);
        }
        self.error = state.update(cx, |s, cx| {
            let result = decoder.and_then(|decoder| s.player.play_audition(self.preview, decoder, start, repeat));
            cx.notify();
            result.err()
        });
        h.now.cursor = start;
        if self.error.is_none() {
            self.follow(cx);
        }
        cx.notify();
    }

    fn follow(&mut self, cx: &mut Context<Self>) {
        if self.tick.is_some() {
            return;
        }
        self.tick = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(32)).await;
                let playing = this.update(cx, |this, cx| {
                    let state = AppState::global(cx);
                    let p = &state.read(cx).player;
                    let playing = p.is_playing(this.preview);
                    if let Some(h) = &mut this.history
                        && let Some(time) = p.position(this.preview)
                    {
                        h.now.cursor =
                            if playing { to_frame(time).min(h.now.range().end) } else { h.now.range().start };
                        this.waveform
                            .update(cx, |wave, cx| wave.set_cursor(h.now.cursor, cx));
                    }
                    if !playing {
                        if let Some(error) = state.read(cx).player.error(this.preview) {
                            // A file or output device failure must not discard an
                            // open plug-in's unsaved settings. Disconnected hosts
                            // are detected separately by the poller and Rack::ready.
                            this.error = Some(format!("Cannot play the edit. {error}"));
                        }
                        this.tick = None;
                    }
                    cx.notify();
                    playing
                });
                if !matches!(playing, Ok(true)) {
                    break;
                }
            }
        }));
    }

    fn normalize(&mut self, cx: &mut Context<Self>) {
        let Some(h) = &self.history else { return };
        if self.busy.is_some() {
            return;
        }
        let Some(entry) = AppState::global(cx).read(cx).library.get(self.id) else { return };
        let Some((path, timeline)) = self.rack.audio(&entry.path, &h.now.timeline) else { return };
        let range = h.now.range();
        let target = range.clone();
        self.busy = Some("Measuring peak…");
        let live = plugins::uses_vst(&timeline);
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        if live {
            self.rack.job = Some(cancel.clone());
        }
        let task = cx.background_spawn(async move {
            if live {
                let processed = crate::effects::render(&path, &timeline, &cancel)?;
                edit_audio::peak(processed.file.path(), &Timeline::new(timeline.frames()), range)
            } else {
                edit_audio::peak(&path, &timeline, range)
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if live && !this.finish_job(cx) {
                    return;
                }
                this.busy = None;
                if this.history.as_ref().is_some_and(|h| h.now.range() != target) {
                    this.message = Some("Selection changed. Normalize again to use the new range.".into());
                } else {
                    match result.and_then(peak_gain) {
                        Ok(gain) if live || this.rack.cache.is_some() => this.add_effect(EffectKind::Gain(gain), cx),
                        Ok(gain) => this.change(Change::Apply(Edit::Gain(gain)), cx),
                        Err(e) => this.error = Some(e),
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let Some(h) = &self.history else { return };
        let Some(entry) = AppState::global(cx).read(cx).library.get(self.id) else { return };
        let Some((path, timeline)) = self.rack.audio(&entry.path, &h.now.timeline) else { return };
        let source = self.rack.cache.clone();
        let channels = entry.channels;
        let format = self.format;
        let range = if self.export_selection { h.now.range() } else { 0..timeline.frames() };
        let Some(folder) = entry.path.parent() else { return };
        let suffix = if self.export_selection { "selection" } else { "edited" };
        let title = entry.title();
        let name = format!("{}-{suffix}.{}", &title[..title.floor_char_boundary(200)], format.extension());
        let picker = cx.prompt_for_new_path(folder, Some(&name));
        self.error = None;
        self.message = None;
        self.busy = Some("Exporting…");
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result: Result<Option<String>> = async {
                let Some(dest) = picker.await?? else { return Ok(None) };
                let dest = destination(dest, format.extension())?;
                let name = dest
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let (path, timeline, source) = if plugins::uses_vst(&timeline) {
                    let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
                    this.update(cx, |this, cx| {
                        this.busy = Some("Processing effects…");
                        this.rack.job = Some(flag.clone());
                        cx.notify();
                    })?;
                    let frames = timeline.frames();
                    let processed = cx
                        .background_spawn(async move { crate::effects::render(&path, &timeline, &flag) })
                        .await;
                    if !this.update(cx, |this, cx| {
                        if !this.finish_job(cx) {
                            return false;
                        }
                        this.busy = Some("Exporting…");
                        true
                    })? {
                        return Ok(None);
                    }
                    let file = processed.map_err(std::io::Error::other)?.file;
                    (file.path().to_owned(), Timeline::new(frames), Some(Arc::new(file)))
                } else {
                    (path, timeline, source)
                };
                cx.background_spawn(async move {
                    let _keep_alive = source;
                    edit_audio::export(&path, &timeline, range, &dest, format, channels)
                })
                .await
                .map_err(std::io::Error::other)?;
                Ok(Some(name))
            }
            .await;
            let _ = this.update(cx, |this, cx| {
                this.busy = None;
                match result {
                    Ok(name) => this.message = name.map(|n| format!("Exported {n}")),
                    Err(e) => this.error = Some(format!("Cannot export. {e}")),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn to_frame(seconds: f64) -> u64 {
    (seconds * RATE as f64).round() as u64
}

fn peak_gain(peak: f32) -> std::result::Result<f32, String> {
    if peak > 0. && peak.is_finite() {
        Ok(10_f32.powf(-1. / 20.) / peak)
    } else {
        Err("Cannot normalize a silent passage.".into())
    }
}

fn destination(mut path: PathBuf, extension: &str) -> Result<PathBuf> {
    if path.extension().is_none() {
        path.set_extension(extension);
    } else if !path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(extension))
    {
        return Err(std::io::Error::other(format!("Use a .{extension} filename for the selected format.")).into());
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::{PathBuf, Result, destination, peak_gain};
    #[test]
    fn normalization_targets_minus_one_dbfs_and_rejects_silence() -> Result<()> {
        for peak in [0.002, 0.25, 1., 1.7] {
            let gain = peak_gain(peak).map_err(std::io::Error::other)?;
            assert!((20. * (peak * gain).log10() + 1.).abs() < 0.0001);
        }
        assert!(peak_gain(0.).is_err());
        assert!(peak_gain(f32::NAN).is_err());
        Ok(())
    }

    #[test]
    fn export_accepts_matching_extension_or_adds_it() -> Result<()> {
        assert_eq!(destination("mix".into(), "wav")?, PathBuf::from("mix.wav"));
        assert_eq!(destination("mix.WAV".into(), "wav")?, PathBuf::from("mix.WAV"));
        assert!(destination("mix.flac".into(), "wav").is_err());
        Ok(())
    }
}
