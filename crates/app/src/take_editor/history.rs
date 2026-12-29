//! Edits are expressed in output frames. Only the current timeline goes in
//! the recording index. Undo restores the view and selection as well.
use std::ops::Range;

use ar_library::edits::{Edit, Effect, EffectKind, Timeline};

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Snapshot {
    pub timeline: Timeline,
    pub selection: Option<Range<u64>>,
    pub cursor: u64,
}

impl Snapshot {
    pub fn saved(&self) -> Option<&Timeline> {
        (self.timeline != Timeline::new(self.timeline.source_frames())).then_some(&self.timeline)
    }

    pub fn range(&self) -> Range<u64> {
        self.selection.clone().unwrap_or(0..self.timeline.frames())
    }

    fn edited(&self, edit: Edit) -> Result<Self, String> {
        let range = self.range();
        let mut next = self.clone();
        let cut = matches!(edit, Edit::Cut);
        let trim = matches!(edit, Edit::Trim);
        next.timeline.apply(range.clone(), edit)?;
        if cut || trim {
            next.selection = None;
        }
        next.cursor = if trim { 0 } else { range.start.min(next.timeline.frames()) };
        Ok(next)
    }
}

pub(super) enum Change {
    Effects(Vec<Effect>),
    Undo,
    Redo,
    Reset,
    Apply(Edit),
}

pub(super) struct History {
    pub now: Snapshot,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
}

