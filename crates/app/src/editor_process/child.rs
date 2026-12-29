use std::cell::Cell;
#[cfg(target_os = "macos")]
use std::fs::File;
use std::io;
#[cfg(target_os = "macos")]
use std::os::fd::{AsFd, AsRawFd};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ar_library::edits::Timeline;
use ar_library::{Paths, ThemePref};
use gpui_kit::*;

use super::wire::{FROM_RECORDER, Link, Message};
use super::{SAVE_TIMEOUT, Socket, stop_player};
#[cfg(target_os = "macos")]
use crate::player::relay;
use crate::state::{AppState, GlobalAppState};
use crate::{Quit, apply_theme, assets::Assets, take_editor, theme};

pub(super) struct Recorder {
    link: Link,
    replies: mpsc::Receiver<(u64, Result<(), String>)>,
    sequence: u64,
    playback: Cell<u64>,
    scratch: tempfile::TempDir,
}
impl Global for Recorder {}

impl Recorder {
    pub(super) fn connect(socket: Socket) -> io::Result<(Self, async_channel::Receiver<Message>)> {
        let (acks, replies) = mpsc::sync_channel(2);
        let (tx, rx) = async_channel::bounded(32);
        let link = Link::start(socket, FROM_RECORDER, move |message| match message {
            Message::Saved(serial, result) => acks.try_send((serial, result)).is_ok(),
            other => tx.try_send(other).is_ok(),
        })?;
        Ok((
            Self {
                link,
                replies,
                sequence: 0,
                playback: Cell::new(0),
                scratch: tempfile::tempdir()?,
            },
            rx,
        ))
    }

    pub(super) fn will_play(&self) {
        let serial = self.playback.get().wrapping_add(1).max(1);
        self.playback.set(serial);
        #[cfg(target_os = "macos")]
        relay::select(serial);
        let _ = self.link.send(Message::Play(serial));
    }

    /// History advances only on a matching acknowledgement from the recorder.
    /// The reader thread routes replies here even while GPUI is in this call.
    pub(super) fn save(&mut self, project: Option<&Timeline>, timeout: Duration) -> Result<(), String> {
        self.sequence = self.sequence.wrapping_add(1);
        let serial = self.sequence;
        let disconnected = || "Lost the connection to Audio Recorder.".to_string();
        self.link
            .send(Message::save(serial, project)?)
            .map_err(|_| disconnected())?;
        let deadline = Instant::now() + timeout;
        loop {
            match self
                .replies
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok((n, result)) if n == serial => return result,
                Ok(_) => {} // A late acknowledgement of a timed-out save.
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(disconnected()),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    return Err("Save timed out. Reopen this recording to check whether the edit was saved.".into());
                }
            }
        }
    }
}

pub fn save(project: Option<&Timeline>, cx: &mut App) -> Result<(), String> {
    cx.global_mut::<Recorder>().save(project, SAVE_TIMEOUT)
}

