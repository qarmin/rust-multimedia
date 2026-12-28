use crate::media::{TimeBase, Trim};

/// A number of samples that keeps what it was converted from, so that several changes of the rate in a row round only once.
#[derive(Debug, Clone, Copy)]
struct Place {
    samples: i64,
    source: Option<(i64, u32)>,
}

impl Place {
    const fn new(samples: i64) -> Self {
        Self { samples, source: None }
    }

    fn change_rate(&mut self, from: u32, to: u32) {
        let (samples, rate) = *self.source.get_or_insert((self.samples, from));
        self.samples = TimeBase::of_samples(rate).to_samples(samples, to);
    }
}

/// Lines up the sound of packets with the sound that was already handed out: finds what is missing between them, and what is not wanted because of trimming or a seek.
///
/// All values are samples of one channel at the current rate.
#[derive(Debug)]
pub(super) struct Timeline {
    /// Where the next packet should start, `None` until the first one after opening and seeking.
    next: Option<Place>,
    /// Sound before it is dropped.
    wanted: Place,
    /// Added to the times of packets, after a jump that was not believed.
    shift: i64,
    silence_left: u64,
    /// Nothing is trimmed, and the first sample of the first packet has the position 0.
    keeps_delay: bool,
    /// Time of the position 0, `None` until the first packet when the delay is kept.
    origin: Option<Place>,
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
    /// The time may lie inside of the last packet, often followed by a longer step, which is no gap then.
    pub(super) may_be_early: bool,
}

impl Timeline {
    pub(super) const fn new(max_silence: u64, keeps_delay: bool) -> Self {
        Self {
            next: None,
            wanted: Place::new(0),
            shift: 0,
            silence_left: max_silence,
            keeps_delay,
            origin: if keeps_delay { None } else { Some(Place::new(0)) },
        }
    }

    pub(super) fn seek(&mut self, target: u64) {
        self.next = None;
        self.shift = 0;
        self.wanted = Place::new(i64::try_from(target).unwrap_or(i64::MAX));
    }

    /// Samples before the time 0 that count as sound, `None` as long as they are not known.
    pub(super) fn delay(&self) -> Option<i64> {
        self.origin.map(|origin| origin.samples.saturating_neg())
    }

    /// Samples between the time that a packet ends at and the first one that is wanted.
    pub(super) fn unwanted_behind(&self, end: i64) -> u64 {
        let end = self
            .origin
            .map(|origin| end.saturating_sub(origin.samples).saturating_add(self.shift));
        end.and_then(|end| u64::try_from(self.wanted.samples.saturating_sub(end)).ok())
            .unwrap_or(0)
    }

    /// Sound that [`Self::place`] will find missing in front of a packet.
    pub(super) fn missing_before(&self, span: Span) -> u64 {
        let (Some(next), Some(time)) = (self.next, span.time) else {
            return 0;
        };
        let time = time
            .saturating_sub(self.origin.map_or(0, |origin| origin.samples))
            .saturating_add(self.shift);
        let gap = u64::try_from(time.saturating_sub(next.samples)).unwrap_or(0);
        if gap > span.tolerance && gap <= self.silence_left {
            gap
        } else {
            0
        }
    }

    pub(super) fn is_missing_before(&self, span: Span) -> bool {
        self.missing_before(span) > 0
    }

    pub(super) fn place(&mut self, mut span: Span) -> Placement {
        if self.keeps_delay {
            span.trim = Trim::default();
        }
        let origin = self
            .origin
            .get_or_insert(Place::new(span.time.unwrap_or(0).min(0)))
            .samples;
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
            .map(|time| time.saturating_sub(origin).saturating_add(self.shift))
            .map(|time| time.saturating_add(trim_start as i64));
        let wanted = self.wanted.samples;
        let start = self
            .next
            .map_or_else(|| time.map_or(wanted, |time| time.min(wanted)), |next| next.samples);
        let gap = self.gap(start, time, span);
        self.silence_left -= gap;

        let silence_end = start.saturating_add_unsigned(gap);
        let end = silence_end.saturating_add(len as i64);
        if self.next.is_none_or(|next| next.samples != end) {
            self.next = Some(Place::new(end));
        }
        let unwanted = |from: i64| u64::try_from(wanted.saturating_sub(from)).unwrap_or(0);
        Placement {
            silence: gap - unwanted(start).min(gap),
            position: u64::try_from(start.max(wanted)).unwrap_or(0),
            drop_start: trim_start + unwanted(silence_end).min(len as u64) as usize,
            drop_end: trim_end,
        }
    }

