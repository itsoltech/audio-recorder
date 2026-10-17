//! Motion of the interface, timed with the transitions.dev motion tokens:
//! a tween for values that follow state (panel widths, module positions)
//! and a swap for content replaced in place (labels, counter digits). GPUI
//! cannot blur or scale arbitrary elements, so the transitions keep their
//! timing and easing and move by offset, size and opacity instead. With
//! the system's Reduce Motion setting every change is immediate.

use std::time::{Duration, Instant};

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Text swap, tooltip appear.
pub const QUICK: Duration = Duration::from_millis(150);
/// Icon swap, accordion expand and collapse.
pub const FAST: Duration = Duration::from_millis(250);
/// Card resize and position change.
pub const RESIZE: Duration = Duration::from_millis(300);
/// Panel close.
pub const MEDIUM: Duration = Duration::from_millis(350);
/// Panel open.
pub const SLOW: Duration = Duration::from_millis(400);

/// Vertical travel of a text swap.
pub const TEXT_DISTANCE: f32 = 4.0;

pub type Ease = fn(f32) -> f32;

/// `--ease-smooth-out`, cubic-bezier(0.22, 1, 0.36, 1): open, close,
/// resize and position changes.
pub fn smooth_out(t: f32) -> f32 {
    cubic_bezier(0.22, 1.0, 0.36, 1.0, t)
}

/// `--ease-in-out`: text and icon swaps.
pub fn in_out(t: f32) -> f32 {
    cubic_bezier(0.42, 0.0, 0.58, 1.0, t)
}

/// Easing of the spinning counter reels, cubic-bezier(0.16, 1, 0.3, 1).
pub fn reel(t: f32) -> f32 {
    cubic_bezier(0.16, 1.0, 0.3, 1.0, t)
}

/// CSS cubic-bezier timing: `y` at time `t`, solving `x(s) = t` for the
/// curve parameter `s`.
fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let curve = |a: f32, b: f32, s: f32| {
        let u = 1.0 - s;
        3.0 * u * u * s * a + 3.0 * u * s * s * b + s * s * s
    };
    let slope = |a: f32, b: f32, s: f32| {
        let u = 1.0 - s;
        3.0 * u * u * a + 6.0 * u * s * (b - a) + 3.0 * s * s * (1.0 - b)
    };
    let mut s = t;
    for _ in 0..8 {
        let error = curve(x1, x2, s) - t;
        let d = slope(x1, x2, s);
        if error.abs() < 1e-5 || d.abs() < 1e-6 {
            break;
        }
        s = (s - error / d).clamp(0.0, 1.0);
    }
    curve(y1, y2, s)
}

fn duration_for(duration: Duration, cx: &App) -> Duration {
    if cx.reduce_motion() { Duration::ZERO } else { duration }
}

fn fraction(start: Instant, duration: Duration) -> f32 {
    if duration.is_zero() {
        1.0
    } else {
        (start.elapsed().as_secs_f32() / duration.as_secs_f32()).min(1.0)
    }
}

/// A value easing towards its target.
#[derive(Clone, Copy)]
pub struct Tween {
    from: f32,
    to: f32,
    start: Instant,
    duration: Duration,
    ease: Ease,
}

impl Tween {
    pub fn at(value: f32) -> Self {
        Self {
            from: value,
            to: value,
            start: Instant::now(),
            duration: Duration::ZERO,
            ease: smooth_out,
        }
    }

    pub fn value(&self) -> f32 {
        self.from + (self.to - self.from) * (self.ease)(fraction(self.start, self.duration))
    }

    pub fn target(&self) -> f32 {
        self.to
    }

    pub fn is_running(&self) -> bool {
        fraction(self.start, self.duration) < 1.0
    }

    /// Moves to `to` from wherever the value is now, so an interrupted
    /// transition turns around smoothly.
    #[expect(clippy::float_cmp, reason = "the same target as before is not a new transition")]
    pub fn go(&mut self, to: f32, duration: Duration, ease: Ease, cx: &App) {
        if to == self.to {
            return;
        }
        *self = Self {
            from: self.value(),
            to,
            start: Instant::now(),
            duration: duration_for(duration, cx),
            ease,
        };
    }
}

/// Content replaced in place, remembering the outgoing value while the
/// swap runs.
pub struct Swap<T> {
    current: T,
    previous: Option<T>,
    start: Instant,
    duration: Duration,
}

impl<T: Clone + PartialEq> Swap<T> {
    pub fn new(value: T) -> Self {
        Self {
            current: value,
            previous: None,
            start: Instant::now(),
            duration: Duration::ZERO,
        }
    }

    /// Shows `value`; the previous one animates out over `duration`.
    pub fn set(&mut self, value: T, duration: Duration, cx: &App) {
        if value == self.current {
            return;
        }
        self.previous = Some(std::mem::replace(&mut self.current, value));
        self.start = Instant::now();
        self.duration = duration_for(duration, cx);
    }

    pub fn current(&self) -> &T {
        &self.current
    }

    /// The outgoing value and the progress 0..1, while the swap runs.
    pub fn outgoing(&self) -> Option<(&T, f32)> {
        let p = fraction(self.start, self.duration);
        self.previous.as_ref().filter(|_| p < 1.0).map(|v| (v, p))
    }

    pub fn is_running(&self) -> bool {
        self.outgoing().is_some()
    }
}

/// Text replaced in place: the old text leaves upwards and fades, the new
/// one rises in (transitions.dev text states swap).
pub fn text_swap(swap: &Swap<SharedString>) -> Div {
    let current = swap.current().clone();
    match swap.outgoing() {
        None => div().child(current),
        Some((old, p)) => {
            let e = in_out(p);
            div()
                .relative()
                .child(
                    div()
                        .relative()
                        .top(px(TEXT_DISTANCE * (1.0 - e)))
                        .opacity(e)
                        .child(current),
                )
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(-TEXT_DISTANCE * e))
                        .opacity(1.0 - e)
                        .whitespace_nowrap()
                        .child(old.clone()),
                )
        }
    }
}

/// One digit of a tape counter: the new digit rolls up from below while
/// the old one leaves at the top (transitions.dev spinning counter).
pub fn reel_digit(swap: &Swap<char>, height: Pixels) -> Div {
    let current = SharedString::from(swap.current().to_string());
    let h = f32::from(height);
    div()
        .relative()
        .h(height)
        .overflow_hidden()
        .map(|d| match swap.outgoing() {
            None => d.child(current),
            Some((old, p)) => {
                let e = reel(p);
                d.child(div().relative().top(px(h * (1.0 - e))).child(current))
                    .child(div().absolute().left_0().top(px(-h * e)).child(old.to_string()))
            }
        })
}
