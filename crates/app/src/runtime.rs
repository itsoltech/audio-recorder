//! Running session: engine thread, one capture thread per source and output
//! block, and recorder threads. Independent of the UI.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ar_capture::{CaptureError, CaptureStream, MicPermission};
use ar_dsp::ParamBank;
use ar_engine::{
    BlockRuntime, BlockState, BlockTelemetry, Engine, EngineHandle, RecorderFeed, SessionTelemetry, SinkShared,
    SourceShared, encode_params, sink_endpoint, source_endpoint,
};
use ar_graph::{AppRef, BlockId, BlockKind, ChannelSel, DeviceRef, Session};
use ar_recorder::{FinishedRecording, RecorderConfig, RecorderHandle};
use time::OffsetDateTime;
use uuid::Uuid;

/// Live state of one block shared with the UI.
pub struct BlockLive {
    pub telemetry: Arc<BlockTelemetry>,
    pub params: Option<Arc<ParamBank>>,
}

enum SourceSpec {
    App(Option<AppRef>),
    System,
    Input(DeviceRef, ChannelSel),
}

struct SourceJob {
    /// Thread name suffix.
    name: String,
    shared: Arc<SourceShared>,
    spec: SourceSpec,
    next_try: Instant,
}

struct SinkJob {
    name: String,
    shared: Arc<SinkShared>,
    device: DeviceRef,
    next_try: Instant,
}

pub struct SessionRuntime {
    pub telemetry: Arc<SessionTelemetry>,
    pub blocks: HashMap<BlockId, BlockLive>,
    engine: Option<EngineHandle>,
    workers: Vec<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    recorders: Vec<RecorderHandle>,
}

pub struct StartOptions {
    pub default_folder: std::path::PathBuf,
    pub local_offset: time::UtcOffset,
}

/// Only include applications that actually feed this output. A session can
/// write several independent tracks at once.
fn recorder_apps(session: &Session, recorder: BlockId) -> Vec<String> {
    let mut pending = session.inputs_of(recorder);
    let mut seen = std::collections::HashSet::new();
    let mut names = std::collections::BTreeSet::new();
    while let Some(id) = pending.pop() {
        if !seen.insert(id) {
            continue;
        }
        if let Some(BlockKind::Application(params)) = session.block(id).map(|b| &b.kind)
            && let Some(app) = &params.app
        {
            names.insert(app.display_name.clone());
        }
        pending.extend(session.inputs_of(id));
    }
    names.into_iter().collect()
}

