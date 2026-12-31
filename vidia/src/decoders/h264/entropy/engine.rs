//! Arithmetic decoding engine of CABAC, clause 9.3.

use crate::decoders::h264::tables::{
    contexts::{CONTEXT_STARTS, CONTEXTS},
    small::{LEAST_RANGES, NEXT_STATE_LEAST, NEXT_STATE_MOST},
};

/// Bits of `codIRange`.
const RANGE_BITS: u32 = 9;
/// `codIOffset` lies in the highest bits of a word, with bits that are not used yet behind it and one in front of it that
/// it needs when it is doubled.
const SHIFT: u32 = u64::BITS - 1 - RANGE_BITS;
const INITIAL_RANGE: u32 = 510;
const STATES: usize = 128;
/// Set in the index of [`NEXT_STATES`] when the bin was the less probable one.
const WAS_LEAST: usize = STATES;

/// By state and by the two bits of the range behind its highest one. A state is `pStateIdx` with `valMPS` as the lowest
/// bit.
static RANGES: [u8; STATES / 2 * 4] = {
    let mut ranges = [0; STATES / 2 * 4];
    let mut index = 0;
    while index < ranges.len() {
        ranges[index] = LEAST_RANGES[index / 4][index % 4];
        index += 1;
    }
    ranges
};

static NEXT_STATES: [u8; 2 * STATES] = {
    let mut next = [0; 2 * STATES];
    let mut state = 0;
    while state < STATES {
        let (probability, most) = (state / 2, state as u8 % 2);
        next[state] = NEXT_STATE_MOST[probability] * 2 + most;
        let flipped = if probability == 0 { 1 - most } else { most };
        next[state + WAS_LEAST] = NEXT_STATE_LEAST[probability] * 2 + flipped;
        state += 1;
    }
    next
};

/// `pStateIdx` with `valMPS` as the lowest bit, clause 9.3.1.1.
fn first_state((slope, offset): (i8, i8), quantiser: i32) -> u8 {
    let value = (((i32::from(slope) * quantiser) >> 4) + i32::from(offset)).clamp(1, 126);
    if value <= 63 {
        ((63 - value) * 2) as u8
    } else {
        ((value - 64) * 2 + 1) as u8
    }
}

/// One context, for writing.
pub(crate) struct Context(u8);

impl Context {
    pub(crate) fn new(index: usize, table: usize, quantiser: i32) -> Self {
        Self(first_state(CONTEXT_STARTS[table][index], quantiser.max(0)))
    }

    /// What [`ArithmeticWriter::decide`](crate::decoders::common::arithmetic_writer::ArithmeticWriter::decide) needs for a bin.
    pub(crate) fn code(&mut self, bin: bool) -> ([u8; 4], bool) {
        let state = usize::from(self.0);
        let is_least = bin != (state & 1 != 0);
        self.0 = NEXT_STATES[state + usize::from(is_least) * WAS_LEAST];
        (LEAST_RANGES[state / 2], is_least)
    }
}

/// Where the engine is in the data, small enough for the registers of the processor.
#[derive(Clone, Copy)]
pub(crate) struct Progress {
    /// Byte that is loaded next.
    next: usize,
    /// `codIOffset` and what follows, see [`SHIFT`].
    value: u64,
    range: u32,
    /// Bits of `value` behind `codIOffset`; negative when more are needed.
    spare: i32,
}

impl Progress {
    /// Clause 9.3.1.2
    fn begin(data: &[u8], start: usize) -> Self {
        let mut progress = Self {
            next: start,
            value: 0,
            range: INITIAL_RANGE,
            spare: -(RANGE_BITS as i32),
        };
        progress.refill(data);
        progress
    }

    /// Adds bytes behind the bits that are left. Zeros follow the data.
    #[inline(always)]
    fn refill(&mut self, data: &[u8]) {
        const LOADED: usize = 4;
        let bytes = match data.get(self.next..).and_then(|rest| rest.first_chunk::<LOADED>()) {
            Some(bytes) => u32::from_be_bytes(*bytes),
            None => last_bytes(data, self.next),
        };
        self.next += LOADED;
        // the first bit goes where the lack of bits begins
        let place = SHIFT as i32 - self.spare;
        self.value |= u64::from(bytes) << (place - u32::BITS as i32) as u32;
        self.spare += u32::BITS as i32;
    }

    #[inline(always)]
    fn renormalise(&mut self, range: u32, data: &[u8]) {
        let shift = range.leading_zeros() - (u32::BITS - RANGE_BITS);
        self.range = range << (shift % u32::BITS);
        self.value <<= shift % u64::BITS;
        self.spare -= shift as i32;
        if self.spare < 0 {
            self.refill(data);
        }
    }
}

