use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use ar_dsp::ParamBank;
use ar_engine::{
    BlockRuntime, BlockTelemetry, Engine, QUANTUM, RecorderFeed, SAMPLE_RATE, SessionTelemetry, SinkReader,
    SourceWriter, sink_endpoint, source_endpoint,
};
use ar_graph::{BlockKind, ChannelSel, OutputDeviceParams, RecorderParams, Session, VolumeParams};
use rtrb::{Consumer, RingBuffer};

// Long enough for the source and monitor buffers to settle after a change.
const FRAMES: usize = QUANTUM * 20;

struct TestSession {
    engine: Engine,
    clock: Arc<SessionTelemetry>,
    input: SourceWriter,
    monitor: SinkReader,
    feeds: [Consumer<f32>; 2],
}

impl TestSession {
    fn new() -> Self {
        let mut session = Session::new("Pause test");
        let gain = BlockKind::Volume(VolumeParams {
            gain_db: -6.0,
            muted: false,
        });
        let source = session.add_block(BlockKind::SystemAudio, [0.; 2]);
        let volume = session.add_block(gain.clone(), [0.; 2]);
        let output = session.add_block(BlockKind::OutputDevice(OutputDeviceParams::default()), [0.; 2]);
        session.connect(source, volume).expect("input feeds gain");
        session.connect(volume, output).expect("gain feeds monitor");
        let recorders = std::array::from_fn(|_| {
            let id = session.add_block(BlockKind::Recorder(RecorderParams::default()), [0.; 2]);
            session.connect(volume, id).expect("gain feeds recorder");
            id
        });
        let blocks: HashMap<_, _> = session
            .blocks
            .iter()
            .map(|b| (b.id, Arc::new(BlockTelemetry::default())))
            .collect();
        let (input, reader) = source_endpoint(blocks[&source].clone());
        let (writer, monitor) = sink_endpoint(blocks[&output].clone());
        let processor = BlockRuntime::processor(&gain, true, Arc::new(ParamBank::default())).expect("gain processor");
        let mut runtimes = HashMap::from([
            (source, BlockRuntime::Source(reader)),
            (volume, processor),
            (output, BlockRuntime::Output(writer)),
        ]);
        let feeds = recorders.map(|id| {
            let (producer, consumer) = RingBuffer::new(SAMPLE_RATE as usize * 2);
            runtimes.insert(id, BlockRuntime::Recorder(RecorderFeed::new(producer)));
            consumer
        });
        let clock = Arc::new(SessionTelemetry::default());
        Self {
            engine: Engine::new(&session, runtimes, &blocks, clock.clone()),
            clock,
            input: input.writer(SAMPLE_RATE, ChannelSel::default()),
            monitor: monitor.reader(SAMPLE_RATE),
            feeds,
        }
    }

    fn process(&mut self, sample: f32) -> f32 {
        let mut out = [0.; QUANTUM * 2];
        for _ in 0..FRAMES / QUANTUM {
            self.input.write(&[sample; QUANTUM * 2], 2);
            self.engine.process_quantum();
            self.monitor.read(&mut out, 2);
        }
        out[0]
    }

    fn assert_recorded(&self, frames: usize) {
        assert_eq!(self.clock.frames.load(Ordering::Relaxed), frames as u64);
        for feed in &self.feeds {
            assert_eq!(feed.slots(), frames * 2);
        }
    }
}

#[test]
fn pause_skips_audio_in_both_recorders_but_keeps_live_processing() {
    let mut session = TestSession::new();
    session.process(0.25);
    session.assert_recorded(FRAMES);
    session.clock.paused.store(true, Ordering::Relaxed);
    // Both changes reach the monitor with the live gain applied during pause.
    assert!((session.process(0.75) - 0.375).abs() < 0.01);
    assert!((session.process(-0.5) + 0.25).abs() < 0.01);
    session.assert_recorded(FRAMES);
    session.clock.paused.store(false, Ordering::Relaxed);
    session.process(-0.5);
    session.assert_recorded(2 * FRAMES);
    for mut feed in session.feeds {
        let mut samples = vec![0.; 4 * FRAMES];
        feed.pop_entire_slice(&mut samples).unwrap();
        // The two recorded regions meet with no silence or replay of buffered audio.
        let (before, after) = samples.split_at(2 * FRAMES);
        assert!((before[before.len() - 1] - 0.125).abs() < 0.01);
        assert!(after.iter().all(|s| (s + 0.25).abs() < 0.01));
    }
}

#[test]
fn stopping_a_paused_session_closes_only_its_own_feeds() {
    let mut a = TestSession::new();
    let mut b = TestSession::new();
    a.process(0.5);
    a.clock.paused.store(true, Ordering::Relaxed);
    a.process(0.5);
    b.process(0.5);
    a.assert_recorded(FRAMES);
    b.assert_recorded(FRAMES);
    drop(a.engine);
    for feed in a.feeds {
        assert!(feed.is_abandoned());
        assert_eq!(feed.slots(), FRAMES * 2);
    }
    b.process(0.5);
    b.assert_recorded(2 * FRAMES);
}