impl SessionRuntime {
    pub fn start(session: &Session, opts: &StartOptions) -> Self {
        let mut blocks = HashMap::new();
        let mut runtimes = HashMap::new();
        let mut telemetry_map = HashMap::new();
        let mut sources = Vec::new();
        let mut sinks = Vec::new();
        let mut recorders = Vec::new();
        let now = OffsetDateTime::now_utc().to_offset(opts.local_offset);

        for block in &session.blocks {
            let telemetry = Arc::new(BlockTelemetry::default());
            telemetry_map.insert(block.id, telemetry.clone());
            let mut params = None;
            let runtime = match &block.kind {
                BlockKind::Application(p) => {
                    let (shared, reader) = source_endpoint(telemetry.clone());
                    sources.push(SourceJob {
                        name: p
                            .app
                            .as_ref()
                            .map(|a| a.display_name.clone())
                            .unwrap_or_default(),
                        shared,
                        spec: SourceSpec::App(p.app.clone()),
                        next_try: Instant::now(),
                    });
                    BlockRuntime::Source(reader)
                }
                BlockKind::SystemAudio => {
                    let (shared, reader) = source_endpoint(telemetry.clone());
                    sources.push(SourceJob {
                        name: "system".into(),
                        shared,
                        spec: SourceSpec::System,
                        next_try: Instant::now(),
                    });
                    BlockRuntime::Source(reader)
                }
                BlockKind::InputDevice(p) => {
                    let (shared, reader) = source_endpoint(telemetry.clone());
                    sources.push(SourceJob {
                        name: "input".into(),
                        shared,
                        spec: SourceSpec::Input(p.device.clone(), p.channels),
                        next_try: Instant::now(),
                    });
                    BlockRuntime::Source(reader)
                }
                BlockKind::OutputDevice(p) => {
                    let (writer, shared) = sink_endpoint(telemetry.clone());
                    sinks.push(SinkJob {
                        name: "device".into(),
                        shared,
                        device: p.device.clone(),
                        next_try: Instant::now(),
                    });
                    BlockRuntime::Output(writer)
                }
                BlockKind::Recorder(p) => {
                    if session.inputs_of(block.id).is_empty() {
                        telemetry.set_state(BlockState::Warning, Some("No input connected".into()));
                        BlockRuntime::Silent
                    } else {
                        let folder = p.folder.clone().unwrap_or_else(|| opts.default_folder.clone());
                        let name = ar_recorder::render_name(&p.name_template, &session.name, now);
                        let _ = std::fs::create_dir_all(&folder);
                        let path = ar_recorder::unique_path(&folder, &name, p.format.extension());
                        let (producer, consumer) = rtrb::RingBuffer::new(48_000 * 2 * 4);
                        let cfg = RecorderConfig {
                            id: Uuid::new_v4(),
                            session_id: session.id,
                            session_name: session.name.clone(),
                            applications: recorder_apps(session, block.id),
                            path: path.clone(),
                            format: p.format,
                            channels: p.channels,
                        };
                        match ar_recorder::start(cfg, consumer, telemetry.clone()) {
                            Ok(handle) => {
                                recorders.push(handle);
                                BlockRuntime::Recorder(RecorderFeed::new(producer))
                            }
                            Err(e) => {
                                telemetry.set_state(
                                    BlockState::Error,
                                    Some(format!("Cannot create {}: {e}", path.display())),
                                );
                                BlockRuntime::Silent
                            }
                        }
                    }
                }
                BlockKind::Meter => BlockRuntime::Meter,
                kind => {
                    let bank = Arc::new(ParamBank::default());
                    if let Some(values) = encode_params(kind) {
                        bank.store(&values);
                    }
                    params = Some(bank.clone());
                    BlockRuntime::processor(kind, block.enabled, bank).unwrap_or(BlockRuntime::Silent)
                }
            };
            runtimes.insert(block.id, runtime);
            blocks.insert(block.id, BlockLive { telemetry, params });
        }

        let session_telemetry = Arc::new(SessionTelemetry::default());
        let engine = Engine::new(session, runtimes, &telemetry_map, session_telemetry.clone());
        let engine = engine.start();
        let stop = Arc::new(AtomicBool::new(false));
        // A capture call that blocks (e.g. while a captured app quits) then
        // holds up only its own block.
        let mut workers = Vec::new();
        for job in sources {
            let stop = stop.clone();
            let spawned = std::thread::Builder::new()
                .name(format!("ar-source {}", job.name))
                .spawn(move || run_source(job, &stop));
            match spawned {
                Ok(w) => workers.push(w),
                Err(e) => tracing::error!("capture thread: {e}"),
            }
        }
        for job in sinks {
            let stop = stop.clone();
            let spawned = std::thread::Builder::new()
                .name(format!("ar-output {}", job.name))
                .spawn(move || run_sink(job, &stop));
            match spawned {
                Ok(w) => workers.push(w),
                Err(e) => tracing::error!("output thread: {e}"),
            }
        }
        Self {
            telemetry: session_telemetry,
            blocks,
            engine: Some(engine),
            workers,
            stop,
            recorders,
        }
    }

    pub fn set_params(&self, block: BlockId, kind: &BlockKind) {
        if let (Some(live), Some(values)) = (self.blocks.get(&block), encode_params(kind))
            && let Some(bank) = &live.params
        {
            bank.store(&values);
        }
    }

    pub fn set_enabled(&self, block: BlockId, enabled: bool) {
        if let Some(bank) = self.blocks.get(&block).and_then(|b| b.params.as_ref()) {
            bank.set_enabled(enabled);
        }
    }

    pub fn seconds(&self) -> f64 {
        self.telemetry.seconds()
    }

    pub fn has_running_recorder(&self, session: &Session) -> bool {
        session.blocks.iter().any(|b| {
            matches!(b.kind, BlockKind::Recorder(_))
                && self
                    .blocks
                    .get(&b.id)
                    .is_some_and(|live| live.telemetry.state() == BlockState::Running)
        })
    }

    pub fn is_paused(&self) -> bool {
        self.telemetry.paused.load(Ordering::Relaxed)
    }

    /// Takes effect at the next audio quantum. The recorder files stay open.
    pub fn set_paused(&self, paused: bool) {
        self.telemetry.paused.store(paused, Ordering::Relaxed);
    }

