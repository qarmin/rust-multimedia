//! Silence in the place of lost PCM. Its samples have no headers, so only the times of the packets behind the damage tell how much is missing, and without whole packets the bytes of the samples would get mixed up.

use alloc::vec::Vec;

use super::{Found, Loss, headers::Kind};
use crate::{
    containers::pieces::Piece,
    control::{Cancel, LongList},
    error::{Error, Result},
    input::ToldTime,
    problem::Problem,
};

const TIME_RATE: u64 = 90_000;
const TIME_MASK: u64 = (1 << 33) - 1;
/// A longer gap is a clock that was set anew.
const LONGEST_GAP: u64 = 60 * TIME_RATE;
/// How far packets with the same place in a pack differ in length, because only some have a time in front.
const SLACK_BYTES: u64 = 64;
/// Two samples of every channel belong together when they have more than 16 bits.
const LONG_GROUP: u64 = 2;

/// The stream has `gap` bytes of silence instead of what lies between two places.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Edit {
    from: u64,
    to: u64,
    gap: u64,
}

struct Pcm {
    bytes_per_second: u64,
    /// Bytes that cannot be separated.
    group: u64,
}

impl Pcm {
    fn new(kind: Kind) -> Option<Self> {
        let Kind::Pcm {
            bits,
            sample_rate,
            channels,
            ..
        } = kind
        else {
            return None;
        };
        let bits_together = u64::from(bits) * u64::from(channels);
        let samples = if bits > super::SHORTEST_BITS { LONG_GROUP } else { 1 };
        Some(Self {
            bytes_per_second: bits_together * u64::from(sample_rate) / 8,
            group: (bits_together * samples / 8).max(1),
        })
    }

    fn bytes_of(&self, ticks: u64) -> u64 {
        (u128::from(ticks) * u128::from(self.bytes_per_second) / u128::from(TIME_RATE)) as u64
    }
}

impl Found {
    /// Has to be called when the whole stream was read.
    pub(super) fn fill_pcm(&mut self, cancel: &Cancel) -> Result<()> {
        let pcm = self.sound.and_then(|(_, kind)| Pcm::new(kind));
        let losses = core::mem::take(&mut self.losses);
        if let Some(pcm) = pcm.filter(|_| !losses.is_empty()) {
            let edits = self.edits(&pcm, &losses, cancel)?;
            for loss in losses.iter().filter(|loss| !loss.is_sure) {
                if edits.binary_search_by_key(&loss.in_stream, |edit| edit.to).is_ok() {
                    let error = Error::damaged("packets of the sound are missing", loss.in_file);
                    self.problems.push(Problem::of_container(&error));
                }
            }
            self.apply(&edits, cancel)?;
        }
        for other in &mut self.others {
            other.fill_pcm(cancel)?;
        }
        Ok(())
    }

    /// Bytes of the stream in a packet that is neither the first one nor the last one.
    fn usual_bytes(&self) -> Option<u64> {
        const LOOKED_AT: usize = 16;
        let starts = || self.pieces.iter().map(|piece| piece.in_stream).take(LOOKED_AT);
        starts().zip(starts().skip(1)).map(|(start, end)| end - start).max()
    }

    fn edits(&self, pcm: &Pcm, losses: &[Loss], cancel: &Cancel) -> Result<Vec<Edit>> {
        let usual = self.usual_bytes().unwrap_or(0).max(pcm.group);
        let mut units = self.units.iter().copied().peekable();
        let mut clock = Clock::default();
        let mut edits = Vec::new();
        // What silence adds to later places.
        let mut added = 0_i64;
        let mut silence = 0;
        for (index, found) in losses.iter().enumerate() {
            cancel.check_step(index)?;
            let loss = found.in_stream;
            while let Some(unit) = units.next_if(|unit| unit.place < loss) {
                clock.go_on(pcm, unit, unit.place.saturating_add_signed(added));
            }
            let index = self.pieces.partition_point(|piece| piece.in_stream < loss);
            let last = index.checked_sub(1).and_then(|index| self.pieces.get(index));
            let last_start = last.map_or(0, |last| last.in_stream);
            let is_cut = found.is_sure && loss - last_start + SLACK_BYTES < usual;
            if loss >= self.size {
                break;
            }
            // Lost packets are counted from here.
            let anchor = if is_cut { last_start } else { loss };
            let mut packets = u64::from(is_cut);
            let next_loss = losses
                .get(index_behind(losses, loss))
                .map_or(u64::MAX, |next| next.in_stream);
            if let Some(unit) = units.peek().filter(|unit| unit.place < next_loss) {
                let place = (unit.place - (loss - anchor)).saturating_add_signed(added);
                let missing = clock.missing(pcm, *unit, place).unwrap_or(0);
                packets = packets.max(missing / usual);
            }
            // A sample whose other bytes are lost becomes silent as well.
            let new_loss = loss.saturating_add_signed(added);
            let from = loss.saturating_sub(new_loss % pcm.group).max(last_start);
            let Some(gap) = (anchor + packets * usual).checked_sub(from).filter(|_| packets > 0) else {
                continue;
            };
            // Many short packets with senseless times would otherwise become days of silence.
            if silence + gap > self.size.saturating_add(pcm.bytes_of(LONGEST_GAP)) {
                continue;
            }
            silence += gap;
            edits.push(Edit { from, to: loss, gap });
            added += gap.cast_signed() - (loss - from).cast_signed();
        }
        Ok(edits)
    }

