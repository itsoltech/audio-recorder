//! One persistent processor. The socket worker can continue feeding audio
//! even when `AppKit` enters a plug-in's nested event loop during a drag.

use std::io;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread;
use std::time::Duration;

use objc2::{ClassType, rc::autoreleasepool, runtime::NSObjectProtocol};
use objc2_app_kit::{NSApplication, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSText, NSTextField};
use objc2_foundation::{NSDate, NSDefaultRunLoopMode};
use vst3_host::{AudioBuffers, Plugin, PluginWindow, TransportPosition};

use super::{BLOCK, RATE, Result, encode_state, service};
use wire::{Command, Status};

mod wire;

const TICK: Duration = Duration::from_nanos(BLOCK as u64 * 1_000_000_000 / RATE as u64);
const IDLE: Duration = Duration::from_millis(100);

struct Session {
    effect: Arc<Mutex<Plugin>>,
    status: Mutex<Status>,
    failure: OnceLock<String>,
    // Accessed under the processor lock. Distinguishes a first-block
    // refresh from a late request belonging to an earlier transport.
    generation: AtomicU64,
}

impl Session {
    fn lock(&self) -> Result<MutexGuard<'_, Plugin>> {
        self.effect
            .lock()
            .map_err(|_| "The VST3 processor failed.".into())
    }

    fn status(&self) -> Result<MutexGuard<'_, Status>> {
        self.status.lock().map_err(|_| "The VST3 editor failed.".into())
    }

    fn service(&self, effect: &mut Plugin) -> Result<()> {
        let flags = service(effect)?;
        if flags.latency_changed() || flags.io_changed() {
            // A regular UI tick may service the restart just before the
            // first-block refresh arrives, even if latency did not change.
            self.generation.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Open,
    Close,
    Refresh(u64),
    Quit,
}

struct Request {
    action: Action,
    reply: Sender<std::result::Result<(), String>>,
}

pub(super) fn run(app: &NSApplication, mut effect: Plugin) -> Result<String> {
    let mut socket = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    // Sample the active processor before hello. Also recheck after the first
    // real block for effects that discover their latency in process().
    effect.refresh_metadata()?;
    let latency = effect.latency_samples();
    let has_editor = effect.has_editor();
    if has_editor {
        // The host library removes gestures from the log as the DSP consumes
        // them. This lets close distinguish pending edits from previous drags.
        effect.capture_parameter_edits(4096)?;
    }
    let session = Arc::new(Session {
        effect: Arc::new(Mutex::new(effect)),
        status: Mutex::new(Status {
            has_editor,
            ..Status::default()
        }),
        failure: OnceLock::new(),
        generation: AtomicU64::new(0),
    });
    let (sender, receiver) = mpsc::channel();
    let mut worker = Worker {
        session: Arc::clone(&session),
        sender,
        first: true,
    };
    let thread = thread::Builder::new()
        .name("vst3-audio".into())
        .spawn(move || {
            wire::serve(&mut socket, latency, |command| autoreleasepool(|_| worker.handle(command)))
                .map_err(|e| e.to_string())
        })?;
    let mut editor = Editor {
        session: &session,
        app,
        window: None,
        silence: AudioBuffers::new(2, 2, BLOCK, RATE),
    };
    // A disconnected sender means QUIT, EOF or worker failure. Keep the
    // last reference here so both detach and destruction run on AppKit.
    let result = editor.drive(&receiver);
    if let Err(error) = &result {
        // Do not write an unsolicited error into the middle of a PCM packet.
        let _ = session.failure.set(error.to_string());
    }
    drop(receiver);
    drop(editor);
    let audio = thread
        .join()
        .map_err(|_| "The VST3 audio worker stopped unexpectedly.")?;
    result?;
    audio?;
    session.lock()?.stop_processing()?;
    Ok(String::new())
}

struct Worker {
    session: Arc<Session>,
    sender: Sender<Request>,
    first: bool,
}

impl Worker {
    fn request(&self, action: Action) -> Result<()> {
        const CLOSED: &str = "The VST3 editor stopped responding.";
        let (reply, result) = mpsc::channel();
        self.sender
            .send(Request { action, reply })
            .map_err(|_| CLOSED)?;
        let answer = if matches!(action, Action::Refresh(_)) {
            // A modal editor must never stall playback. The main thread
            // will still apply the refresh and report latency on later blocks.
            match result.recv_timeout(TICK * 2) {
                Ok(answer) => answer,
                Err(RecvTimeoutError::Timeout) => return Ok(()),
                Err(RecvTimeoutError::Disconnected) => return Err(CLOSED.into()),
            }
        } else {
            result.recv().map_err(|_| CLOSED)?
        };
        answer.map_err(Into::into)
    }

    fn handle(&mut self, command: Command<'_>) -> Result<(u32, Status)> {
        if let Some(error) = self.session.failure.get() {
            return Err(error.clone().into());
        }
        let mut status = Status::default();
        match command {
            Command::Poll => status = self.session.status()?.take(),
            Command::Open => self.request(Action::Open)?,
            Command::Close => self.request(Action::Close)?,
            Command::Quit => self.request(Action::Quit)?,
            Command::Reset(frame) => {
                let position = position(frame)?;
                let mut effect = self.session.lock()?;
                // setProcessing(0/1) clears DSP history at seeks and loop
                // boundaries without deactivating or reloading the component.
                effect.reset_processing()?;
                effect.set_transport_position(position)?;
                effect.set_playing(true)?;
                self.session.generation.fetch_add(1, Ordering::Relaxed);
            }
            Command::Pause => self.session.lock()?.set_playing(false)?,
            Command::Process(block) => return Ok((self.process(block)?, status)),
        }
        Ok((self.session.lock()?.latency_samples(), status))
    }

    fn process(&mut self, block: &mut AudioBuffers) -> Result<u32> {
        let mut effect = self.session.lock()?;
        if !effect.transport_state()?.playing {
            effect.set_playing(true)?;
        }
        if !std::mem::take(&mut self.first) {
            effect.process_audio(block)?;
            return Ok(effect.latency_samples());
        }
        let start = effect.transport_position()?;
        let previous = effect.latency_samples();
        let generation = self.session.generation.load(Ordering::Relaxed);
        effect.process_audio(block)?;
        drop(effect);
        self.request(Action::Refresh(generation))?;
        let mut effect = self.session.lock()?;
        if self.session.generation.load(Ordering::Relaxed) != generation || effect.latency_samples() != previous {
            // Activation can clear delay lines. Replay the first block once
            // at its original timestamp, just as the offline renderer does.
            effect.reset_processing()?;
            effect.set_transport_position(start)?;
            effect.process_audio(block)?;
        }
        Ok(effect.latency_samples())
    }
}

fn position(frame: u64) -> Result<TransportPosition> {
    Ok(TransportPosition {
        samples: frame
            .try_into()
            .map_err(|_| "Invalid VST3 transport position.")?,
        // The host builder's default tempo is 120 quarter notes per minute.
        quarter_notes: frame as f64 * 2.0 / RATE,
    })
}

struct Editor<'a> {
    session: &'a Session,
    app: &'a NSApplication,
    window: Option<PluginWindow>,
    silence: AudioBuffers,
}

