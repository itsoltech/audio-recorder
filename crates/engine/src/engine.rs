use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ar_dsp::{Bypass, Compressor, Denoise, Eq5, Limiter, MAX_PARAMS, ParamBank, ParamCodec, Processor, Volume};
use ar_graph::{BlockId, BlockKind, Session};
use rtrb::Producer;

use crate::endpoint::{SinkWriter, SourceReader};
use crate::telemetry::{BlockState, BlockTelemetry, SessionTelemetry};
use crate::{AudioBuf, QUANTUM, SAMPLE_RATE};

/// Stereo 48 kHz feed into a recorder thread.
pub struct RecorderFeed {
    pub producer: Producer<f32>,
    interleaved: Vec<f32>,
}

impl RecorderFeed {
    pub fn new(producer: Producer<f32>) -> Self {
        Self {
            producer,
            interleaved: vec![0.0; QUANTUM * 2],
        }
    }

    fn write(&mut self, buf: &AudioBuf, telemetry: &BlockTelemetry) {
        for i in 0..QUANTUM {
            self.interleaved[i * 2] = buf.ch[0][i];
            self.interleaved[i * 2 + 1] = buf.ch[1][i];
        }
        match self.producer.write_chunk_uninit(QUANTUM * 2) {
            Ok(chunk) => {
                chunk.fill_from_iter(self.interleaved.iter().copied());
            }
            Err(_) => {
                telemetry
                    .dropped_frames
                    .fetch_add(QUANTUM as u64, Ordering::Relaxed);
            }
        }
    }
}

/// What a block does at run time.
pub enum BlockRuntime {
    Source(SourceReader),
    Processor {
        /// Boxed: its buffers would make every other variant as large.
        bypass: Box<Bypass>,
        params: Arc<ParamBank>,
        version: u32,
    },
    Meter,
    Output(SinkWriter),
    Recorder(RecorderFeed),
    /// No runtime available (e.g. unsupported on this system): silence.
    Silent,
}

impl BlockRuntime {
    /// Builds the processor for a processing block, reading its initial
    /// parameters from `params`.
    pub fn processor(kind: &BlockKind, enabled: bool, params: Arc<ParamBank>) -> Option<Self> {
        let p: Box<dyn Processor> = match kind {
            BlockKind::Volume(p) => Box::new(Volume::new(p)),
            BlockKind::Limiter(p) => Box::new(Limiter::new(p)),
            BlockKind::Compressor(p) => Box::new(Compressor::new(p)),
            BlockKind::Eq5(p) => Box::new(Eq5::new(p)),
            BlockKind::SpeechDenoise(p) => Box::new(Denoise::new(p)),
            _ => return None,
        };
        params.set_enabled(enabled);
        Some(BlockRuntime::Processor {
            bypass: Box::new(Bypass::new(p, enabled)),
            version: params.version(),
            params,
        })
    }
}

/// Encodes the parameters of a processing block for its `ParamBank`.
pub fn encode_params(kind: &BlockKind) -> Option<Vec<f32>> {
    Some(match kind {
        BlockKind::Volume(p) => p.encode(),
        BlockKind::Limiter(p) => p.encode(),
        BlockKind::Compressor(p) => p.encode(),
        BlockKind::Eq5(p) => p.encode(),
        BlockKind::SpeechDenoise(p) => p.encode(),
        _ => return None,
    })
}

struct Node {
    runtime: BlockRuntime,
    inputs: Vec<usize>,
    telemetry: Arc<BlockTelemetry>,
}

pub struct Engine {
    name: String,
    nodes: Vec<Node>,
    bufs: Vec<AudioBuf>,
    scratch: AudioBuf,
    param_scratch: [f32; MAX_PARAMS],
    session: Arc<SessionTelemetry>,
}

