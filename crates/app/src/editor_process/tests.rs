use std::env;
use std::io::{self, Read, Write};
#[cfg(target_os = "macos")]
use std::os::fd::OwnedFd;
#[cfg(target_os = "macos")]
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ar_library::edits::{Edit, Effect, EffectKind, Timeline, VstPlugin};
use ar_library::{Library, Paths, RecordingEntry, RecordingMetadata, RecordingStatus, ThemePref};
use uuid::Uuid;

use super::{Link, Message, Process, SAVE_TIMEOUT, Socket, child, commit, wire};

fn entry() -> RecordingEntry {
    RecordingEntry {
        id: Uuid::new_v4(),
        session_id: Uuid::new_v4(),
        path: "Próba.wav".into(),
        started_at: time::OffsetDateTime::UNIX_EPOCH,
        duration_ms: Some(1000),
        format: ar_graph::RecordFormat::Wav { bits: 24 },
        channels: ar_graph::RecordChannels::Stereo,
        metadata: RecordingMetadata {
            favorite: true,
            tags: vec!["tag".into()],
            ..Default::default()
        },
        status: RecordingStatus::Complete,
        error: None,
    }
}

fn project() -> Timeline {
    let mut timeline = Timeline::new(48_000);
    timeline.apply(51..999, Edit::Gain(1.234)).unwrap();
    timeline.effects.push(Effect {
        enabled: true,
        range: None,
        kind: EffectKind::Vst3(VstPlugin {
            path: "Fixture.vst3".into(),
            state: "AQI=".into(),
        }),
    });
    timeline
}

#[test]
fn only_the_authorized_edits_change_and_io_errors_roll_back() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().to_owned();
    let mut paths = Paths {
        sessions: data.join("sessions"),
        peaks: data.join("peaks"),
        logs: data.join("logs"),
        default_recordings: data.join("recordings"),
        data,
    };
    let mut library = Library::load(&paths);
    let mut take = entry();
    let other = entry();
    library.items = vec![other.clone(), take.clone()];
    let id = take.id;
    commit(&mut library, id, Some(project())).unwrap();
    take.metadata.edits = Some(project());
    let expected = vec![other, take];
    assert_eq!(Library::load(&paths).items, expected);
    assert!(commit(&mut library, id, Some(Timeline::new(42))).is_err());
    assert!(commit(&mut library, Uuid::new_v4(), None).is_err());
    assert_eq!(library.items, expected);
    paths.data.push("recordings.json"); // A file cannot contain a new index.
    let mut broken = Library::load(&paths);
    broken.items = expected.clone();
    assert!(commit(&mut broken, id, None).is_err());
    assert_eq!(broken.items, expected);
    commit(&mut library, id, None).unwrap();
    assert!(library.get(id).unwrap().metadata.edits.is_none());
}

