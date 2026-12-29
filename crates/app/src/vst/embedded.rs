//! One persistent processor per effect slot in the isolated take editor.
//! The UI thread owns its lifetime. Only the decoder worker advances the playing
//! transport, including while a native editor runs a nested event loop.
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use ar_library::edits::VstPlugin;
use vst3_host::{AudioBuffers, ControlLink, Plugin, ProcessMode, TransportPosition, WindowHandle};

#[path = "../vst_setup.rs"]
pub(super) mod setup;
use setup::{BLOCK, RATE, Result as HostResult, with_pool};

#[cfg(test)]
mod tests;

const STOPPED: &str = "The VST3 processor stopped. Reopen it or bypass it to continue.";
const DEFAULT_SIZE: (i32, i32) = (800, 600);

pub struct Embedded {
    processor: Mutex<Option<Processor>>,
    has_editor: bool,
    stopped: AtomicBool,
    latency: AtomicU32,
}

struct Processor {
    effect: Plugin,
    size: Option<(i32, i32)>,
    audio: AudioBuffers,
    silence: AudioBuffers,
    first: bool,
    refresh: Option<mpsc::Sender<bool>>,
}

#[cfg(target_os = "windows")]
static UI_THREAD: std::sync::OnceLock<std::thread::ThreadId> = std::sync::OnceLock::new();

/// Called from GPUI's launch callback, after GPUI initializes OLE on this thread.
#[cfg(target_os = "windows")]
pub fn register_ui_thread() {
    let id = std::thread::current().id();
    assert_eq!(*UI_THREAD.get_or_init(|| id), id);
}

fn main_thread() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let on_main = objc2::MainThreadMarker::new().is_some();
    #[cfg(target_os = "windows")]
    let on_main = UI_THREAD.get() == Some(&std::thread::current().id());
    on_main
        .then_some(())
        .ok_or_else(|| "The VST3 editor requires the main thread.".into())
}

fn latency(effect: &Plugin) -> HostResult<u32> {
    let frames = effect.latency_samples();
    if frames > 60 * RATE as u32 {
        return Err("The plug-in reported over a minute of latency.".into());
    }
    Ok(frames)
}

impl Embedded {
    pub fn load(plugin: &VstPlugin) -> Result<Self, String> {
        main_thread()?;
        if !crate::editor_process::is_editor() {
            return Err("VST3 preview requires the isolated take editor.".into());
        }
        with_pool(|| -> HostResult<Self> {
            let mut effect = setup::load(plugin, ProcessMode::Realtime)?;
            effect.refresh_metadata()?;
            let latency = latency(&effect)?;
            let has_editor = effect.has_editor();
            if has_editor {
                // Once a block hears a gesture the host removes it from the
                // pending log, so detach can recognize unprocessed edits.
                effect.capture_parameter_edits(4096)?;
            }
            Ok(Self {
                processor: Mutex::new(Some(Processor {
                    effect,
                    size: None,
                    audio: AudioBuffers::new(2, 2, BLOCK, RATE),
                    silence: AudioBuffers::new(2, 2, BLOCK, RATE),
                    first: true,
                    refresh: None,
                })),
                has_editor,
                stopped: AtomicBool::new(false),
                latency: AtomicU32::new(latency),
            })
        })
        .map_err(|error| error.to_string())
    }

