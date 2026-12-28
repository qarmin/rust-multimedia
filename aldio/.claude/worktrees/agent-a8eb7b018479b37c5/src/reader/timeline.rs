use crate::media::{TimeBase, Trim};

/// Lines up the sound of packets with the sound that was already handed out: finds what is missing between them, and what is not wanted because of trimming or a seek.
///
/// All values are samples of one channel at the current rate.
#[derive(Debug)]
pub(super) struct Timeline {
    /// Where the next packet should start, `None` until the first one after opening and seeking.
    next: Option<i64>,
    /// Sound before it is dropped.
    wanted: i64,
    /// Added to the times of packets, after a jump that was not believed.
    shift: i64,
    silence_left: u64,
}

/// What to do with the sound of a packet.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Placement {
    /// Missing sound in front of the packet.
    pub(super) silence: u64,
    /// Position of the first sample handed out, silence included.
    pub(super) position: u64,
    pub(super) drop_start: usize,
    pub(super) drop_end: usize,
}

/// Time and length of the decoded sound of a packet.
#[derive(Debug, Clone, Copy)]
pub(super) struct Span {
    pub(super) time: Option<i64>,
    pub(super) len: usize,
    pub(super) trim: Trim,
    /// Differences up to it come from rounding the times.
    pub(super) tolerance: u64,
}

impl Timeline {
    pub(super) const fn new(max_silence: u64) -> Self {
        Self {
            next: None,
            wanted: 0,
            shift: 0,
            silence_left: max_silence,
        }
    }

    pub(super) fn seek(&mut self, target: u64) {
        self.next = None;
        self.shift = 0;
        self.wanted = i64::try_from(target).unwrap_or(i64::MAX);
    }

    pub(super) fn place(&mut self, span: Span) -> Placement {
        let trim_start = (span.trim.start as usize).min(span.len);
        let trim_end = (span.trim.end as usize).min(span.len - trim_start);
        let len = span.len - trim_start - trim_end;
        // A packet without sound still tells what is missing in front of it.
        if len == 0 && span.len > 0 {
            return Placement {
                drop_start: span.len,
                ..Placement::default()
            };
        }
        let time = span
            .time
            .map(|time| time.saturating_add(self.shift).saturating_add(trim_start as i64));
        let start = self
            .next
            .unwrap_or_else(|| time.map_or(self.wanted, |time| time.min(self.wanted)));
        let gap = self.gap(start, time, span.tolerance);
        self.silence_left -= gap;

        let silence_end = start.saturating_add_unsigned(gap);
        self.next = Some(silence_end.saturating_add(len as i64));
        let unwanted = |from: i64| u64::try_from(self.wanted.saturating_sub(from)).unwrap_or(0);
        Placement {
            silence: gap - unwanted(start).min(gap),
            position: u64::try_from(start.max(self.wanted)).unwrap_or(0),
            drop_start: trim_start + unwanted(silence_end).min(len as u64) as usize,
            drop_end: trim_end,
        }
    }

    /// Missing samples between `start` and the time a packet claims. Jumps back and jumps beyond the budget for silence are taken for wrong times.
    fn gap(&mut self, start: i64, time: Option<i64>, tolerance: u64) -> u64 {
        let Some(difference) = time.map(|time| time.saturating_sub(start)) else {
            return 0;
        };
        if difference.unsigned_abs() <= tolerance {
            return 0;
        }
        match u64::try_from(difference) {
            Ok(gap) if gap <= self.silence_left => gap,
            _ => {
                self.shift = self.shift.saturating_sub(difference);
                0
            }
        }
    }

    pub(super) fn silence_left(&self) -> usize {
        usize::try_from(self.silence_left).unwrap_or(usize::MAX)
    }

    pub(super) const fn use_silence(&mut self, samples: u64) {
        self.silence_left = self.silence_left.saturating_sub(samples);
    }

