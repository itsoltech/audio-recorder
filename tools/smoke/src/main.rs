//! End-to-end smoke run of the audio core without devices or permissions:
//! a simulated 44.1 kHz device with a skewed clock feeds a source endpoint,
//! the engine runs Source → Volume → Recorder (WAV) and Source → Output, and
//! a simulated output device drains the sink at a skewed rate. The recorded
//! file is checked for continuity.

#![expect(clippy::print_stdout, reason = "the smoke run reports its results on stdout")]

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ar_analyze::ContinuityReport;
use ar_dsp::ParamBank;
use ar_engine::{
    BlockRuntime, BlockTelemetry, Engine, RecorderFeed, SessionTelemetry, encode_params, sink_endpoint, source_endpoint,
};
use ar_graph::{
    BlockKind, ChannelSel, OutputDeviceParams, RecordChannels, RecordFormat, RecorderParams, Session, VolumeParams,
};

fn main() {
    let seconds: u64 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(10);
    let mut session = Session::new("smoke");
    let src = session.add_block(BlockKind::SystemAudio, [0.0, 0.0]);
    let vol = session.add_block(
        BlockKind::Volume(VolumeParams {
            gain_db: -3.0,
            muted: false,
        }),
        [0.0, 0.0],
    );
    let rec = session.add_block(BlockKind::Recorder(RecorderParams::default()), [0.0, 0.0]);
    let out = session.add_block(BlockKind::OutputDevice(OutputDeviceParams::default()), [0.0, 0.0]);
    session.connect(src, vol).expect("the smoke graph is valid");
    session.connect(vol, rec).expect("the smoke graph is valid");
    session.connect(src, out).expect("the smoke graph is valid");

    let tel: HashMap<_, _> = session
        .blocks
        .iter()
        .map(|b| (b.id, Arc::new(BlockTelemetry::default())))
        .collect();
    let mut runtimes = HashMap::new();

    let (shared, reader) = source_endpoint(tel[&src].clone());
    runtimes.insert(src, BlockRuntime::Source(reader));
    let bank = Arc::new(ParamBank::default());
    let kind = session
        .block(vol)
        .expect("the volume module exists")
        .kind
        .clone();
    bank.store(&encode_params(&kind).expect("volume has parameters"));
    runtimes.insert(vol, BlockRuntime::processor(&kind, true, bank.clone()).expect("volume is a processor"));
    let (producer, consumer) = rtrb::RingBuffer::new(48_000 * 2 * 4);
    runtimes.insert(rec, BlockRuntime::Recorder(RecorderFeed::new(producer)));
    let (sink_writer, sink_shared) = sink_endpoint(tel[&out].clone());
    runtimes.insert(out, BlockRuntime::Output(sink_writer));

    let format = match std::env::var("SMOKE_FORMAT").as_deref() {
        Ok("flac") => RecordFormat::Flac { bits: 24 },
        Ok("opus") => RecordFormat::Opus { bitrate_kbps: 96 },
        Ok("wav16") => RecordFormat::Wav { bits: 16 },
        _ => RecordFormat::Wav { bits: 24 },
    };
    let path = std::env::temp_dir().join(format!("ar-smoke-{}.{}", std::process::id(), format.extension()));
    let recorder = ar_recorder::start(
        ar_recorder::RecorderConfig {
            id: uuid::Uuid::new_v4(),
            session_id: session.id,
            session_name: "smoke".into(),
            applications: Vec::new(),
            path: path.clone(),
            format,
            channels: RecordChannels::Stereo,
        },
        consumer,
        tel[&rec].clone(),
    )
    .expect("the recorder starts");

    let session_tel = Arc::new(SessionTelemetry::default());
    let mut engine = Engine::new(&session, runtimes, &tel, session_tel.clone()).start();

    let stop = Arc::new(AtomicBool::new(false));
    // Simulated capture device: 44.1 kHz, +200 ppm, 512-frame callbacks.
    let dev_stop = stop.clone();
    let device = std::thread::spawn(move || {
        let nominal: u32 = std::env::var("SMOKE_RATE")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(44_100);
        let rate = f64::from(nominal) * (1.0 + 200e-6);
        let mut writer = shared.writer(nominal, ChannelSel::Stereo { first: 0 });
        let start = Instant::now();
        let mut n: u64 = 0;
        let mut buf = vec![0.0f32; 512 * 2];
        while !dev_stop.load(Ordering::Relaxed) {
            let due = (start.elapsed().as_secs_f64() * rate) as u64;
            while n + 512 <= due {
                for i in 0..512 {
                    let t = (n + i as u64) as f64 / f64::from(nominal);
                    let s = (0.5 * (std::f64::consts::TAU * 1000.0 * t).sin()) as f32;
                    buf[i * 2] = s;
                    buf[i * 2 + 1] = s;
                }
                writer.write(&buf, 2);
                n += 512;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    // Simulated output device: 48 kHz, -150 ppm, 480-frame callbacks.
    let out_stop = stop.clone();
    let output = std::thread::spawn(move || {
        let rate = 48_000.0 * (1.0 - 150e-6);
        let mut reader = sink_shared.reader(48_000);
        let start = Instant::now();
        let mut n: u64 = 0;
        let mut buf = vec![0.0f32; 480 * 2];
        let mut out_samples: Vec<f32> = Vec::new();
        while !out_stop.load(Ordering::Relaxed) {
            let due = (start.elapsed().as_secs_f64() * rate) as u64;
            while n + 480 <= due {
                reader.read(&mut buf, 2);
                out_samples.extend(buf.as_chunks::<2>().0.iter().map(|f| f[0]));
                n += 480;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        out_samples
    });

    std::thread::sleep(Duration::from_secs(seconds));
    engine.stop();
    stop.store(true, Ordering::Relaxed);
    device.join().expect("the device thread finishes");
    let out_samples = output.join().expect("the output thread finishes");
    let finished = recorder.finish().expect("the recording finishes");
    println!("recorded {} ms to {}", finished.duration_ms, path.display());
    println!(
        "source underruns {} overruns {}, sink underruns {} overruns {}",
        tel[&src].underruns.load(Ordering::Relaxed),
        tel[&src].overruns.load(Ordering::Relaxed),
        tel[&out].underruns.load(Ordering::Relaxed),
        tel[&out].overruns.load(Ordering::Relaxed),
    );

    let (audio, sr) = ar_analyze::read_audio(&path).expect("the recording can be read back");
    // Skip the first 200 ms (priming and fade-in).
    let skip = sr as usize / 5;
    let lossy = matches!(format, RecordFormat::Opus { .. });
    let rec_report = if lossy {
        ContinuityReport::default()
    } else {
        ar_analyze::continuity(&audio[0][skip..], sr, 1000.0)
    };
    let rms = |x: &[f32]| (x.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt();
    let rec_db = 20.0 * rms(&audio[0][skip..]).max(1e-9).log10();
    println!(
        "recording: {:.2} s, RMS {:.1} dBFS, discontinuities {}",
        audio[0].len() as f64 / f64::from(sr),
        rec_db,
        rec_report.discontinuities.len()
    );
    let out_db = 20.0 * rms(&out_samples).max(1e-9).log10();
    println!("output RMS {out_db:.1} dBFS");
    if rec_db < -30.0 || out_db < -30.0 {
        println!("FAIL: silent pipeline");
        std::process::exit(1);
    }
    for d in rec_report.discontinuities.iter().take(10) {
        println!("  at {:.3} s", (d + skip) as f64 / f64::from(sr));
    }
    let start = out_samples.iter().position(|s| s.abs() > 0.01).unwrap_or(0) + sr as usize / 5;
    let out_report = ar_analyze::continuity(&out_samples[start.min(out_samples.len())..], 48_000, 1000.0);
    println!(
        "output: {:.2} s, discontinuities {}",
        out_samples.len() as f64 / 48_000.0,
        out_report.discontinuities.len()
    );
    for d in out_report.discontinuities.iter().take(10) {
        println!("  at {:.3} s", (d + start) as f64 / 48_000.0);
    }
}
