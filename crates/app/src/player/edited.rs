//! Stream an edit from the original recording. Playback and export use the
//! same segment boundaries and gain envelopes, including after a seek.

use super::{Decoder, Path, Timeline, open_decoder};

pub(crate) fn open_edited(path: &Path, timeline: &Timeline) -> Result<Box<dyn Decoder>, String> {
    timeline.validate()?;
    Ok(Box::new(EditedDecoder::new(open_decoder(path)?, timeline.clone())))
}

struct EditedDecoder {
    source: Box<dyn Decoder>,
    timeline: Timeline,
    segment: usize,
    local: u64,
    // Keep unmodified source samples so a split or a short cut inside a
    // packet doesn't lose its suffix or restart the codec.
    packet: Vec<f32>,
    packet_start: u64,
    failed: bool,
}

impl EditedDecoder {
    fn new(source: Box<dyn Decoder>, timeline: Timeline) -> Self {
        Self {
            source,
            timeline,
            segment: 0,
            local: 0,
            packet: Vec::new(),
            packet_start: 0,
            failed: false,
        }
    }

    fn position_source(&mut self, frame: u64) -> bool {
        // The right endpoint is the next unread frame in the underlying
        // decoder. In particular, sequential reads never need to seek.
        let next = self.packet_start + self.packet.len() as u64 / 2;
        if !(self.packet_start..=next).contains(&frame) {
            self.packet.clear();
            self.packet_start = frame;
            self.failed = !self.source.seek(frame) || self.source.failed();
        }
        !self.failed
    }
}

impl Decoder for EditedDecoder {
    fn next(&mut self, out: &mut Vec<f32>) -> bool {
        let Some(segment) = self.timeline.segments().get(self.segment) else { return false };
        let frame = segment.source_start + self.local;
        if self.failed || !self.position_source(frame) {
            return false;
        }
        if frame - self.packet_start == self.packet.len() as u64 / 2 {
            self.packet.clear();
            self.packet_start = frame;
            if !self.source.next(&mut self.packet) || self.source.failed() {
                // There are still frames in the timeline. Even a clean EOF
                // here means the original is shorter than the edit requires.
                self.failed = true;
                return false;
            }
        }

        let segment = &self.timeline.segments()[self.segment];
        let offset = (frame - self.packet_start) as usize * 2;
        let available = &self.packet[offset..];
        let count = (segment.len - self.local).min(available.len() as u64 / 2) as usize;
        out.reserve(count * 2);
        for &[left, right] in &available.as_chunks::<2>().0[..count] {
            let gain = segment.gain_at(self.local);
            out.extend([left * gain, right * gain]);
            self.local += 1;
        }
        if self.local == segment.len {
            self.segment += 1;
            self.local = 0;
        }
        true
    }

    fn seek(&mut self, mut frame: u64) -> bool {
        if self.failed {
            return false;
        }
        for (index, segment) in self.timeline.segments().iter().enumerate() {
            if frame < segment.len {
                self.segment = index;
                self.local = frame;
                return self.position_source(segment.source_start + frame);
            }
            frame -= segment.len;
        }
        if frame != 0 {
            return false;
        }
        // Seeking exactly to the output end is a clean EOF.
        self.segment = self.timeline.segments().len();
        true
    }

    fn failed(&self) -> bool {
        self.failed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ar_library::edits::Edit;

    // Three four-frame packets preceded by an empty preroll packet.
    #[derive(Default)]
    struct Sequential(u64);

    impl Decoder for Sequential {
        fn next(&mut self, out: &mut Vec<f32>) -> bool {
            if self.0 == 4 {
                return false;
            }
            if self.0 > 0 {
                for i in 1..=4 {
                    let value = ((self.0 - 1) * 4 + i) as f32;
                    out.extend([value, -value]);
                }
            }
            self.0 += 1;
            true
        }

        fn seek(&mut self, _: u64) -> bool {
            false
        }
    }

    #[test]
    fn effects_and_a_cut_within_a_packet_do_not_seek_or_lose_the_suffix() {
        let mut timeline = Timeline::new(12);
        timeline.apply(1..10, Edit::FadeIn).unwrap();
        timeline.apply(4..6, Edit::Mute).unwrap();
        timeline.apply(7..10, Edit::Gain(2.0)).unwrap();
        timeline.apply(2..3, Edit::Cut).unwrap();
        let mut decoder = EditedDecoder::new(Box::<Sequential>::default(), timeline);
        let mut pcm = vec![3.0, -3.0];
        while decoder.next(&mut pcm) {}
        assert!(!decoder.failed());
        let expected = [3., 1., 0., 1., 0., 0., 4.375, 12., 15.75, 20., 11., 12.];
        assert_eq!(pcm, expected.into_iter().flat_map(|x| [x, -x]).collect::<Vec<_>>());
    }

    #[test]
    fn required_seek_failure_and_premature_eof_are_errors() {
        let mut trimmed = Timeline::new(12);
        trimmed.apply(5..12, Edit::Trim).unwrap();
        for timeline in [trimmed, Timeline::new(13)] {
            let mut decoder = EditedDecoder::new(Box::<Sequential>::default(), timeline);
            let mut pcm = Vec::new();
            while decoder.next(&mut pcm) {}
            assert!(decoder.failed());
            assert!(!decoder.next(&mut pcm));
        }
    }
}
