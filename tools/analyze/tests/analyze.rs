use ar_analyze::{continuity, detect_clicks, sync, window_rms_db};
use std::f32::consts::TAU;

const SR: u32 = 48_000;

fn sine(len: usize, freq: f32, amp: f32) -> Vec<f32> {
    (0..len)
        .map(|n| amp * (TAU * freq * n as f32 / SR as f32).sin())
        .collect()
}

#[test]
fn clean_sine_has_no_discontinuities() {
    let s = sine(SR as usize * 2, 1000.0, 0.25);
    assert_eq!(continuity(&s, SR, 1000.0).discontinuities, [] as [usize; 0]);
}

#[test]
fn continuity_detects_inserted_gap() {
    let mut s = sine(SR as usize * 2, 1000.0, 0.25);
    // Remove 10 ms in the middle: phase jumps.
    s.drain(48_000..48_480 + 7);
    let r = continuity(&s, SR, 1000.0);
    assert_eq!(r.discontinuities.len(), 1, "{:?}", r.discontinuities);
    assert!((r.discontinuities[0] as i64 - 48_000).abs() < 4);
}

#[test]
fn continuity_detects_dropout_to_silence() {
    let mut s = sine(SR as usize, 1000.0, 0.25);
    for x in &mut s[20_000..20_240] {
        *x = 0.0;
    }
    assert_ne!(continuity(&s, SR, 1000.0).discontinuities, [] as [usize; 0]);
}

#[test]
fn smooth_level_change_is_not_a_discontinuity() {
    let mut s = sine(SR as usize, 1000.0, 0.25);
    // 20 ms ramp from 1.0 to 0.25 gain.
    for (i, x) in s.iter_mut().enumerate().skip(10_000) {
        let t = ((i - 10_000) as f32 / 960.0).min(1.0);
        *x *= 1.0 - 0.75 * t;
    }
    assert_eq!(continuity(&s, SR, 1000.0).discontinuities, [] as [usize; 0]);
}

fn clicks(len: usize, at: &[usize]) -> Vec<f32> {
    let mut s = vec![0.0; len];
    for &p in at {
        for k in 0..24 {
            s[p + k] = if k % 2 == 0 { 0.9 } else { -0.9 };
        }
    }
    s
}

#[test]
fn detects_clicks_on_top_of_sine() {
    let mut s = sine(SR as usize * 3, 1000.0, 0.25);
    let c = clicks(s.len(), &[10_000, 60_000, 110_000]);
    for (a, b) in s.iter_mut().zip(c) {
        *a += b;
    }
    let found = detect_clicks(&s, SR);
    assert_eq!(found.len(), 3, "{found:?}");
    assert!((found[1] as i64 - 60_000).abs() <= 2);
}

#[test]
fn sync_measures_known_offset_and_drift() {
    let a = clicks(SR as usize * 40, &[48_000, 528_000, 1_008_000, 1_488_000]);
    // 23 ms late at the start, drifting 1 ms per click.
    let shift = |p: usize, i: usize| p + 1_104 + i * 48;
    let b = clicks(
        SR as usize * 40,
        &[
            shift(48_000, 0),
            shift(528_000, 1),
            shift(1_008_000, 2),
            shift(1_488_000, 3),
        ],
    );
    let r = sync(&a, &b, SR);
    assert_eq!(r.pairs, 4);
    assert!((r.first_offset_ms - 23.0).abs() < 0.5, "{r:?}");
    assert!((r.drift_ms - 3.0).abs() < 0.5, "{r:?}");
}

#[test]
fn window_rms_reports_db() {
    let s = sine(SR as usize, 1000.0, 1.0);
    let w = window_rms_db(&s, SR, 20.0);
    assert_eq!(w.len(), 50);
    assert!((w[10] - (-3.01)).abs() < 0.1);
}
