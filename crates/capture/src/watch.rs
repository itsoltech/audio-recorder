//! Names the platform call each capture thread is inside, so that a call
//! which does not return shows up in the log instead of as a silent hang.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{Duration, Instant};

/// How long a call may take before it is reported.
const STALL: Duration = Duration::from_secs(3);

struct Entry {
    thread: String,
    op: &'static str,
    since: Instant,
    reported: bool,
}

fn ops() -> &'static Mutex<HashMap<u64, Entry>> {
    static OPS: OnceLock<Mutex<HashMap<u64, Entry>>> = OnceLock::new();
    OPS.get_or_init(Default::default)
}

pub(crate) struct OpGuard(u64);

/// Marks the current thread as being inside `name` until the guard drops.
pub(crate) fn op(name: &'static str) -> OpGuard {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    static WATCHDOG: Once = Once::new();
    WATCHDOG.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("ar-capture-watchdog".into())
            .spawn(watchdog);
    });
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let entry = Entry {
        thread: std::thread::current().name().unwrap_or("unnamed").to_string(),
        op: name,
        since: Instant::now(),
        reported: false,
    };
    if let Ok(mut m) = ops().lock() {
        m.insert(id, entry);
    }
    OpGuard(id)
}

impl Drop for OpGuard {
    fn drop(&mut self) {
        let entry = ops().lock().ok().and_then(|mut m| m.remove(&self.0));
        if let Some(e) = entry.filter(|e| e.reported) {
            tracing::warn!(
                "{} returned from {} after {:.1} s",
                e.thread,
                e.op,
                e.since.elapsed().as_secs_f64()
            );
        }
    }
}

fn watchdog() {
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let Ok(mut m) = ops().lock() else { continue };
        for e in m.values_mut().filter(|e| !e.reported && e.since.elapsed() >= STALL) {
            e.reported = true;
            tracing::warn!(
                "{} is stuck in {} for {} s",
                e.thread,
                e.op,
                e.since.elapsed().as_secs()
            );
        }
    }
}