    /// Stops the engine (which closes recorder feeds), then capture, then
    /// waits for every recorder to finish its file.
    pub fn stop(mut self) -> Vec<FinishedRecording> {
        // Engine first, so recordings end exactly at Stop; capture streams
        // stop afterwards.
        if let Some(mut e) = self.engine.take() {
            e.stop();
        }
        self.stop.store(true, Ordering::Relaxed);
        for w in &self.workers {
            w.thread().unpark();
        }
        // A capture thread stuck in a system call must not hold up Stop or
        // Quit; recorders do not depend on it.
        let deadline = Instant::now() + Duration::from_secs(2);
        for w in self.workers.drain(..) {
            while !w.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            if w.is_finished() {
                let _ = w.join();
            } else {
                tracing::warn!("{} did not stop in time; leaving it", w.thread().name().unwrap_or("capture thread"));
            }
        }
        self.recorders
            .drain(..)
            .filter_map(RecorderHandle::finish)
            .collect()
    }
}

fn retry_in(secs: u64) -> Instant {
    Instant::now() + Duration::from_secs(secs)
}

fn open_source(job: &SourceJob) -> Result<Box<dyn CaptureStream>, CaptureError> {
    match &job.spec {
        SourceSpec::App(Some(app)) => ar_capture::open_app(app, &job.shared),
        SourceSpec::App(None) => Err(CaptureError::Other("Choose an application".into())),
        SourceSpec::System => ar_capture::open_system(&job.shared),
        SourceSpec::Input(dev, ch) => {
            match ar_capture::microphone_permission() {
                MicPermission::Denied => return Err(CaptureError::MicrophoneDenied),
                MicPermission::NotDetermined => ar_capture::request_microphone(),
                MicPermission::Granted => {}
            }
            ar_capture::open_input(dev, *ch, &job.shared).map(|s| Box::new(s) as Box<dyn CaptureStream>)
        }
    }
}

/// Interval between checks of a capture stream.
const POLL: Duration = Duration::from_millis(250);

/// Keeps one source block capturing: opens the stream, notices when it
/// ends or must be recreated, and retries until the session stops.
fn run_source(mut job: SourceJob, stop: &AtomicBool) {
    let t = job.shared.telemetry.clone();
    // Streams are created and dropped on this thread only.
    let mut stream: Option<Box<dyn CaptureStream>> = None;
    while !stop.load(Ordering::Relaxed) {
        if let Some(s) = stream.as_ref() {
            if !s.is_alive() {
                stream = None;
                if matches!(job.spec, SourceSpec::App(_)) {
                    // Reopening right away tells whether the app quit or
                    // just closed its audio.
                    job.next_try = Instant::now();
                } else {
                    t.set_status(BlockState::Error, Some("Disconnected"), Some("Device disconnected".into()));
                    job.next_try = retry_in(1);
                }
            } else if s.needs_restart() {
                stream = None;
                job.next_try = Instant::now();
            } else if s.looks_denied() {
                t.set_status(
                    BlockState::Error,
                    Some("No permission"),
                    Some("Audio recording permission required. Open System Settings".into()),
                );
            } else if t.state() != BlockState::Running {
                t.set_state(BlockState::Running, None);
            }
        }
        if stream.is_none() && Instant::now() >= job.next_try {
            match open_source(&job) {
                Ok(s) => {
                    stream = Some(s);
                    t.set_state(BlockState::Running, None);
                }
                Err(CaptureError::NotRunning(name)) => {
                    t.set_status(
                        BlockState::Waiting,
                        Some("Not running"),
                        Some(format!("{name} is not running. Capture starts when it opens.")),
                    );
                    job.next_try = retry_in(1);
                }
                Err(CaptureError::NoAudio(name)) => {
                    t.set_status(
                        BlockState::Waiting,
                        Some("No audio"),
                        Some(format!("{name} has not played audio yet.")),
                    );
                    job.next_try = retry_in(1);
                }
                Err(e @ (CaptureError::Unsupported | CaptureError::OsTooOld)) => {
                    t.set_status(BlockState::Error, Some("Unavailable"), Some(e.to_string()));
                    job.next_try = retry_in(3600);
                }
                Err(CaptureError::MicrophoneDenied) => {
                    t.set_status(
                        BlockState::Error,
                        Some("No permission"),
                        Some("Microphone access is turned off. Open Privacy Settings".into()),
                    );
                    job.next_try = retry_in(2);
                }
                Err(CaptureError::DeviceMissing) => {
                    t.set_status(BlockState::Error, Some("Disconnected"), Some("Device disconnected".into()));
                    job.next_try = retry_in(2);
                }
                Err(e) => {
                    t.set_status(BlockState::Error, Some("Error"), Some(e.to_string()));
                    job.next_try = retry_in(2);
                }
            }
        }
        std::thread::park_timeout(POLL);
    }
    drop(stream);
    t.set_state(BlockState::Idle, None);
}