impl Engine {
    /// Compiles the session graph. Every block must have a runtime and a
    /// telemetry entry.
    pub fn new(
        session: &Session,
        mut runtimes: HashMap<BlockId, BlockRuntime>,
        telemetry: &HashMap<BlockId, Arc<BlockTelemetry>>,
        session_telemetry: Arc<SessionTelemetry>,
    ) -> Self {
        let order = session.topo_order();
        let index: HashMap<BlockId, usize> = order.iter().enumerate().map(|(i, id)| (*id, i)).collect();
        let nodes: Vec<Node> = order
            .iter()
            .map(|id| Node {
                runtime: runtimes.remove(id).unwrap_or(BlockRuntime::Silent),
                inputs: session.inputs_of(*id).iter().map(|i| index[i]).collect(),
                telemetry: telemetry
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| Arc::new(BlockTelemetry::default())),
            })
            .collect();
        let n = nodes.len();
        Self {
            name: session.name.clone(),
            nodes,
            bufs: vec![AudioBuf::default(); n],
            scratch: AudioBuf::default(),
            param_scratch: [0.0; MAX_PARAMS],
            session: session_telemetry,
        }
    }

    /// Processes one quantum of the whole graph.
    pub fn process_quantum(&mut self) {
        // Use the same boundary for every recorder and the tape counter.
        // Sources, effects, meters and monitors keep processing live audio.
        let paused = self.session.paused.load(Ordering::Relaxed);
        for i in 0..self.nodes.len() {
            self.scratch.clear();
            for &input in &self.nodes[i].inputs {
                self.scratch.add_from(&self.bufs[input]);
            }
            let node = &mut self.nodes[i];
            match &mut node.runtime {
                BlockRuntime::Source(reader) => {
                    reader.read(&mut self.scratch);
                }
                BlockRuntime::Processor {
                    bypass,
                    params,
                    version,
                } => {
                    let v = params.version();
                    if v != *version {
                        *version = v;
                        params.load(&mut self.param_scratch);
                        bypass.set_params(&self.param_scratch);
                    }
                    bypass.set_enabled(params.enabled());
                    bypass.process(&mut self.scratch);
                    if let Some(d) = bypass.dynamics() {
                        node.telemetry.record_dynamics(d.level, d.reduction_db);
                    }
                }
                BlockRuntime::Meter => {}
                BlockRuntime::Output(writer) => writer.write(&self.scratch),
                BlockRuntime::Recorder(feed) => {
                    if !paused {
                        feed.write(&self.scratch, &node.telemetry);
                    }
                }
                BlockRuntime::Silent => self.scratch.clear(),
            }
            node.telemetry.record_levels(&self.scratch.levels());
            self.bufs[i].copy_from(&self.scratch);
        }
        if !paused {
            self.session.frames.fetch_add(QUANTUM as u64, Ordering::Relaxed);
        }
    }

    /// Starts the real-time thread.
    pub fn start(mut self) -> EngineHandle {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let session = self.session.clone();
        for node in &self.nodes {
            if matches!(node.runtime, BlockRuntime::Processor { .. } | BlockRuntime::Meter) {
                node.telemetry.set_state(BlockState::Running, None);
            }
        }
        session.frames.store(0, Ordering::Relaxed);
        session.running.store(true, Ordering::Relaxed);
        let join = std::thread::Builder::new()
            .name(format!("ar-session {}", self.name))
            .spawn(move || {
                let _rt = audio_thread_priority::promote_current_thread_to_real_time(QUANTUM as u32, SAMPLE_RATE)
                    .map_err(|e| tracing::warn!("real-time priority unavailable: {e}"))
                    .ok();
                self.run(&stop_flag);
                self.session.running.store(false, Ordering::Relaxed);
                // Dropping `self` here closes recorder feeds, which tells the
                // recorder threads to finish their files.
            })
            .expect("spawn session thread");
        EngineHandle {
            stop,
            join: Some(join),
            session,
        }
    }

    fn run(&mut self, stop: &AtomicBool) {
        let start = Instant::now();
        let quantum = Duration::from_secs_f64(QUANTUM as f64 / f64::from(SAMPLE_RATE));
        let mut done: u64 = 0;
        while !stop.load(Ordering::Relaxed) {
            let elapsed = start.elapsed();
            let due = (elapsed.as_secs_f64() * f64::from(SAMPLE_RATE)) as u64 / QUANTUM as u64;
            if due > done + (u64::from(SAMPLE_RATE) * 2 / QUANTUM as u64) {
                // More than 2 s behind (system sleep or a stall): skip ahead
                // instead of bursting minutes of audio.
                tracing::warn!(
                    "session thread {} s behind; skipping",
                    (due - done) * QUANTUM as u64 / u64::from(SAMPLE_RATE)
                );
                self.session.late_wakeups.fetch_add(1, Ordering::Relaxed);
                done = due;
            }
            while done < due {
                self.process_quantum();
                done += 1;
            }
            let next = quantum * (done as u32 + 1);
            let now = start.elapsed();
            spin_sleep(next.saturating_sub(now));
        }
    }
}

fn spin_sleep(d: Duration) {
    // Sleep most of the interval, leaving a small margin for scheduler
    // latency; precision of a few hundred microseconds is enough here.
    if d > Duration::from_micros(500) {
        std::thread::sleep(d.saturating_sub(Duration::from_micros(300)));
    }
}

pub struct EngineHandle {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    pub session: Arc<SessionTelemetry>,
}

impl EngineHandle {
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for EngineHandle {
    fn drop(&mut self) {
        self.stop();
    }
}