impl History {
    pub fn new(timeline: Timeline) -> Self {
        Self {
            now: Snapshot {
                timeline,
                selection: None,
                cursor: 0,
            },
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Only advance the stacks after the index has actually been saved.
    pub fn change(
        &mut self,
        mut change: Change,
        save: impl FnOnce(Option<&Timeline>) -> Result<(), String>,
    ) -> Result<(), String> {
        let next = match &mut change {
            Change::Effects(effects) => {
                let mut next = self.now.clone();
                next.timeline.effects = std::mem::take(effects);
                next.timeline.validate()?;
                Some(next)
            }
            Change::Undo => self.undo.last().cloned(),
            Change::Redo => self.redo.last().cloned(),
            Change::Reset => Some(Snapshot {
                timeline: Timeline::new(self.now.timeline.source_frames()),
                selection: None,
                cursor: 0,
            }),
            Change::Apply(edit) => Some(self.now.edited(*edit)?),
        };
        let Some(next) = next else { return Ok(()) };
        if next.timeline == self.now.timeline {
            return Ok(());
        }
        save(next.saved())?;
        let prev = std::mem::replace(&mut self.now, next);
        match change {
            Change::Undo => {
                self.undo.pop();
                self.redo.push(prev);
            }
            Change::Redo => {
                self.redo.pop();
                self.undo.push(prev);
            }
            Change::Reset | Change::Apply(_) | Change::Effects(_) => {
                self.redo.clear();
                self.undo.push(prev);
                // Plug-in presets may be large. Keep at least one undo
                // even for an unusually large serialised plug-in state.
                let mut bytes = 0;
                let keep = self
                    .undo
                    .iter()
                    .rev()
                    .take(64)
                    .take_while(|step| {
                        bytes += step
                            .timeline
                            .effects
                            .iter()
                            .map(|fx| match &fx.kind {
                                EffectKind::Vst3(p) => p.state.len(),
                                _ => 0,
                            })
                            .sum::<usize>();
                        bytes <= 32 * 1024 * 1024
                    })
                    .count()
                    .max(1);
                self.undo.drain(..self.undo.len() - keep);
            }
        }
        Ok(())
    }
}

/// Project the original overview into output coordinates without decoding
/// an entire long recording after each edit. Audio uses exact per-frame gain.
pub(super) fn overview(timeline: &Timeline, peaks: &[(f32, f32)]) -> Vec<(f32, f32)> {
    if peaks.is_empty() {
        return Vec::new();
    }
    let frames = timeline.frames();
    // Analysis combines pairs of complete buckets and keeps a partial tail.
    let width = timeline.source_frames().div_ceil(peaks.len() as u64);
    let count = peaks.len().min(frames as usize) as u64;
    let mut result = Vec::with_capacity(count as usize);
    let mut start = 0;
    let mut spans = timeline.segments().iter();
    let Some(mut segment) = spans.next() else { return result };
    for column in 0..count {
        let mut at = column * frames / count;
        let end = (column + 1) * frames / count;
        let mut lo = 0.0_f32;
        let mut hi = 0.0_f32;
        while at < end {
            if at >= start + segment.len {
                start += segment.len;
                let Some(next) = spans.next() else { return result };
                segment = next;
            }
            let stop = end.min(start + segment.len);
            let scale = segment.gain_at(u64::midpoint(at, stop - 1) - start);
            let first = (segment.source_start + (at - start)) / width;
            let last = (segment.source_start + (stop - 1 - start)) / width;
            for &(a, b) in &peaks[first as usize..=last as usize] {
                lo = lo.min(a * scale);
                hi = hi.max(b * scale);
            }
            at = stop;
        }
        result.push((lo, hi));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_undo_keeps_the_latest_edit_and_supports_restoring_original() -> Result<(), String> {
        let mut h = History::new(Timeline::new(100));
        for _ in 0..70 {
            h.now.selection = Some(0..1);
            h.change(Change::Apply(Edit::Cut), |_| Ok(()))?;
        }
        assert_eq!(h.now.timeline.frames(), 30);
        for _ in 0..64 {
            h.change(Change::Undo, |_| Ok(()))?;
        }
        assert!(!h.can_undo());
        assert_eq!(h.now.timeline.frames(), 94);
        for _ in 0..64 {
            h.change(Change::Redo, |_| Ok(()))?;
        }
        assert_eq!(h.now.timeline.frames(), 30);
        h.change(Change::Reset, |t| {
            assert!(t.is_none());
            Ok(())
        })?;
        assert_eq!(h.now.timeline.frames(), 100);
        Ok(())
    }

    #[test]
    fn history_only_moves_if_saved() -> Result<(), String> {
        let mut h = History::new(Timeline::new(480));
        h.now.selection = Some(120..240);
        let old = h.now.clone();
        h.change(Change::Apply(Edit::Cut), |t| {
            assert_eq!(t.map(Timeline::frames), Some(360));
            Ok(())
        })?;
        let after = h.now.clone();
        assert_eq!(after.cursor, 120);
        assert!(h.change(Change::Undo, |_| Err("disk full".into())).is_err());
        assert_eq!(h.now, after);
        assert!(!h.can_redo());
        h.change(Change::Undo, |t| {
            assert!(t.is_none());
            Ok(())
        })?;
        assert_eq!(h.now, old);
        h.change(Change::Redo, |_| Ok(()))?;
        assert_eq!(h.now, after);
        h.change(Change::Reset, |_| Ok(()))?;
        assert!(h.now.saved().is_none());
        h.change(Change::Undo, |_| Ok(()))?;
        assert_eq!(h.now, after);
        h.change(Change::Apply(Edit::Mute), |_| Ok(()))?;
        assert!(!h.can_redo());
        Ok(())
    }

    #[test]
    fn overview_reflects_trim_and_mute() -> Result<(), String> {
        let mut t = Timeline::new(400);
        t.apply(100..300, Edit::Trim)?;
        t.apply(0..100, Edit::Mute)?;
        let peaks = [(0., 1.), (-0.2, 0.2), (-0.5, 0.75), (-1., 1.)];
        assert_eq!(overview(&t, &peaks), [(0., 0.), (0., 0.), (-0.5, 0.75), (-0.5, 0.75)]);
        Ok(())
    }
}

#[cfg(test)]
mod effect_tests {
    use super::*;

    #[test]
    fn undo_redo_restore_effect_order_scope_and_bypass() -> Result<(), String> {
        let mut h = History::new(Timeline::new(100));
        let fx = vec![
            Effect {
                kind: EffectKind::Gain(0.5),
                range: Some(10..50),
                enabled: true,
            },
            Effect {
                kind: EffectKind::Gain(1.5),
                range: None,
                enabled: true,
            },
        ];
        h.change(Change::Effects(fx.clone()), |_| Ok(()))?;
        let mut next = fx.clone();
        next.reverse();
        next[1].enabled = false;
        assert!(
            h.change(Change::Effects(next.clone()), |_| Err("disk full".into()))
                .is_err()
        );
        assert_eq!(h.now.timeline.effects, fx);
        h.change(Change::Effects(next.clone()), |_| Ok(()))?;
        h.now.selection = Some(0..20);
        h.change(Change::Apply(Edit::Cut), |_| Ok(()))?;
        assert_eq!(h.now.timeline.effects[1].range, Some(0..30));
        h.change(Change::Undo, |_| Ok(()))?;
        assert_eq!(h.now.timeline.effects, next);
        h.change(Change::Undo, |_| Ok(()))?;
        assert_eq!(h.now.timeline.effects, fx);
        h.change(Change::Redo, |_| Ok(()))?;
        assert_eq!(h.now.timeline.effects, next);
        Ok(())
    }
}