    pub(super) fn change_rate(&mut self, from: u32, to: u32) {
        if from == to {
            return;
        }
        let base = TimeBase::of_samples(from);
        self.next = self.next.map(|next| base.to_samples(next, to));
        self.wanted = base.to_samples(self.wanted, to);
        self.shift = base.to_samples(self.shift, to);
        let silence = i64::try_from(self.silence_left).unwrap_or(i64::MAX);
        self.silence_left = base.to_samples(silence, to).unsigned_abs();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(time: i64, len: usize) -> Span {
        Span {
            time: Some(time),
            len,
            trim: Trim::default(),
            tolerance: 0,
        }
    }

    fn placed(silence: u64, position: u64, drop_start: usize) -> Placement {
        Placement {
            silence,
            position,
            drop_start,
            drop_end: 0,
        }
    }

    #[test]
    fn the_delay_of_an_encoder_is_dropped() {
        let mut timeline = Timeline::new(1000);
        assert_eq!(timeline.place(span(-150, 100)), placed(0, 0, 100));
        assert_eq!(timeline.place(span(-50, 100)), placed(0, 0, 50));
        assert_eq!(timeline.place(span(50, 100)), placed(0, 50, 0));
    }

    #[test]
    fn missing_sound_becomes_silence() {
        let mut timeline = Timeline::new(1000);
        assert_eq!(timeline.place(span(20, 100)), placed(20, 0, 0));
        assert_eq!(timeline.place(span(300, 100)), placed(180, 120, 0));
        let untimed = Span {
            time: None,
            ..span(0, 10)
        };
        assert_eq!(timeline.place(untimed), placed(0, 400, 0));
        assert_eq!(timeline.place(span(410, 10)), placed(0, 410, 0));
    }

    #[test]
    fn senseless_jumps_do_not_move_the_sound() {
        let mut timeline = Timeline::new(1000);
        timeline.place(span(0, 100));
        assert_eq!(timeline.place(span(1 << 60, 100)), placed(0, 100, 0));
        assert_eq!(timeline.place(span((1 << 60) + 150, 100)), placed(50, 200, 0));
        assert_eq!(timeline.place(span(i64::MIN, 100)), placed(0, 350, 0));
        assert_eq!(timeline.place(span(i64::MAX, 100)).position, 450);
    }

    #[test]
    fn rounded_times_are_no_gaps() {
        let mut timeline = Timeline::new(1000);
        timeline.place(span(0, 100));
        let rounded = Span {
            tolerance: 50,
            ..span(130, 100)
        };
        assert_eq!(timeline.place(rounded), placed(0, 100, 0));
    }

    #[test]
    fn a_seek_drops_what_comes_before() {
        let mut timeline = Timeline::new(1000);
        timeline.place(span(0, 100));
        timeline.seek(250);
        assert_eq!(timeline.place(span(200, 100)), placed(0, 250, 50));
        timeline.seek(250);
        assert_eq!(timeline.place(span(200, 20)), placed(0, 250, 20));
        assert_eq!(timeline.place(span(280, 20)), placed(30, 250, 0));
    }

    #[test]
    fn trimming_applies_in_the_middle_of_a_stream() {
        let mut timeline = Timeline::new(1000);
        let end = Span {
            trim: Trim { start: 0, end: 30 },
            ..span(0, 100)
        };
        assert_eq!(timeline.place(end).drop_end, 30);
        let start = Span {
            trim: Trim { start: 40, end: 0 },
            ..span(30, 100)
        };
        assert_eq!(timeline.place(start), placed(0, 70, 40));
        assert_eq!(timeline.place(span(130, 1)), placed(0, 130, 0));
    }

    #[test]
    fn a_new_rate_keeps_the_time() {
        let mut timeline = Timeline::new(1000);
        timeline.place(span(0, 44_100));
        timeline.change_rate(44_100, 48_000);
        assert_eq!(timeline.place(span(48_000, 10)), placed(0, 48_000, 0));
    }
}