    fn apply(&mut self, edits: &[Edit], cancel: &Cancel) -> Result<()> {
        if edits.is_empty() {
            return Ok(());
        }
        let old_pieces = core::mem::take(&mut self.pieces);
        let mut pieces = Vec::with_capacity(old_pieces.len() + edits.len());
        let mut left = edits.iter().peekable();
        let mut added = 0_i64;
        let insert = |edit: &Edit, pieces: &mut Vec<Piece>, added: &mut i64| {
            let start = edit.from.saturating_add_signed(*added);
            while pieces.pop_if(|piece| piece.in_stream >= start).is_some() {}
            if edit.gap > 0 {
                let place = pieces.last().map_or(0, |last| last.place_of(start));
                pieces.push(Piece::silence(start, place));
            }
            *added += edit.gap.cast_signed() - (edit.to - edit.from).cast_signed();
        };
        for (index, piece) in old_pieces.iter().enumerate() {
            cancel.check_step(index)?;
            while let Some(edit) = left.next_if(|edit| edit.to <= piece.in_stream) {
                insert(edit, &mut pieces, &mut added);
            }
            pieces.push(Piece {
                in_stream: piece.in_stream.saturating_add_signed(added),
                ..*piece
            });
        }
        for edit in left {
            insert(edit, &mut pieces, &mut added);
        }
        self.pieces = LongList::from(pieces);
        self.size = self.size.saturating_add_signed(added);

        let mut left = edits.iter().peekable();
        let mut added = 0_i64;
        for unit in self.units.iter_mut() {
            while let Some(edit) = left.next_if(|edit| edit.to <= unit.place) {
                added += edit.gap.cast_signed() - (edit.to - edit.from).cast_signed();
            }
            unit.place = unit.place.saturating_add_signed(added);
        }
        Ok(())
    }
}

fn index_behind(losses: &[Loss], loss: u64) -> usize {
    losses.partition_point(|other| other.in_stream <= loss)
}

/// Follows the times of the packets. That of a packet belongs to any sample in it, depending on the program that wrote it.
#[derive(Default)]
struct Clock {
    /// Time of the last packet, and the bytes that all times so far stand for.
    last: Option<(u64, u64)>,
    /// How far the times are ahead of the bytes at least.
    ahead: Option<i64>,
}

impl Clock {
    /// Bytes that the times stand for, `None` at the start and when the clock was set anew.
    fn bytes_at(&self, pcm: &Pcm, unit: ToldTime) -> Option<u64> {
        let (time, bytes) = self.last?;
        let passed = unit.time.wrapping_sub(time) & TIME_MASK;
        (passed <= LONGEST_GAP).then(|| bytes + pcm.bytes_of(passed))
    }

    fn go_on(&mut self, pcm: &Pcm, unit: ToldTime, place: u64) {
        if let Some(bytes) = self.bytes_at(pcm, unit) {
            let ahead = bytes.cast_signed() - place.cast_signed();
            self.ahead = Some(self.ahead.map_or(ahead, |known| known.min(ahead)));
            self.last = Some((unit.time, bytes));
        } else {
            *self = Self {
                last: Some((unit.time, place)),
                ahead: Some(0),
            };
        }
    }

    /// Bytes that are missing in front of a packet which would begin at `place` without them.
    fn missing(&self, pcm: &Pcm, unit: ToldTime, place: u64) -> Option<u64> {
        let bytes = self.bytes_at(pcm, unit)?.cast_signed() - self.ahead?;
        u64::try_from(bytes - place.cast_signed() + SLACK_BYTES.cast_signed()).ok()
    }
}
