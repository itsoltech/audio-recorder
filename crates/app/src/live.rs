//! Snapshot of a running session's telemetry, refreshed ~30 times per
//! second by the session window and read by the editor and inspector.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use ar_engine::BlockState;
use ar_graph::{BlockId, SessionId};
use gpui_kit::*;

use crate::state::AppState;

#[derive(Debug, Clone, Default)]
pub struct BlockLiveView {
    /// Displayed peak per channel with a slow fall-off (linear 0..1+).
    pub peak: [f32; 2],
    pub rms: [f32; 2],
    pub clip_until: Option<Instant>,
    pub state: Option<BlockState>,
    /// Short status shown on the block, e.g. "Not running".
    pub label: Option<&'static str>,
    pub message: Option<String>,
    pub underruns: u32,
    /// Compressor and Limiter: detector level (linear) and gain reduction
    /// (dB), falling back slowly like the meters.
    pub dyn_level: f32,
    pub reduction_db: f32,
}

impl BlockLiveView {
    pub fn clipping(&self) -> bool {
        self.clip_until.is_some_and(|t| t > Instant::now())
    }
}

pub struct SessionLive {
    pub session: SessionId,
    pub running: bool,
    pub seconds: f64,
    pub blocks: HashMap<BlockId, BlockLiveView>,
    _task: Option<Task<()>>,
}

impl SessionLive {
    pub fn new(session: SessionId, cx: &mut Context<Self>) -> Self {
        let task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(33))
                    .await;
                if this.update(cx, |live, cx| live.refresh(cx)).is_err() {
                    break;
                }
            }
        });
        Self {
            session,
            running: false,
            seconds: 0.0,
            blocks: HashMap::new(),
            _task: Some(task),
        }
    }

    pub fn block(&self, id: BlockId) -> Option<&BlockLiveView> {
        self.blocks.get(&id)
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let state = AppState::global(cx);
        let state = state.read(cx);
        let Some(rt) = state.runtimes.get(&self.session) else {
            if self.running {
                self.running = false;
                self.blocks.clear();
                cx.notify();
            }
            return;
        };
        self.running = true;
        self.seconds = rt.seconds();
        let now = Instant::now();
        for (id, live) in &rt.blocks {
            let levels = live.telemetry.take_levels();
            let v = self.blocks.entry(*id).or_default();
            for c in 0..2 {
                // Fall back by about 20 dB per second.
                let fallen = v.peak[c] * 0.86;
                v.peak[c] = levels.peak[c].max(fallen);
                v.rms[c] = levels.rms[c];
            }
            let (level, reduction) = live.telemetry.take_dynamics();
            v.dyn_level = level.max(v.dyn_level * 0.86);
            // Releases at about 20 dB per second.
            v.reduction_db = reduction.max(v.reduction_db - 0.66);
            if levels.clip {
                v.clip_until = Some(now + Duration::from_millis(1500));
            }
            v.state = Some(live.telemetry.state());
            v.message = live.telemetry.message();
            v.label = live.telemetry.label();
            v.underruns = live
                .telemetry
                .underruns
                .load(std::sync::atomic::Ordering::Relaxed);
        }
        cx.notify();
    }
}

pub fn format_clock(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// Session time as on a tape counter: hours, minutes and seconds.
pub fn format_counter(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    format!("{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
}

/// Meter position (0..1) of a linear level on a -60..0 dB scale.
pub fn meter_pos(level: f32) -> f32 {
    let db = 20.0 * level.max(1e-6).log10();
    ((db + 60.0) / 60.0).clamp(0.0, 1.0)
}