impl Editor<'_> {
    fn drive(&mut self, requests: &Receiver<Request>) -> Result<()> {
        loop {
            // With a window, AppKit waits for input. Without one, wait on
            // commands instead, waking occasionally to service the controller.
            let wait = if self.window.is_some() {
                Duration::ZERO
            } else if self.session.lock()?.transport_state()?.playing {
                TICK
            } else {
                IDLE
            };
            match requests.recv_timeout(wait) {
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
                Err(RecvTimeoutError::Timeout) => autoreleasepool(|_| self.tick())?,
                Ok(request) => {
                    let result = autoreleasepool(|_| self.action(request.action));
                    let _ = request
                        .reply
                        .send(result.as_ref().copied().map_err(ToString::to_string));
                    if request.action != Action::Open {
                        result?;
                    }
                    if request.action == Action::Quit {
                        return Ok(());
                    }
                }
            }
        }
    }

    fn action(&mut self, action: Action) -> Result<()> {
        match action {
            Action::Open => {
                if !self.session.status()?.has_editor {
                    return Err("This plug-in has no settings window.".into());
                }
                if self.window.as_ref().is_some_and(PluginWindow::closed_by_user) {
                    self.close()?;
                }
                if self.window.is_none() {
                    let mut window = PluginWindow::new(Arc::clone(&self.session.effect));
                    window.open()?;
                    self.window = Some(window);
                    self.session.status()?.open = true;
                }
                self.app.activate();
            }
            Action::Close | Action::Quit => {
                self.close()?;
                if action == Action::Quit {
                    self.session.lock()?.stop_processing()?;
                }
            }
            Action::Refresh(generation) => {
                let mut effect = self.session.lock()?;
                if self.session.generation.load(Ordering::Relaxed) == generation {
                    self.session.service(&mut effect)?;
                    effect.refresh_metadata()?;
                }
            }
        }
        Ok(())
    }

    fn tick(&mut self) -> Result<()> {
        let wait = if self.window.is_some() { TICK.as_secs_f64() } else { 0.001 };
        let until = NSDate::dateWithTimeIntervalSinceNow(wait);
        for _ in 0..64 {
            // SAFETY: AppKit's default run loop mode is a constant on macOS.
            let mode = unsafe { NSDefaultRunLoopMode };
            let Some(event) =
                self.app
                    .nextEventMatchingMask_untilDate_inMode_dequeue(NSEventMask::Any, Some(&until), mode, true)
            else {
                break;
            };
            if self.window.is_some() && is_transport_key(self.app, &event) {
                if event.r#type() == NSEventType::KeyDown && !event.isARepeat() {
                    self.session.status()?.toggle ^= true;
                }
            } else {
                // No plug-in or status lock across native event dispatch.
                self.app.sendEvent(&event);
            }
            if self.window.as_ref().is_some_and(PluginWindow::closed_by_user) {
                return self.close();
            }
        }
        if let Some(window) = &self.window {
            self.app.updateWindows();
            window.service_platform_events()?;
            if !window.is_open() {
                return self.close();
            }
        }
        let mut effect = self.session.lock()?;
        if self.window.is_some() && !effect.transport_state()?.playing {
            effect.process_audio(&mut self.silence)?;
        }
        effect.drain_heard_parameter_edits(|_, _| {});
        effect.take_host_notifications();
        self.session.service(&mut effect)?;
        Ok(())
    }

    fn close(&mut self) -> Result<()> {
        let Some(window) = self.window.take() else { return Ok(()) };
        // removed() may itself emit a final performEdit. Flush after detach,
        // then save on the control thread, with no concurrent process call.
        drop(window);
        let state = {
            let mut effect = self.session.lock()?;
            if !effect.transport_state()?.playing {
                effect.process_audio(&mut self.silence)?;
            } else if !effect.take_parameter_edits().is_empty() {
                // A zero-sample VST3 parameter flush leaves the playing
                // transport, delay lines and reverb tails untouched.
                effect.process_audio(&mut AudioBuffers::new(2, 2, 0, RATE))?;
            }
            self.session.service(&mut effect)?;
            effect.save_state()?
        };
        let encoded = encode_state(&state)?;
        let mut status = self.session.status()?;
        status.open = false;
        status.state = Some(encoded);
        Ok(())
    }
}

fn is_transport_key(app: &NSApplication, event: &NSEvent) -> bool {
    const SPACE: u16 = 49;
    if !matches!(event.r#type(), NSEventType::KeyDown | NSEventType::KeyUp)
        || event.keyCode() != SPACE
        || event
            .modifierFlags()
            .intersects(NSEventModifierFlags::DeviceIndependentFlagsMask)
        || app.modalWindow().is_some()
    {
        return false;
    }
    let Some(window) = app.keyWindow() else { return false };
    window.isMainWindow()
        && window.windowNumber() == event.windowNumber()
        && !window.firstResponder().is_some_and(|responder| {
            responder.isKindOfClass(NSText::class()) || responder.isKindOfClass(NSTextField::class())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seeks_keep_sample_and_musical_time_in_sync() -> Result<()> {
        assert_eq!(position(0)?, TransportPosition::default());
        for frame in [12_000, 48_000, 1_u64 << 34] {
            let time = position(frame)?;
            assert_eq!(time.samples, frame as i64);
            assert!((time.quarter_notes * 24_000.0 - frame as f64).abs() < 0.0001);
        }
        assert!(position(i64::MAX as u64 + 1).is_err());
        Ok(())
    }
}
