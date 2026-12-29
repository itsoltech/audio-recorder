use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::*;

// Run just the fixture below as the child. No plug-ins or sound devices.
const FIXTURE: &str = "AR_VST3_TEST_PEER";

fn launch(scenario: &str) -> (Helper, UnixStream) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    std::fs::create_dir_all(&root).unwrap();
    let temp = tempfile::tempdir_in(root).unwrap();
    let (parent, child) = UnixStream::pair().unwrap();
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "vst::live::tests::mock_live_host"])
        .env_clear()
        .env(FIXTURE, scenario)
        .stdin(OwnedFd::from(child))
        .stdout(Stdio::null())
        .current_dir(temp.path())
        .spawn()
        .unwrap();
    let helper = Helper {
        child,
        label: "Fixture".into(),
        temp,
    };
    (helper, parent)
}

fn connect(scenario: &str) -> (LiveHost, PathBuf) {
    let (helper, socket) = launch(scenario);
    let path = helper.temp.path().to_owned();
    let host = LiveHost::connect(helper, socket, &AtomicBool::new(false)).unwrap();
    (host, path)
}

fn wait_for(condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < Duration::from_secs(3));
        thread::sleep(Duration::from_millis(10));
    }
}

fn read<const N: usize>(socket: &mut UnixStream) -> [u8; N] {
    let mut bytes = [0; N];
    socket.read_exact(&mut bytes).unwrap();
    bytes
}

