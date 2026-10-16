//! Session audio engine: a real-time thread per session, clocked by the
//! system monotonic clock, with drift-compensated endpoints for every source
//! and output device.

mod endpoint;
mod engine;
mod resample;
mod telemetry;

pub use ar_dsp::{AudioBuf, QUANTUM, SAMPLE_RATE};
pub use endpoint::{
    SinkReader, SinkShared, SinkWriter, SourceReader, SourceShared, SourceWriter, sink_endpoint,
    source_endpoint,
};
pub use engine::{BlockRuntime, Engine, EngineHandle, RecorderFeed, encode_params};
pub use resample::StreamResampler;
pub use telemetry::{BlockState, BlockTelemetry, SessionTelemetry};