    /// Missing samples between `start` and the time a packet claims. Jumps back and jumps beyond the budget for silence are taken for wrong times.
    fn gap(&mut self, start: i64, time: Option<i64>, span: Span) -> u64 {
        let Some(difference) = time.map(|time| time.saturating_sub(start)) else {
            return 0;
        };
        let is_early = span.may_be_early && difference < 0 && difference.unsigned_abs() <= span.len as u64;
        if is_early || difference.unsigned_abs() <= span.tolerance {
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
        let places = [self.next.as_mut(), self.origin.as_mut(), Some(&mut self.wanted)];
        for place in places.into_iter().flatten() {
            place.change_rate(from, to);
        }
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
            may_be_early: false,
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
        let mut timeline = Timeline::new(1000, false);
        assert_eq!(timeline.place(span(-150, 100)), placed(0, 0, 100));
        assert_eq!(timeline.place(span(-50, 100)), placed(0, 0, 50));
        assert_eq!(timeline.place(span(50, 100)), placed(0, 50, 0));
    }

    #[test]
    fn the_way_to_the_wanted_sound_is_known() {
        let mut timeline = Timeline::new(1000, false);
        assert_eq!(timeline.unwanted_behind(-50), 50);
        timeline.seek(500);
        assert_eq!(timeline.unwanted_behind(100), 400);
        assert_eq!(timeline.unwanted_behind(500), 0);
        assert_eq!(timeline.unwanted_behind(600), 0);
        assert_eq!(Timeline::new(1000, true).unwanted_behind(-50), 0);
    }

    #[test]
    fn the_delay_of_an_encoder_can_be_kept() {
        let mut timeline = Timeline::new(1000, true);
        assert_eq!(timeline.delay(), None);
        let trimmed = |time: i64, start: u32, end: u32| Span {
            trim: Trim { start, end },
            ..span(time, 100)
        };
        assert_eq!(timeline.place(trimmed(-150, 100, 0)), placed(0, 0, 0));
        assert_eq!(timeline.delay(), Some(150));
        assert_eq!(timeline.place(trimmed(-50, 50, 0)), placed(0, 100, 0));
        assert_eq!(timeline.place(trimmed(50, 0, 30)), placed(0, 200, 0));
        // Another stream follows, whose own delay lies in the time of the padding.
        assert_eq!(timeline.place(trimmed(100, 20, 0)), placed(0, 300, 0));
        assert_eq!(timeline.place(trimmed(200, 0, 0)), placed(0, 400, 0));
        timeline.seek(170);
        assert_eq!(timeline.place(trimmed(-50, 50, 0)), placed(0, 170, 70));
    }

    #[test]
    fn missing_sound_becomes_silence() {
        let mut timeline = Timeline::new(1000, false);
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
        let mut timeline = Timeline::new(1000, false);
        timeline.place(span(0, 100));
        assert_eq!(timeline.place(span(1 << 60, 100)), placed(0, 100, 0));
        assert_eq!(timeline.place(span((1 << 60) + 150, 100)), placed(50, 200, 0));
        assert_eq!(timeline.place(span(i64::MIN, 100)), placed(0, 350, 0));
        assert_eq!(timeline.place(span(i64::MAX, 100)).position, 450);
    }

    #[test]
    fn rounded_times_are_no_gaps() {
        let mut timeline = Timeline::new(1000, false);
        timeline.place(span(0, 100));
        let rounded = Span {
            tolerance: 50,
            ..span(130, 100)
        };
        assert_eq!(timeline.place(rounded), placed(0, 100, 0));
    }

    #[test]
    fn a_short_step_is_made_up_for() {
        let mut timeline = Timeline::new(1000, false);
        let wavering = |time| Span {
            may_be_early: true,
            ..span(time, 100)
        };
        timeline.place(wavering(0));
        assert_eq!(timeline.place(wavering(60)), placed(0, 100, 0));
        assert_eq!(timeline.place(wavering(200)), placed(0, 200, 0));
        assert_eq!(timeline.place(wavering(310)), placed(10, 300, 0));
    }

    #[test]
    fn a_seek_drops_what_comes_before() {
        let mut timeline = Timeline::new(1000, false);
        timeline.place(span(0, 100));
        timeline.seek(250);
        assert_eq!(timeline.place(span(200, 100)), placed(0, 250, 50));
        timeline.seek(250);
        assert_eq!(timeline.place(span(200, 20)), placed(0, 250, 20));
        assert_eq!(timeline.place(span(280, 20)), placed(30, 250, 0));
    }

    #[test]
    fn trimming_applies_in_the_middle_of_a_stream() {
        let mut timeline = Timeline::new(1000, false);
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
        let mut timeline = Timeline::new(1000, false);
        timeline.place(span(0, 44_100));
        timeline.change_rate(44_100, 48_000);
        assert_eq!(timeline.place(span(48_000, 10)), placed(0, 48_000, 0));
    }

    #[test]
    fn rates_without_sound_do_not_move_the_place() {
        const LEN: usize = 44_101;
        let untimed = |len| Span {
            time: None,
            ..span(0, len)
        };
        let mut timeline = Timeline::new(1000, false);
        timeline.place(untimed(LEN));
        timeline.change_rate(44_100, 8000);
        timeline.place(untimed(0));
        timeline.change_rate(8000, 44_100);
        assert_eq!(timeline.place(untimed(1)).position, LEN as u64);
        timeline.seek(LEN as u64);
        timeline.change_rate(44_100, 8000);
        timeline.change_rate(8000, 44_100);
        assert_eq!(timeline.place(untimed(1)).position, LEN as u64);
    }
}