#[test]
fn mock_live_host() {
    let Ok(scenario) = std::env::var(FIXTURE) else { return };
    let mut socket = UnixStream::from(io::stdin().as_fd().try_clone_to_owned().unwrap());
    socket.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    if scenario == "load-error" {
        std::fs::write("response.json", r#"{"error":"Cannot load fixture"}"#).unwrap();
        return;
    }
    socket.write_all(&[7]).unwrap();
    if scenario == "loading" {
        std::fs::write("ready", []).unwrap();
        thread::sleep(Duration::from_secs(10));
        return;
    }
    // Split the handshake across more than one kernel read timeout.
    thread::sleep(Duration::from_millis(65));
    socket.write_all(&[0, 0, 0]).unwrap();
    if scenario == "idle-crash" {
        return;
    }
    let mut opened = false;
    let mut saved = false;
    loop {
        let cmd = u32::from_le_bytes(read(&mut socket));
        let mut reply = 11u32.to_le_bytes().to_vec();
        match (scenario.as_str(), cmd) {
            ("stuck-quit", 517) => {
                thread::sleep(Duration::from_secs(10));
                return;
            }
            (_, 517) => {
                socket.write_all(&reply).unwrap();
                return;
            }
            ("crash", _) => return,
            ("stuck", _) => {
                socket.write_all(&reply[..2]).unwrap();
                std::fs::write("ready", []).unwrap();
                thread::sleep(Duration::from_secs(10));
                return;
            }
            ("no-editor", 513) | ("fatal", _) => {
                reply = u32::MAX.to_le_bytes().to_vec();
                reply.extend(9u32.to_le_bytes());
                reply.extend(b"No window");
            }
            ("truncated-open", 513) => {
                socket.write_all(&u32::MAX.to_le_bytes()).unwrap();
                socket.write_all(&9u32.to_le_bytes()).unwrap();
                socket.write_all(b"No").unwrap();
                return;
            }
            ("oversized-error", _) => {
                reply = u32::MAX.to_le_bytes().to_vec();
                reply.extend(4097u32.to_le_bytes());
            }
            ("oversized-state", 0) => {
                reply.extend(2u32.to_le_bytes());
                reply.extend((MAX_VST_STATE_LEN as u32 + 1).to_le_bytes());
            }
            ("bad-state", 0) => {
                reply.extend(2u32.to_le_bytes());
                reply.extend(4u32.to_le_bytes());
                reply.extend(b"!!!!");
            }
            ("bad-flags", 0) => reply.extend(16u32.to_le_bytes()),
            (_, 513) => opened = true,
            (_, 514) => {
                opened = false;
                saved = true;
            }
            (_, 515) => assert_eq!(u64::from_le_bytes(read(&mut socket)), 1 << 40 | 3),
            (_, 516) => {}
            (_, 0) => {
                let flags: u32 = if saved {
                    10
                } else if opened {
                    13
                } else {
                    8
                };
                reply.extend(flags.to_le_bytes());
                if saved {
                    reply.extend(4u32.to_le_bytes());
                    reply.extend(b"AQI=");
                    saved = false;
                }
            }
            (_, 1..=512) => {
                for _ in 0..cmd * 2 {
                    let value = f32::from_le_bytes(read(&mut socket));
                    reply.extend((-value).to_le_bytes());
                }
            }
            _ => panic!("invalid command {cmd}"),
        }
        socket.write_all(&reply).unwrap();
        if matches!(scenario.as_str(), "oversized-error" | "oversized-state" | "bad-state" | "bad-flags" | "fatal") {
            return;
        }
    }
}

#[test]
fn cancellation_interrupts_a_partial_handshake_and_load_errors_use_json() {
    let (helper, socket) = launch("loading");
    let path = helper.temp.path().to_owned();
    let cancel = AtomicBool::new(false);
    thread::scope(|scope| {
        let result = scope.spawn(|| LiveHost::connect(helper, socket, &cancel));
        wait_for(|| path.join("ready").exists());
        cancel.store(true, Ordering::Release);
        assert_eq!(result.join().unwrap().err().as_deref(), Some("Cancelled."));
    });
    assert!(!path.exists());
    let (helper, socket) = launch("load-error");
    let result = LiveHost::connect(helper, socket, &AtomicBool::new(false));
    assert_eq!(result.err().as_deref(), Some("Cannot load fixture (Fixture)"));
}

#[test]
fn transport_latency_and_editor_events_share_one_session() {
    let (host, path) = connect("editor");
    assert_eq!(host.latency(), 7);
    host.reset(1 << 40 | 3).unwrap();
    assert_eq!(host.latency(), 11);
    host.pause().unwrap();
    host.open().unwrap();
    let events = host.poll().unwrap();
    assert!(events.has_editor && events.open && events.toggle && events.state.is_none());
    host.close().unwrap();
    let events = host.poll().unwrap();
    assert!(!events.open && !events.toggle);
    assert_eq!(events.state.as_deref(), Some("AQI="));
    assert!(host.poll().unwrap().state.is_none());
    drop(host);
    wait_for(|| !path.exists());
}

#[test]
fn concurrent_processing_and_polling_after_failed_open() {
    let (host, path) = connect("no-editor");
    assert_eq!(host.open().unwrap_err(), "No window (Fixture)");
    assert!(!host.is_stopped());
    assert_eq!(host.latency(), 7);
    assert!(host.process(&mut [0.0]).is_err());
    assert!(host.process(&mut [0.0, f32::NAN]).is_err());
    thread::scope(|scope| {
        scope.spawn(|| {
            for _ in 0..32 {
                assert!(host.poll().unwrap().has_editor);
            }
        });
        for n in [1, 21, 512, 513, 15, 512] {
            let mut pcm = [1.25, -0.75].repeat(n);
            host.process(&mut pcm).unwrap();
            assert_eq!(pcm, [-1.25, 0.75].repeat(n));
        }
    });
    drop(host);
    wait_for(|| !path.exists());
}

#[test]
fn crash_and_bad_packets_permanently_stop_the_session() {
    let (host, path) = connect("truncated-open");
    assert!(host.open().is_err());
    assert!(host.is_stopped());
    wait_for(|| !path.exists());
    for mode in [
        "crash",
        "fatal",
        "oversized-error",
        "oversized-state",
        "bad-state",
        "bad-flags",
    ] {
        let (host, path) = connect(mode);
        assert!(host.poll().is_err());
        assert!(host.is_stopped());
        assert_eq!(host.latency(), 7);
        assert!(host.pause().is_err());
        wait_for(|| !path.exists());
    }
}

#[test]
fn idle_crash_and_hung_teardown_are_reaped() {
    let (crashed, crashed_path) = connect("idle-crash");
    let (hung, hung_path) = connect("stuck-quit");
    drop(hung);
    wait_for(|| !crashed_path.exists() && !hung_path.exists());
    assert!(crashed.is_stopped());
}

#[test]
fn partial_reply_timeout_invalidates_session_before_releasing_lock() {
    let (host, path) = connect("stuck");
    thread::scope(|scope| {
        let first = scope.spawn(|| host.pause());
        wait_for(|| path.join("ready").exists());
        assert!(host.poll().is_err());
        assert!(first.join().unwrap().unwrap_err().contains("did not respond"));
    });
    assert!(host.is_stopped());
    assert_eq!(host.latency(), 7);
    wait_for(|| !path.exists());
}

#[test]
fn termination_does_not_wait_for_a_hung_editor() {
    let (host, path) = connect("stuck");
    thread::scope(|scope| {
        let result = scope.spawn(|| host.open());
        wait_for(|| path.join("ready").exists());
        assert_eq!(host.latency(), 7);
        let start = Instant::now();
        host.terminate();
        host.terminate();
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(host.is_stopped());
        wait_for(|| !path.exists());
        assert!(result.join().unwrap().is_err());
    });
}