/// Keeps one output block playing, like `run_source`.
fn run_sink(mut job: SinkJob, stop: &AtomicBool) {
    let t = job.shared.telemetry.clone();
    let mut stream: Option<Box<dyn CaptureStream>> = None;
    while !stop.load(Ordering::Relaxed) {
        if let Some(s) = stream.as_ref() {
            if !s.is_alive() {
                stream = None;
                t.set_status(BlockState::Error, Some("Disconnected"), Some("Device disconnected".into()));
                job.next_try = retry_in(1);
            } else if s.needs_restart() {
                stream = None;
                job.next_try = Instant::now();
            }
        }
        if stream.is_none() && Instant::now() >= job.next_try {
            match ar_capture::open_output(&job.device, &job.shared) {
                Ok(s) => {
                    stream = Some(Box::new(s));
                    t.set_state(BlockState::Running, None);
                }
                Err(CaptureError::DeviceMissing) => {
                    t.set_status(BlockState::Error, Some("Disconnected"), Some("Device disconnected".into()));
                    job.next_try = retry_in(2);
                }
                Err(e) => {
                    t.set_status(BlockState::Error, Some("Error"), Some(e.to_string()));
                    job.next_try = retry_in(2);
                }
            }
        }
        std::thread::park_timeout(POLL);
    }
    drop(stream);
    t.set_state(BlockState::Idle, None);
}

#[cfg(test)]
mod tests {
    use ar_graph::{RecordFormat, RecorderParams};

    use super::*;

    #[test]
    fn application_metadata_follows_the_recorded_path() {
        let mut session = Session::new("Interview");
        let mut app = |name: &str| {
            session.add_block(
                BlockKind::Application(ar_graph::ApplicationParams {
                    app: Some(AppRef {
                        display_name: name.into(),
                        ..Default::default()
                    }),
                }),
                [0.; 2],
            )
        };
        let call = app("Call");
        let music = app("Music");
        let level = session.add_block(BlockKind::Meter, [0.; 2]);
        let first = session.add_block(BlockKind::Recorder(RecorderParams::default()), [0.; 2]);
        let mix = session.add_block(BlockKind::Recorder(RecorderParams::default()), [0.; 2]);
        for (src, dst) in [(call, level), (level, first), (level, mix), (music, mix)] {
            session.connect(src, dst).expect("valid connection");
        }
        assert_eq!(recorder_apps(&session, first), ["Call"]);
        assert_eq!(recorder_apps(&session, mix), ["Call", "Music"]);
    }

    #[test]
    fn stopping_while_paused_finalizes_one_take_after_resume() {
        let mut session = Session::new("Pause test");
        // An unconnected meter supplies silence without opening any devices.
        let meter = session.add_block(BlockKind::Meter, [0.; 2]);
        let recorder = session.add_block(
            BlockKind::Recorder(RecorderParams {
                format: RecordFormat::Wav { bits: 16 },
                ..Default::default()
            }),
            [0.; 2],
        );
        session.connect(meter, recorder).expect("meter feeds recorder");
        let opts = StartOptions {
            default_folder: std::env::temp_dir().join(format!("ar-pause-{}", session.id)),
            local_offset: time::UtcOffset::UTC,
        };
        let runtime = SessionRuntime::start(&session, &opts);
        let clock = runtime.telemetry.clone();
        assert!(!runtime.is_paused());
        for _ in 0..2 {
            let before = runtime.seconds();
            runtime.set_paused(false);
            let deadline = Instant::now() + Duration::from_secs(2);
            while runtime.seconds() <= before {
                assert!(Instant::now() < deadline, "recording clock did not advance");
                std::thread::sleep(Duration::from_millis(1));
            }
            runtime.set_paused(true);
            assert!(runtime.is_paused());
            // A quantum that began before the pause may still complete.
            let at_pause = clock.frames.load(Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(25));
            assert!(clock.frames.load(Ordering::Relaxed) <= at_pause + ar_engine::QUANTUM as u64);
        }
        let takes = runtime.stop();
        let [take] = takes.as_slice() else { panic!("expected a single take") };
        assert!(take.error.is_none(), "{:?}", take.error);
        let frames = clock.frames.load(Ordering::Relaxed);
        assert_eq!(take.duration_ms, frames * 1000 / u64::from(ar_engine::SAMPLE_RATE));
        std::fs::remove_file(&take.path).expect("finished WAV file");
        std::fs::remove_dir(&opts.default_folder).expect("no extra takes or unfinished journals");
    }
}
