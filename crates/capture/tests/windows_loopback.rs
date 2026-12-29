//! Opt-in hardware check. Two different quiet tones distinguish a selected
//! process from the full mix. No microphone or file recording. The additional
//! system mix check requires explicit opt-in on a quiet test desktop.
#![cfg(windows)]

use std::process::Command;
use std::sync::Arc;
use std::thread::sleep;
use std::time::{Duration, Instant};

use ar_engine::{AudioBuf, BlockTelemetry, source_endpoint};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

fn play_tone(frequency: f32) -> cpal::Stream {
    let device = cpal::default_host()
        .default_output_device()
        .expect("default speaker");
    let config = device.default_output_config().expect("speaker format");
    let channels = config.channels() as usize;
    let step = std::f32::consts::TAU * frequency / config.sample_rate() as f32;
    let mut phase = 0_f32;
    let stream = device
        .build_output_stream(
            config.into(),
            move |samples: &mut [f32], _| {
                for frame in samples.chunks_exact_mut(channels) {
                    frame.fill(0.003 * phase.sin());
                    phase = (phase + step) % std::f32::consts::TAU;
                }
            },
            |error| panic!("speaker error: {error}"),
            None,
        )
        .expect("open speaker");
    stream.play().expect("play");
    stream
}

// Each 5 ms block contains exactly three 600 Hz or seven 1400 Hz cycles.
// The two projections are orthogonal regardless of the starting phase.
fn level(samples: &[f32], cycles: f32) -> f32 {
    let step = cycles * std::f32::consts::TAU / samples.len() as f32;
    let (mut a, mut b) = (0., 0.);
    for (i, sample) in samples.iter().enumerate() {
        let (sin, cos) = (step * i as f32).sin_cos();
        a += sample * sin;
        b += sample * cos;
    }
    a.hypot(b) * 2. / samples.len() as f32
}

#[derive(Default)]
struct Measurement {
    matching: usize,
    leaked: usize,
}

impl Measurement {
    fn observe(&mut self, audio: &AudioBuf, wanted: f32, excluded: f32) {
        let signal = level(&audio.ch[0], wanted);
        if signal > 0.00001 {
            self.matching += 1;
            if level(&audio.ch[0], excluded) > signal / 10. {
                self.leaked += 1;
            }
        }
    }

    fn check(&self) {
        assert!(self.matching >= 12, "only {} matching audio blocks", self.matching);
        assert!(
            self.leaked * 10 < self.matching,
            "unexpected other tone in {} of {} blocks",
            self.leaked,
            self.matching
        );
    }
}

fn child_tone() {
    let _tone = play_tone(600.);
    if std::env::var_os("AR_TEST_SYSTEM_MIX").is_none() {
        sleep(Duration::from_secs(3));
        return;
    }
    // From the child's point of view the parent's 1400 Hz signal is
    // external audio and its own 600 Hz signal must be absent.
    let (shared, mut reader) = source_endpoint(Arc::new(BlockTelemetry::default()));
    let _stream = ar_capture::open_system(&shared).expect("system loopback");
    let start = Instant::now();
    let mut system = Measurement::default();
    while start.elapsed() < Duration::from_secs(3) {
        let mut audio = AudioBuf::default();
        if reader.read(&mut audio) {
            system.observe(&audio, 7., 3.);
        }
        sleep(Duration::from_millis(5));
    }
    system.check();
}

#[test]
#[ignore = "plays quiet 600 Hz and 1400 Hz tones on the default Windows output"]
fn capture_test_process() {
    const CHILD: &str = "AR_WASAPI_TONE_CHILD";
    if std::env::var_os(CHILD).is_some() {
        child_tone();
        return;
    }
    assert!(ar_capture::capabilities().app_capture);
    let name = format!("ar-tone-{}.exe", std::process::id());
    let path = std::env::temp_dir().join(&name);
    std::fs::copy(std::env::current_exe().expect("test binary"), &path).expect("copy tone player");
    let _other = play_tone(1400.);
    let mut child = Command::new(&path)
        .env(CHILD, "1")
        .args(["--exact", "capture_test_process", "--ignored"])
        .spawn()
        .expect("start tone");
    let start = Instant::now();
    let mut application = Measurement::default();
    let mut target = None;
    while start.elapsed() < Duration::from_secs(3) {
        if target.is_none() {
            if let Some(info) = ar_capture::list_apps().into_iter().find(|i| {
                i.playing
                    && i.app
                        .executable
                        .as_deref()
                        .is_some_and(|s| s.eq_ignore_ascii_case(&name))
            }) {
                let (shared, reader) = source_endpoint(Arc::new(BlockTelemetry::default()));
                let stream = ar_capture::open_app(&info.app, &shared).expect("WASAPI process loopback");
                target = Some((stream, reader));
            } else {
                sleep(Duration::from_millis(50));
                continue;
            }
        }
        if let Some((_, reader)) = &mut target {
            let mut audio = AudioBuf::default();
            if reader.read(&mut audio) {
                application.observe(&audio, 3., 7.);
            }
        }
        sleep(Duration::from_millis(5));
    }
    let status = child.wait().expect("tone player exited");
    let _ = std::fs::remove_file(path);
    assert!(status.success());
    let (stream, _) = target.expect("tone appeared in active applications");
    application.check();
    let deadline = Instant::now() + Duration::from_secs(2);
    while stream.is_alive() && !stream.needs_restart() && Instant::now() < deadline {
        sleep(Duration::from_millis(50));
    }
    assert!(!stream.is_alive() || stream.needs_restart(), "exit detected");
}