#[test]
fn damaged_effects_or_extra_fields_cannot_silently_replace_edits() {
    let valid = serde_json::to_string(&(7, project())).unwrap();
    let damaged = valid.replace("AQI=", "!!!!");
    let extra = valid.replacen('{', r#"{"id":"other","#, 1);
    assert!(wire::decode_save(damaged.as_bytes()).is_err());
    assert!(wire::decode_save(extra.as_bytes()).is_err());
    assert_eq!(wire::decode_save(valid.as_bytes()).unwrap(), (7, Some(project())));
}

const FIXTURE: &str = "AR_EDITOR_TEST_FIXTURE";

// This test also runs as a child. It starts no UI, device or plug-in.
#[test]
fn fixture() {
    if env::var_os(FIXTURE).is_none() {
        return;
    }
    #[cfg(target_os = "macos")]
    let (control, mut audio) = child::sockets().unwrap();
    #[cfg(target_os = "windows")]
    let control = {
        assert!(env::var_os("CARGO_MANIFEST_DIR").is_none());
        assert_eq!(env::var("GPUI_DISABLE_DIRECT_COMPOSITION").as_deref(), Ok("1"));
        Socket::inherited().unwrap()
    };
    let (take, theme) = Message::initial(&control).unwrap();
    assert_eq!(take.title(), "Próba");
    assert_eq!(theme, ThemePref::Dark);
    assert_eq!(io::stdin().read(&mut [0]).unwrap(), 0);
    #[cfg(target_os = "macos")]
    audio.write_all(b"audio").unwrap();
    io::stdout().write_all(b"ignored").unwrap();
    io::stdout().flush().unwrap();
    let (mut recorder, events) = child::Recorder::connect(control).unwrap();
    assert!(matches!(events.recv_blocking(), Ok(Message::Activate)));
    recorder.will_play();
    assert!(
        recorder
            .save(None, Duration::ZERO)
            .unwrap_err()
            .contains("timed out")
    );
    assert_eq!(recorder.save(Some(&project()), SAVE_TIMEOUT).unwrap_err(), "save failed");
    assert!(matches!(events.recv_blocking(), Ok(Message::Stop(1))));
    recorder.save(None, SAVE_TIMEOUT).unwrap();
    assert!(matches!(events.recv_blocking(), Ok(Message::Update(None, ThemePref::Light))));
    recorder.will_play();
    #[cfg(target_os = "macos")]
    {
        audio.write_all(b"done").unwrap();
        drop(audio);
    }
    assert!(events.recv_blocking().is_err());
}

#[test]
fn private_channels_route_control_and_save_acknowledgements() {
    let (control, peer) = Socket::pair().unwrap();
    let root = tempfile::tempdir().unwrap();
    #[cfg(target_os = "macos")]
    let (mut command, mut audio) = {
        let (audio, audio_peer) = Socket::pair().unwrap();
        audio.set_read_timeout(Some(SAVE_TIMEOUT)).unwrap();
        let mut command = Command::new(env::current_exe().unwrap());
        command
            .env_clear()
            .env("TMPDIR", root.path())
            .stdin(OwnedFd::from(peer))
            .stdout(OwnedFd::from(audio_peer));
        (command, audio)
    };
    #[cfg(target_os = "windows")]
    let mut command = super::windows::editor_command(peer).unwrap();
    let mut process = Process(
        command
            .args(["--exact", "editor_process::tests::fixture"])
            .env(FIXTURE, "1")
            .current_dir(root.path())
            .spawn()
            .unwrap(),
    );
    drop(command);
    let (tx, rx) = mpsc::sync_channel(3);
    let link = Link::start(control, wire::FROM_EDITOR, move |m| tx.send(m).is_ok()).unwrap();
    link.send(Message::Open(Box::new(entry()), ThemePref::Dark))
        .unwrap();
    link.send(Message::Activate).unwrap();
    assert!(matches!(rx.recv_timeout(SAVE_TIMEOUT), Ok(Message::Play(1))));
    let request = || {
        let Message::Save(body) = rx.recv_timeout(SAVE_TIMEOUT).unwrap() else { panic!("expected save") };
        wire::decode_save(&body).unwrap()
    };
    assert_eq!(request(), (1, None));
    assert_eq!(request(), (2, Some(project())));
    // Reply 1 arrives while save 2 is blocked. Its success must be ignored.
    link.send(Message::Saved(1, Ok(()))).unwrap();
    link.send(Message::Stop(1)).unwrap();
    link.send(Message::Saved(2, Err("save failed".into()))).unwrap();
    assert_eq!(request(), (3, None));
    link.send(Message::Update(None, ThemePref::Light)).unwrap();
    link.send(Message::Saved(3, Ok(()))).unwrap();
    assert!(matches!(rx.recv_timeout(SAVE_TIMEOUT), Ok(Message::Play(2))));
    #[cfg(target_os = "macos")]
    {
        let mut received = Vec::new();
        audio.read_to_end(&mut received).unwrap();
        assert!(received.ends_with(b"audiodone"));
    }
    drop(link);
    let deadline = Instant::now() + SAVE_TIMEOUT;
    while process.0.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(process.0.wait().unwrap().success());
}

#[test]
fn crashed_editor_closes_the_inbox_and_cannot_be_focused_again() {
    let (control, peer) = Socket::pair().unwrap();
    let (tx, rx) = mpsc::sync_channel(1);
    let link = Link::start(control, wire::FROM_EDITOR, move |m| tx.send(m).is_ok()).unwrap();
    drop(peer);
    assert!(matches!(rx.recv_timeout(SAVE_TIMEOUT), Err(mpsc::RecvTimeoutError::Disconnected)));
    assert!(link.send(Message::Activate).is_err());
}