#[cfg(target_os = "macos")]
fn socket(fd: impl AsFd, null: &File) -> io::Result<Socket> {
    unsafe extern "C" {
        fn dup2(from: i32, to: i32) -> i32;
    }
    let fd = fd.as_fd();
    let socket = Socket::from(fd.try_clone_to_owned()?);
    socket.peer_addr()?;
    // Keep only the close-on-exec copy. Plug-in stdio and any subprocesses
    // must not accidentally use or inherit the recorder's channel.
    // SAFETY: both descriptors remain open here, before any worker starts.
    if unsafe { dup2(null.as_raw_fd(), fd.as_raw_fd()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(socket)
}

pub fn run() {
    if start().is_err() {
        std::process::exit(1);
    }
}

#[cfg(target_os = "macos")]
pub(super) fn sockets() -> io::Result<(Socket, Socket)> {
    let null = File::options().read(true).write(true).open("/dev/null")?;
    let audio = socket(io::stdout(), &null)?;
    let socket = socket(io::stdin(), &null)?;
    Ok((socket, audio))
}

fn start() -> io::Result<()> {
    #[cfg(target_os = "macos")]
    let (socket, audio) = sockets()?;
    #[cfg(target_os = "windows")]
    let socket = Socket::inherited()?;
    let (entry, preference) = Message::initial(&socket)?;
    #[cfg(target_os = "macos")]
    relay::install(audio)?;
    let id = entry.id;
    let (recorder, rx) = Recorder::connect(socket)?;
    let data = recorder.scratch.path().to_owned();
    let paths = Paths {
        sessions: data.join("sessions"),
        peaks: data.join("peaks"),
        logs: data.join("logs"),
        default_recordings: data.join("recordings"),
        data,
    };
    let app = application().with_assets(Assets);
    app.on_reopen(activate);
    app.run(move |cx| {
        init(cx);
        #[cfg(target_os = "windows")]
        crate::vst::embedded::register_ui_thread();
        #[cfg(target_os = "macos")]
        cx.set_activation_policy(ActivationPolicy::Accessory);
        theme::install(cx);
        let state = cx.new(|_| {
            let mut state = AppState::load(paths, time::UtcOffset::UTC, false);
            state.settings.theme = preference;
            state.library.items = vec![entry];
            state
        });
        cx.set_global(GlobalAppState(state));
        cx.set_global(recorder);
        apply_theme(preference, cx);
        let modifier = if cfg!(target_os = "macos") { "cmd" } else { "ctrl" };
        cx.bind_keys([
            KeyBinding::new(&format!("{modifier}-w"), Quit, None),
            KeyBinding::new(&format!("{modifier}-q"), Quit, None),
        ]);
        cx.on_action(move |_: &Quit, cx| cx.defer(move |cx| take_editor::request_close(id, cx)));
        #[cfg(target_os = "macos")]
        cx.set_menus(vec![Menu {
            name: "Recording Editor".into(),
            items: vec![MenuItem::action("Close Recording Editor", Quit)],
            disabled: false,
        }]);
        cx.on_app_quit(|cx| {
            stop_player(cx);
            cx.remove_global::<Recorder>();
            async {}
        })
        .detach();
        take_editor::open_local(id, cx);
        let Some(editor) = cx.windows().first().copied() else {
            cx.quit();
            return;
        };
        cx.on_window_closed(move |cx, closed| {
            if editor.window_id() == closed || cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        activate(cx);
        cx.spawn(async move |cx| {
            while let Ok(message) = rx.recv().await {
                cx.update(|cx| match message {
                    Message::Activate => activate(cx),
                    Message::Update(path, theme) => update(path, theme, cx),
                    // A queued stop for an old preview mustn't cancel a new one.
                    Message::Stop(n)
                        if cx
                            .try_global::<Recorder>()
                            .is_some_and(|r| r.playback.get() == n) =>
                    {
                        stop_player(cx);
                    }
                    _ => {}
                });
            }
            cx.update(|cx| {
                if cx.has_global::<Recorder>() {
                    cx.quit();
                }
            });
        })
        .detach();
    });
    Ok(())
}

fn activate(cx: &mut App) {
    cx.activate(true);
    if let Some(window) = cx.windows().first() {
        let _ = window.update(cx, |_, window, _| window.activate_window());
    }
}

fn update(path: Option<std::path::PathBuf>, theme: ThemePref, cx: &mut App) {
    let title = AppState::global(cx).update(cx, |state, cx| {
        state.settings.theme = theme;
        cx.notify();
        let Some(path) = path else {
            state.player.stop();
            state.library.items.clear();
            return None;
        };
        let entry = state.library.items.first_mut()?;
        entry.path = path;
        Some(format!("Audio Recorder — Edit {}", entry.title()))
    });
    apply_theme(theme, cx);
    if let Some(title) = title
        && let Some(window) = cx.windows().first()
    {
        let _ = window.update(cx, |_, window, _| window.set_window_title(&title));
    }
}
