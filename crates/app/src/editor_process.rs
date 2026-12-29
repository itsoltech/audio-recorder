//! Each editor inherits private control and audio sockets. Only the recorder
//! knows which entry a socket can change. The editor never opens its catalog.
mod child;
#[cfg(test)]
mod tests;
mod wire;

use std::collections::HashMap;
use std::env;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use ar_library::Library;
use ar_library::edits::Timeline;
use gpui_kit::*;
use uuid::Uuid;

use crate::player::relay;
use crate::state::AppState;
pub use child::{run, save};
use wire::{Link, Message};

const HELPER: &str = "ar-take-editor";
const SAVE_TIMEOUT: Duration = Duration::from_secs(10);

pub fn is_editor() -> bool {
    env::current_exe()
        .expect("cannot identify the running executable")
        .file_name()
        .is_some_and(|name| name == HELPER)
}

#[derive(Default)]
struct Editors(HashMap<Uuid, Editor>);
impl Global for Editors {}

pub fn has_open_editor(cx: &App) -> bool {
    cx.try_global::<Editors>()
        .is_some_and(|editors| !editors.0.is_empty())
}

struct Editor {
    process: Process,
    link: Link,
    audio: relay::Output,
    playback: u64,
    _watch: Subscription,
}

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Process {
    fn finish(mut self) {
        // Give the editor a chance to release its plug-ins and temporary files.
        let deadline = Instant::now() + Duration::from_millis(300);
        while Instant::now() < deadline && matches!(self.0.try_wait(), Ok(None)) {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn launch(helper: &Path, peer: UnixStream, audio_peer: UnixStream) -> io::Result<Process> {
    let mut command = Command::new(helper);
    // As with the render helper, don't pass application credentials to plug-ins.
    command.env_clear().env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    for key in ["HOME", "TMPDIR", "USER", "LANG", "LOGNAME", "__CF_USER_TEXT_ENCODING"] {
        if let Some(value) = env::var_os(key) {
            command.env(key, value);
        }
    }
    command
        .stdin(OwnedFd::from(peer))
        .stdout(OwnedFd::from(audio_peer))
        .stderr(Stdio::null())
        .spawn()
        .map(Process)
}

/// Only an unbundled debug build without a helper can edit in-process.
pub fn open(id: Uuid, cx: &mut App) -> bool {
    match try_open(id, cx) {
        Ok(handled) => handled,
        Err(error) => {
            let message = format!("Could not open the recording editor. {error}");
            tracing::error!("{message}");
            AppState::global(cx).update(cx, |_, cx| AppState::notice(None, message, cx));
            true
        }
    }
}

fn try_open(id: Uuid, cx: &mut App) -> io::Result<bool> {
    let helper = env::current_exe()?.with_file_name(HELPER);
    match helper.symlink_metadata() {
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                && cfg!(debug_assertions)
                && !helper
                    .parent()
                    .is_some_and(|dir| dir.ends_with("Contents/MacOS")) =>
        {
            return Ok(false);
        }
        Err(error) => return Err(error),
        Ok(info) if !info.is_file() => return Err(io::Error::other("Invalid editor executable.")),
        Ok(_) => {}
    }
    if !cx.has_global::<Editors>() {
        cx.set_global(Editors::default());
        cx.on_app_quit(|cx| {
            let editors = std::mem::take(&mut cx.global_mut::<Editors>().0);
            let tasks: Vec<_> = editors.into_values().map(|editor| retire(editor, cx)).collect();
            async move {
                for task in tasks {
                    task.await;
                }
            }
        })
        .detach();
    }
    let editors = &mut cx.global_mut::<Editors>().0;
    if let Some(editor) = editors.get_mut(&id)
        && matches!(editor.process.0.try_wait(), Ok(None))
        && editor.link.send(Message::Activate).is_ok()
    {
        return Ok(true);
    }
    if let Some(stale) = editors.remove(&id) {
        retire(stale, cx).detach();
    }

    let state = AppState::global(cx);
    let app = state.read(cx);
    let Some(entry) = app.library.get(id) else { return Ok(true) };
    let mut path = Some(entry.path.clone());
    let mut theme = app.settings.theme;
    let (socket, peer) = UnixStream::pair()?;
    let (tx, rx) = async_channel::bounded(1);
    let link = Link::start(socket, wire::FROM_EDITOR, move |message| {
        let request = match message {
            Message::Play(serial) if serial != 0 => Request::Play(serial),
            Message::Save(body) => {
                let received = Instant::now();
                let Ok((serial, project)) = wire::decode_save(&body) else { return false };
                Request::Save(serial, project, received)
            }
            _ => return false,
        };
        tx.send_blocking(request).is_ok()
    })?;
    let (audio, audio_peer) = UnixStream::pair()?;
    let audio = relay::Output::new(audio)?;
    let process = launch(&helper, peer, audio_peer)?;
    link.send(Message::Open(Box::new(entry.clone()), theme))?;
    let watch = cx.observe(&state, move |state, cx| {
        let app = state.read(cx);
        let current = app.library.get(id).map(|entry| &entry.path);
        if current != path.as_ref() || theme != app.settings.theme {
            path = current.cloned();
            theme = app.settings.theme;
            if let Some(editor) = cx.global::<Editors>().0.get(&id) {
                if path.is_none() {
                    editor.audio.stop();
                }
                let _ = editor.link.send(Message::Update(path.clone(), theme));
            }
        }
    });
    let connection = link.id;
    cx.global_mut::<Editors>().0.insert(
        id,
        Editor {
            process,
            link,
            audio,
            playback: 0,
            _watch: watch,
        },
    );
    cx.spawn(async move |cx| {
        while let Ok(request) = rx.recv().await {
            if rx.is_closed() {
                break;
            }
            cx.update(|cx| dispatch(id, connection, request, cx));
        }
        // An older socket may close after the same recording has been reopened.
        cx.update(|cx| {
            let editors = &mut cx.global_mut::<Editors>().0;
            if editors
                .get(&id)
                .is_some_and(|editor| editor.link.id == connection)
                && let Some(editor) = editors.remove(&id)
            {
                retire(editor, cx).detach();
            }
        });
    })
    .detach();
    Ok(true)
}

fn retire(editor: Editor, cx: &App) -> Task<()> {
    let process = editor.process;
    drop(editor.link);
    cx.background_spawn(async move { process.finish() })
}

enum Request {
    Play(u64),
    Save(u64, Option<Timeline>, Instant),
}

fn dispatch(id: Uuid, connection: Uuid, request: Request, cx: &mut App) {
    let Some(editor) = cx.global_mut::<Editors>().0.get_mut(&id) else { return };
    if editor.link.id != connection {
        return;
    }
    match request {
        Request::Play(serial) => {
            editor.playback = serial;
            if AppState::global(cx).read(cx).library.get(id).is_some() {
                stop_player(cx);
                stop_others(Some(id), cx);
                if let Some(editor) = cx.global::<Editors>().0.get(&id)
                    && editor.link.id == connection
                {
                    editor.audio.allow(serial);
                }
            }
        }
        Request::Save(serial, project, received) => {
            let result = AppState::global(cx).update(cx, |s, cx| {
                if received.elapsed() >= SAVE_TIMEOUT {
                    return Err("The save request expired.".into());
                }
                commit(&mut s.library, id, project)?;
                cx.notify();
                Ok(())
            });
            if let Some(editor) = cx.global::<Editors>().0.get(&id)
                && editor.link.id == connection
            {
                let _ = editor.link.send(Message::Saved(serial, result));
            }
        }
    }
}

fn commit(library: &mut Library, id: Uuid, project: Option<Timeline>) -> Result<(), String> {
    if let Some(previous) = library.get(id).and_then(|entry| entry.metadata.edits.as_ref())
        && let Some(next) = &project
        && previous.source_frames() != next.source_frames()
    {
        return Err("The edit does not match the recording.".into());
    }
    library
        .update_metadata(id, |metadata| metadata.edits = project)
        .map_err(|error| error.to_string())
}

pub fn will_play(cx: &mut App) {
    if let Some(recorder) = cx.try_global::<child::Recorder>() {
        recorder.will_play();
    } else {
        stop_others(None, cx);
    }
}

fn stop_others(except: Option<Uuid>, cx: &mut App) {
    if !cx.has_global::<Editors>() {
        return;
    }
    for (&id, editor) in &mut cx.global_mut::<Editors>().0 {
        if Some(id) != except {
            editor.audio.stop();
            // Dragging a seek handle may start many previews before a busy
            // editor services its inbox. One stop per grant is sufficient.
            if editor.playback != 0 {
                let serial = std::mem::take(&mut editor.playback);
                let _ = editor.link.send(Message::Stop(serial));
            }
        }
    }
}

fn stop_player(cx: &mut App) {
    AppState::global(cx).update(cx, |s, cx| {
        s.player.stop();
        cx.notify();
    });
}
