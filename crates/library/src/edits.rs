//! Non-destructive edits in 48 kHz frames. Selections are half-open ranges
//! in the current output, while segments always point into the original.

use std::ops::Range;
use std::path::PathBuf;

use ar_graph::BlockKind;
use base64::prelude::{BASE64_STANDARD, Engine as _};
use serde::{Deserialize, Deserializer, Serialize};

pub const MAX_EFFECTS: usize = 32;
/// Maximum length of one plug-in state after base64 encoding.
pub const MAX_VST_STATE_LEN: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Edit {
    /// Keep only the selection.
    Trim,
    /// Remove the selection.
    Cut,
    Mute,
    FadeIn,
    FadeOut,
    /// Multiply by a nonnegative linear gain.
    Gain(f32),
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Timeline {
    source_frames: u64,
    segments: Vec<Segment>,
    /// Applied in order after the segment gains and fades.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<Effect>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Effect {
    pub enabled: bool,
    /// Half-open range in edited 48 kHz frames. `None` covers the entire edit.
    pub range: Option<Range<u64>>,
    pub kind: EffectKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectKind {
    Block(BlockKind),
    Vst3(VstPlugin),
    /// Linear gain for normalization at this position in the chain.
    Gain(f32),
}

/// Stored settings only. The host must check the allowed plug-in roots before use.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VstPlugin {
    pub path: PathBuf,
    /// Base64-encoded state. An empty string selects the plug-in defaults.
    pub state: String,
}

fn validate_effects(effects: &[Effect], frames: u64) -> Result<(), String> {
    if effects.len() > MAX_EFFECTS {
        return Err(format!("A recording can have at most {MAX_EFFECTS} effects"));
    }
    for effect in effects {
        if effect
            .range
            .as_ref()
            .is_some_and(|r| r.is_empty() || r.end > frames)
        {
            return Err("Invalid effect range in the timeline".into());
        }
        match &effect.kind {
            EffectKind::Block(block) => {
                if !matches!(
                    block,
                    BlockKind::Volume(_)
                        | BlockKind::Compressor(_)
                        | BlockKind::Limiter(_)
                        | BlockKind::Eq5(_)
                        | BlockKind::SpeechDenoise(_)
                ) || !block.valid_params()
                {
                    return Err(format!("Invalid {} effect in the timeline", block.title()));
                }
            }
            EffectKind::Vst3(plugin) => {
                if plugin.path.to_str().is_none_or(|path| path.contains('\0'))
                    || !plugin
                        .path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("vst3"))
                {
                    return Err("Invalid VST3 plug-in path".into());
                }
                if plugin.state.len() > MAX_VST_STATE_LEN || BASE64_STANDARD.decode(&plugin.state).is_err() {
                    return Err("Invalid or oversized VST3 plug-in state".into());
                }
            }
            EffectKind::Gain(gain) => {
                if !gain.is_finite() || *gain < 0.0 {
                    return Err("Gain must be finite and nonnegative".into());
                }
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub source_start: u64,
    pub len: u64,
    gain: f32,
    fades: Vec<Fade>,
}

// Keep the full ramp and the position of this piece in it. Cutting a hole
// in a fade must preserve the gain on both sides, even for overlapping fades.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Fade {
    offset: u64,
    len: u64,
    out: bool,
}

impl Segment {
    /// Linear multiplier for both channels at a frame relative to this segment.
    pub fn gain_at(&self, local_frame: u64) -> f32 {
        if local_frame >= self.len {
            return 0.0;
        }
        let mut gain = f64::from(self.gain);
        for fade in &self.fades {
            let last = fade.len - 1;
            let frame = fade.offset + local_frame;
            let distance = if fade.out { last - frame } else { frame };
            gain *= distance as f64 / last as f64;
        }
        gain as f32
    }

    fn split_off(&mut self, at: u64) -> Self {
        let mut right = self.clone();
        right.source_start += at;
        right.len -= at;
        for fade in &mut right.fades {
            fade.offset += at;
        }
        self.len = at;
        right
    }

    // Adjacent mutes and inverse gain changes can remove a previous boundary.
    // Only rejoin pieces when each fade also continues at the next frame.
    fn join(&mut self, right: &Self) -> bool {
        if self.source_start + self.len != right.source_start
            || self.gain.to_bits() != right.gain.to_bits()
            || self.fades.len() != right.fades.len()
            || self
                .fades
                .iter()
                .zip(&right.fades)
                .any(|(a, b)| a.len != b.len || a.out != b.out || a.offset + self.len != b.offset)
        {
            return false;
        }
        self.len += right.len;
        true
    }

    fn apply_effect(&mut self, op: Edit, offset: u64, len: u64) -> bool {
        // A fade leaves one endpoint unchanged. Existing ramps can silence
        // either endpoint, or both, leaving a short selection with no effect.
        let start = u64::from(op == Edit::FadeOut && offset == 0);
        let end = self.len - u64::from(op == Edit::FadeIn && offset + self.len == len);
        let changes_gain = self.gain > 0.0
            && start < end
            && (end - start > 2 || self.gain_at(start) > 0.0 || self.gain_at(end - 1) > 0.0);
        match op {
            // Flatten the entire muted range, including silent fade endpoints.
            Edit::Mute | Edit::Gain(0.0) => self.gain = 0.0,
            _ if !changes_gain => return false,
            Edit::Gain(factor) => {
                let gain = self.gain * factor;
                if gain.to_bits() == self.gain.to_bits() {
                    return false;
                }
                self.gain = gain;
            }
            Edit::FadeIn | Edit::FadeOut => self.fades.push(Fade {
                offset,
                len,
                out: op == Edit::FadeOut,
            }),
            Edit::Trim | Edit::Cut => unreachable!("structural edits are handled by the timeline"),
        }
        if self.gain == 0.0 {
            self.fades.clear();
        }
        changes_gain
    }
}

impl Timeline {
    pub fn new(source_frames: u64) -> Self {
        let mut segments = Vec::new();
        if source_frames > 0 {
            segments.push(Segment {
                source_start: 0,
                len: source_frames,
                gain: 1.0,
                fades: Vec::new(),
            });
        }
        Self {
            source_frames,
            segments,
            effects: Vec::new(),
        }
    }

    pub fn source_frames(&self) -> u64 {
        self.source_frames
    }

    pub fn frames(&self) -> u64 {
        self.segments.iter().map(|s| s.len).sum()
    }

    pub fn segments(&self) -> &[Segment] {
        &self.segments
    }

    pub fn validate(&self) -> Result<(), String> {
        self.validate_segments()?;
        validate_effects(&self.effects, self.frames())
    }

    fn validate_segments(&self) -> Result<(), String> {
        if self.source_frames == 0 || self.segments.is_empty() {
            return Err("The timeline is empty".into());
        }
        // Ordered, disjoint source ranges also bound the sum of output lengths.
        let mut previous_end = 0;
        for s in &self.segments {
            let Some(end) = s.source_start.checked_add(s.len) else {
                return Err("The segment end overflows".into());
            };
            if s.len == 0 || s.source_start < previous_end || end > self.source_frames {
                return Err("Invalid source range in the timeline".into());
            }
            previous_end = end;
            if !s.gain.is_finite() || s.gain < 0.0 {
                return Err("Invalid gain in the timeline".into());
            }
            for fade in &s.fades {
                let remaining = fade.len.saturating_sub(fade.offset);
                if fade.len < 2
                    || fade.offset > s.source_start
                    || remaining < s.len
                    || remaining > self.source_frames - s.source_start
                {
                    return Err("Invalid fade in the timeline".into());
                }
            }
        }
        Ok(())
    }

    /// Apply one edit atomically. Invalid and unchanged selections leave the
    /// original segment boundaries intact.
    pub fn apply(&mut self, range: Range<u64>, op: Edit) -> Result<(), String> {
        let frames = self.frames();
        if range.is_empty() || range.end > frames {
            return Err("Select a nonempty range within the recording".into());
        }
        let len = range.end - range.start;
        match op {
            Edit::Trim if len == frames => return Err("The selection already covers the recording".into()),
            Edit::Cut if len == frames => return Err("Cannot cut the entire recording".into()),
            Edit::FadeIn | Edit::FadeOut if len < 2 => return Err("A fade needs at least two frames".into()),
            Edit::Gain(gain) if !gain.is_finite() || gain < 0.0 => {
                return Err("Gain must be finite and nonnegative".into());
            }
            _ => {}
        }

        validate_effects(&self.effects, frames)?;
        // Stage only the segments. A plug-in state can be several MiB.
        let mut next = Self {
            source_frames: self.source_frames,
            segments: self.segments.clone(),
            effects: Vec::new(),
        };
        let first = next.split_at(range.start);
        let end = next.split_at(range.end);
        match op {
            Edit::Trim => {
                next.segments.truncate(end);
                next.segments.drain(..first);
            }
            Edit::Cut => {
                next.segments.drain(first..end);
            }
            _ => {
                let mut offset = 0;
                let mut changed = false;
                for segment in &mut next.segments[first..end] {
                    changed |= segment.apply_effect(op, offset, len);
                    offset += segment.len;
                }
                if !changed {
                    return Err("This edit would leave the selection unchanged".into());
                }
                next.segments.dedup_by(|right, left| left.join(right));
            }
        }
        next.validate_segments()?;
        self.segments = next.segments;
        // Map each boundary to the number of retained frames before it.
        // Both sides of a cut meet at one boundary in the new output.
        let selected_before = |frame: u64| frame.saturating_sub(range.start).min(len);
        match op {
            Edit::Trim => self.remap_effects(selected_before),
            Edit::Cut => self.remap_effects(|frame| frame - selected_before(frame)),
            _ => {}
        }
        Ok(())
    }

    fn remap_effects(&mut self, map: impl Fn(u64) -> u64) {
        self.effects.retain_mut(|effect| {
            let Some(range) = &mut effect.range else { return true };
            *range = map(range.start)..map(range.end);
            !range.is_empty()
        });
    }

    /// Create a segment boundary at an output frame and return its index.
    fn split_at(&mut self, mut frame: u64) -> usize {
        for (i, segment) in self.segments.iter_mut().enumerate() {
            if frame == 0 {
                return i;
            }
            if frame < segment.len {
                let right = segment.split_off(frame);
                self.segments.insert(i + 1, right);
                return i + 1;
            }
            frame -= segment.len;
        }
        self.segments.len()
    }
}

impl<'de> Deserialize<'de> for Timeline {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Stored {
            source_frames: u64,
            segments: Vec<Segment>,
            #[serde(default)]
            effects: Option<serde_json::Value>,
        }
        let Stored {
            source_frames,
            segments,
            effects,
        } = Stored::deserialize(deserializer)?;
        let mut timeline = Self {
            source_frames,
            segments,
            effects: Vec::new(),
        };
        timeline.validate_segments().map_err(serde::de::Error::custom)?;
        if let Some(value) = effects {
            timeline.effects = load_effects(value, timeline.frames()).unwrap_or_else(|error| {
                tracing::warn!("Ignoring invalid recording effects: {error}");
                Vec::new()
            });
        }
        Ok(timeline)
    }
}

// Keep structural edits even if the chain is damaged. Never apply a partial
// chain, which could for example retain a gain boost but lose its limiter.
fn load_effects(value: serde_json::Value, frames: u64) -> Result<Vec<Effect>, String> {
    if value.as_array().is_none_or(|array| array.len() > MAX_EFFECTS) {
        return Err("Invalid effect list".into());
    }
    let effects: Vec<Effect> = serde_json::from_value(value).map_err(|_| "Malformed effect")?;
    validate_effects(&effects, frames)?;
    Ok(effects)
}

// A damaged edit must not prevent loading the entire recordings index.
pub(super) fn load_optional<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Timeline>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(value.and_then(|value| match serde_json::from_value(value) {
        Ok(timeline) => Some(timeline),
        Err(error) => {
            tracing::warn!("Ignoring invalid recording edits: {error}");
            None
        }
    }))
}