#[cold]
fn last_bytes(data: &[u8], next: usize) -> u32 {
    let mut bytes = [0; 4];
    let rest = data.get(next..).unwrap_or_default();
    bytes.iter_mut().zip(rest).for_each(|(to, &from)| *to = from);
    u32::from_be_bytes(bytes)
}

/// The engine while it reads many bins at once.
pub(crate) struct Run<'a> {
    data: &'a [u8],
    states: &'a mut [u8; CONTEXTS],
    progress: Progress,
}

impl Run<'_> {
    #[inline(always)]
    pub(crate) const fn end(self) -> Progress {
        self.progress
    }

    /// `DecodeDecision`, clause 9.3.3.2.1.
    #[inline(always)]
    pub(crate) fn decide(&mut self, context: usize) -> bool {
        let progress = &mut self.progress;
        let state = usize::from(self.states[context % CONTEXTS]) % STATES;
        let column = (progress.range >> 6 & 3) as usize;
        let least = u32::from(RANGES[state / 2 * 4 + column]);
        let most = progress.range - least;
        let limit = u64::from(most) << SHIFT;
        let is_least = progress.value >= limit;
        progress.value -= if is_least { limit } else { 0 };
        let range = if is_least { least } else { most };
        self.states[context % CONTEXTS] = NEXT_STATES[state + usize::from(is_least) * WAS_LEAST];
        progress.renormalise(range, self.data);
        (state & 1 != 0) != is_least
    }

    /// `DecodeBypass`, clause 9.3.3.2.3.
    #[inline(always)]
    pub(crate) fn bypass(&mut self) -> bool {
        let progress = &mut self.progress;
        progress.value <<= 1;
        progress.spare -= 1;
        if progress.spare < 0 {
            progress.refill(self.data);
        }
        let limit = u64::from(progress.range) << SHIFT;
        let is_set = progress.value >= limit;
        progress.value -= if is_set { limit } else { 0 };
        is_set
    }
}

pub(crate) struct Engine<'a> {
    data: &'a [u8],
    progress: Progress,
    states: [u8; CONTEXTS],
}

impl<'a> Engine<'a> {
    /// Starts at a byte. Clause 9.3.1.1.
    pub(crate) fn new(data: &'a [u8], start: usize, table: usize, quantiser: i32) -> Self {
        const LARGEST_QUANTISER: i32 = 51;
        let quantiser = quantiser.clamp(0, LARGEST_QUANTISER);
        let mut states = [0; CONTEXTS];
        for (state, &start) in states.iter_mut().zip(&CONTEXT_STARTS[table]) {
            *state = first_state(start, quantiser);
        }
        Self {
            data,
            progress: Progress::begin(data, start),
            states,
        }
    }

    /// Behind the samples of a macroblock without prediction.
    pub(crate) fn restart(&mut self, start: usize) {
        self.progress = Progress::begin(self.data, start);
    }

    /// Bits of the data that were used.
    pub(crate) const fn position(&self) -> usize {
        (self.progress.next * 8).wrapping_add_signed(-(self.progress.spare as isize))
    }

    /// `codIRange` and `codIOffset`
    pub(crate) const fn interval(&self) -> (u32, u32) {
        (self.progress.range, (self.progress.value >> SHIFT) as u32)
    }

    /// Whether more bits were used than there are.
    #[inline]
    pub(crate) const fn is_overread(&self) -> bool {
        self.position() > self.data.len() * 8
    }

    #[inline(always)]
    pub(crate) fn run(&mut self) -> Run<'_> {
        Run {
            data: self.data,
            states: &mut self.states,
            progress: self.progress,
        }
    }

    /// Takes over what [`Run::end`] returned.
    #[inline(always)]
    pub(crate) fn go_on(&mut self, progress: Progress) {
        self.progress = progress;
    }

    #[inline(always)]
    pub(crate) fn decide(&mut self, context: usize) -> bool {
        let mut run = self.run();
        let bin = run.decide(context);
        self.progress = run.end();
        bin
    }

    #[inline(always)]
    pub(crate) fn bypass(&mut self) -> bool {
        let mut run = self.run();
        let bin = run.bypass();
        self.progress = run.end();
        bin
    }

    /// `DecodeTerminate`, clause 9.3.3.2.4.
    #[inline]
    pub(crate) fn terminate(&mut self) -> bool {
        const LEFT: u32 = 2;
        let range = self.progress.range - LEFT;
        let is_end = self.progress.value >= u64::from(range) << SHIFT;
        if !is_end {
            self.progress.renormalise(range, self.data);
        }
        is_end
    }
}