    pub fn has_editor(&self) -> bool {
        self.has_editor
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire) || self.processor.is_poisoned()
    }

    pub fn latency(&self) -> u32 {
        self.latency.load(Ordering::Relaxed)
    }

    fn with_processor<T>(&self, run: impl FnOnce(&mut Processor) -> HostResult<T>) -> Result<T, String> {
        with_pool(|| {
            let mut slot = self.processor.lock().map_err(|_| STOPPED)?;
            let processor = slot.as_mut().filter(|_| !self.is_stopped()).ok_or(STOPPED)?;
            run(processor).map_err(|error| {
                self.stopped.store(true, Ordering::Release);
                error.to_string()
            })
        })
    }

    pub fn size(&self) -> (i32, i32) {
        if !self.has_editor || main_thread().is_err() {
            return DEFAULT_SIZE;
        }
        // A pre-attach query can create a temporary view. Do it only when
        // actually opening the editor, and remember the last native size.
        self.with_processor(|p| {
            Ok(*p
                .size
                .get_or_insert_with(|| p.effect.get_editor_size().unwrap_or(DEFAULT_SIZE)))
        })
        .unwrap_or(DEFAULT_SIZE)
    }

    fn control(&self) -> Result<ControlLink, String> {
        main_thread()?;
        // Even a failed or panicked decoder must let the UI detach the view
        // while its borrowed parent is still alive. Only clone the link here.
        self.processor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(|p| p.effect.control_link())
            .ok_or_else(|| STOPPED.into())
    }

    pub fn attach(&self, parent: WindowHandle) -> Result<(i32, i32), String> {
        if !self.has_editor {
            return Err("This plug-in has no settings window.".into());
        }
        if self.is_stopped() {
            return Err(STOPPED.into());
        }
        let control = self.control()?;
        // The controller can create and attach a native view alongside
        // process(). A failed open leaves the processor available for audio.
        control.take_editor_resize_request();
        control.open_editor(parent).map_err(|e| e.to_string())?;
        let size = control
            .take_editor_resize_request()
            .or_else(|| control.editor_size()?.ok());
        self.with_processor(|p| {
            p.size = size.or(p.size);
            Ok(p.size.unwrap_or(DEFAULT_SIZE))
        })
        .inspect_err(|_| {
            // The decoder may have failed while open_editor was running.
            let _ = control.close_editor();
        })
    }

    #[cfg(target_os = "windows")]
    pub fn set_scale_factor(&self, scale: f32) {
        // The view may decline DPI changes. Any resulting resize request
        // goes through tick() like an ordinary plug-in resize.
        if !self.is_stopped()
            && let Ok(control) = self.control()
        {
            let _ = control.set_editor_scale_factor(scale);
        }
    }

    pub fn detach(&self) -> Result<String, String> {
        // removed() can emit a final performEdit. Serialize the flush and
        // state snapshot with process(), only after the view is gone.
        self.control()?.close_editor().map_err(|e| e.to_string())?;
        let state = self.with_processor(|p| {
            if !p.effect.transport_state()?.playing {
                p.effect.process_audio(&mut p.silence)?;
            } else if !p.effect.take_parameter_edits().is_empty() {
                // Flush parameters without advancing time or consuming tails.
                p.effect.process_audio(&mut AudioBuffers::new(2, 2, 0, RATE))?;
            }
            self.service(p)?;
            Ok(p.effect.save_state()?)
        })?;
        setup::encode_state(&state).map_err(|e| e.to_string())
    }

    fn service(&self, p: &mut Processor) -> HostResult<()> {
        p.effect.drain_heard_parameter_edits(|_, _| {});
        p.effect.take_host_notifications();
        let flags = setup::service(&mut p.effect)?;
        if p.refresh.is_some() {
            p.effect.refresh_metadata()?;
        }
        let current = latency(&p.effect)?;
        let previous = self.latency.swap(current, Ordering::Relaxed);
        if let Some(reply) = p.refresh.take() {
            let _ = reply.send(flags.latency_changed() || flags.io_changed() || previous != current);
        }
        Ok(())
    }

    pub fn tick(&self) -> Result<Option<(i32, i32)>, String> {
        main_thread()?;
        self.with_processor(|p| {
            let attached = p.effect.is_editor_open();
            if attached && !p.effect.transport_state()?.playing {
                p.effect.process_audio(&mut p.silence)?;
            }
            self.service(p)?;
            let size = p.effect.take_editor_resize_request();
            if attached {
                p.size = size.or(p.size);
                Ok(size)
            } else {
                Ok(None)
            }
        })
    }

    /// Take the sole native instance out of the shared slot on the UI thread.
    /// Any decoder still holding an Arc sees an empty, stopped slot.
    pub fn terminate(&self) {
        main_thread().expect("VST3 teardown requires the UI thread");
        self.stopped.store(true, Ordering::Release);
        let processor = self
            .processor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(mut p) = processor {
            with_pool(move || {
                p.refresh.take();
                let _ = p.effect.close_editor();
                let _ = p.effect.stop_processing();
                drop(p);
            });
        }
    }

    pub fn reset(&self, frame: u64) -> Result<(), String> {
        let start = position(frame)?;
        self.with_processor(|p| {
            p.effect.reset_processing()?;
            p.effect.set_transport_position(start)?;
            p.effect.set_playing(true)?;
            Ok(())
        })
    }

    pub fn pause(&self) -> Result<(), String> {
        self.with_processor(|p| {
            p.effect.set_playing(false)?;
            Ok(())
        })
    }

    pub fn process(&self, pcm: &mut [f32]) -> Result<(), String> {
        if !pcm.len().is_multiple_of(2) || pcm.iter().any(|s| !s.is_finite()) {
            return Err("Invalid stereo audio for the VST3 host.".into());
        }
        for samples in pcm.chunks_mut(BLOCK * 2) {
            let refresh = self.with_processor(|p| {
                if !p.effect.transport_state()?.playing {
                    p.effect.set_playing(true)?;
                }
                let start = p.first.then(|| p.effect.transport_position()).transpose()?;
                read_input(&mut p.audio, samples);
                p.effect.process_audio(&mut p.audio)?;
                if let Some(start) = start {
                    p.first = false;
                    let (reply, result) = mpsc::channel();
                    p.refresh = Some(reply);
                    return Ok(Some((start, result)));
                }
                write_output(&p.audio, samples)?;
                Ok(None)
            })?;
            if let Some((start, result)) = refresh {
                // A few effects discover latency only in their first playing
                // block. Give the UI one tick to refresh metadata, without
                // holding the processor lock or waiting out a modal dialog.
                let replay = result.recv_timeout(Duration::from_millis(45)).ok();
                self.with_processor(|p| {
                    // A refresh may have finished between timeout and relock.
                    if replay.or_else(|| result.try_recv().ok()) == Some(true) {
                        // Reactivation can clear delay lines. Replay exactly
                        // once before audition commits any of this block.
                        p.effect.reset_processing()?;
                        p.effect.set_transport_position(start)?;
                        p.effect.process_audio(&mut p.audio)?;
                    }
                    write_output(&p.audio, samples)
                })?;
            }
        }
        Ok(())
    }
}

fn position(frame: u64) -> Result<TransportPosition, String> {
    Ok(TransportPosition {
        samples: frame
            .try_into()
            .map_err(|_| "Invalid VST3 transport position.")?,
        // The host's default tempo is 120 quarter notes per minute.
        quarter_notes: frame as f64 * 2.0 / RATE,
    })
}

fn read_input(block: &mut AudioBuffers, samples: &[f32]) {
    let frames = samples.as_chunks::<2>().0;
    // The host derives numSamples from the channel lengths.
    block.block_size = frames.len();
    for channel in block.inputs.iter_mut().chain(&mut block.outputs) {
        channel.resize(frames.len(), 0.0);
    }
    for (i, &[left, right]) in frames.iter().enumerate() {
        block.inputs[0][i] = left;
        block.inputs[1][i] = right;
    }
}

fn write_output(block: &AudioBuffers, samples: &mut [f32]) -> HostResult<()> {
    for (i, frame) in samples.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        let left = block.outputs[0][i];
        let right = block.outputs[1][i];
        if !left.is_finite() || !right.is_finite() {
            return Err("The plug-in returned invalid samples.".into());
        }
        *frame = [left, right];
    }
    Ok(())
}
