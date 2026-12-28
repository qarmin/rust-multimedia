//! Coded sound packed for a digital output, as IEC 61937 describes it: every frame is a burst that begins at a regular distance from the one before and looks like PCM of 16 bits, with zeros up to the next one.

mod find;
#[cfg(feature = "repair")]
mod repair;

use alloc::{boxed::Box, sync::Arc, vec::Vec};
use core::ops::Range;

#[cfg(feature = "mpegts")]
use crate::input::ToldTime;
use crate::{
    containers::{
        ContainerFormat, Demuxer,
        pieces::{self, Kind, Piece, Pieces, Stream},
        swapped::Swapped,
        wav::look::look_bytes,
    },
    control::{LongList, Stage},
    error::{Error, Result},
    input::Input,
    problem::{Problem, Problems},
};

/// Two words that begin a burst. A third one with the kind of the sound and a fourth one with its length follow.
const PREAMBLE: [u8; 4] = [0xf8, 0x72, 0x4e, 0x1f];
/// The same as it stands in the file.
const SWAPPED_PREAMBLE: [u8; 4] = [0x72, 0xf8, 0x1f, 0x4e];
pub(crate) const HEADER_BYTES: usize = 8;
const WORD_BYTES: u64 = 2;
/// The rest of the third word tells more about the sound.
const NUMBER_MASK: u16 = 0x7f;
/// The kinds that only fill a pause.
const PAUSES: [u16; 2] = [0, 3];

/// How the bursts of a kind of sound look.
#[derive(Debug, Clone, Copy)]
struct Form {
    number: u16,
    kind: Kind,
    /// From the start of a burst to the start of the next one.
    distance: u64,
    /// The fourth word counts bytes instead of bits.
    counts_bytes: bool,
}

impl Form {
    /// What the fourth word tells for so many bytes.
    #[cfg(feature = "repair")]
    fn length_of(self, bytes: u64) -> u16 {
        let words = bytes.next_multiple_of(WORD_BYTES);
        let length = if self.counts_bytes { words } else { words * 8 };
        u16::try_from(length).unwrap_or(u16::MAX)
    }
}

const fn form(number: u16, kind: Kind, distance: u64) -> Form {
    Form {
        number,
        kind,
        distance,
        counts_bytes: false,
    }
}

const FORMS: [Form; 11] = [
    form(1, Kind::Ac3, 6144),
    form(4, Kind::Mpeg, 1536),
    form(5, Kind::Mpeg, 4608),
    form(6, Kind::Mpeg, 4608),
    form(7, Kind::Adts, 4096),
    form(9, Kind::Mpeg, 9216),
    form(10, Kind::Mpeg, 4608),
    form(11, Kind::Dts, 2048),
    form(12, Kind::Dts, 4096),
    form(13, Kind::Dts, 8192),
    Form {
        counts_bytes: true,
        ..form(21, Kind::Ac3, 24_576)
    },
];

/// Enough to tell the length of a frame.
const FRAME_LOOK_BYTES: usize = 12;

struct Header {
    number: u16,
    length: u16,
}

impl Header {
    fn parse(data: &[u8]) -> Option<Self> {
        let &[number_high, number_low, length_high, length_low] = data.strip_prefix(&PREAMBLE)?.first_chunk()?;
        Some(Self {
            number: u16::from_be_bytes([number_high, number_low]) & NUMBER_MASK,
            length: u16::from_be_bytes([length_high, length_low]),
        })
    }

    /// Bytes of the sound.
    fn bytes(&self, form: Form) -> u64 {
        let length = u64::from(self.length);
        if form.counts_bytes { length } else { length.div_ceil(8) }
    }
}

/// Sound in bursts and where it lies in a file. All reading is done in the usual order of bytes, in which the places are the same.
pub(crate) struct Packed {
    /// Of whole words.
    sound: Range<u64>,
    first: u64,
    form: Form,
}

impl Packed {
    /// Where the words of the file have the other order of bytes.
    #[cfg(feature = "repair")]
    pub(crate) fn sound(&self) -> Range<u64> {
        self.sound.clone()
    }

    /// Bytes from the start of a burst to that of the next one.
    #[cfg(feature = "cut")]
    pub(crate) const fn distance(&self) -> u64 {
        self.form.distance
    }

    /// Whether a frame that ends at `end` is the last one of the burst at `start`.
    #[cfg(feature = "cut")]
    pub(crate) fn is_end_of_burst(&self, input: &mut Input<'_>, start: u64, end: u64) -> Result<bool> {
        let header = header_in_file(input.up_to(start, HEADER_BYTES)?);
        let told = header.map_or(0, |header| start + HEADER_BYTES as u64 + header.bytes(self.form));
        // The length may be rounded up to a whole word.
        Ok(end + 1 >= told)
    }

    /// Walks over all bursts. `None` when they are only a small part of the sound, whose rest is PCM then.
    pub(crate) fn read(&self, input: &mut Input<'_>) -> Result<Option<Bursts>> {
        /// Of the sound.
        const LEAST_SHARE: u64 = 2;
        let bursts = self.walk(input)?;
        let covered = bursts.places.len() as u64 * self.form.distance + bursts.pause_bytes;
        let all = self.sound.end - self.first;
        Ok((covered >= all / LEAST_SHARE).then_some(bursts))
    }

    fn walk(&self, input: &mut Input<'_>) -> Result<Bursts> {
        let mut bursts = Bursts::default();
        let mut word_starts = LongList::default();
        word_starts.push(self.sound.start);
        let mut position = self.first;
        let mut slot = 0;
        while position + HEADER_BYTES as u64 <= self.sound.end {
            input.control().report_in(Stage::Opening, position, input.size());
            let burst = Start::read(input, position)?;
            if let Some(header) = burst.header().filter(|header| self.is_own(header)) {
                let start = position + HEADER_BYTES as u64;
                let told = header.bytes(self.form).min(self.form.distance - HEADER_BYTES as u64);
                let own = own_bytes(self.form.kind, burst.frame());
                // Programs round it up to whole words.
                let bytes = own.filter(|own| own + 1 == told).unwrap_or(told);
                if start + bytes > self.sound.end {
                    // Recordings stop anywhere.
                    break;
                }
                bursts.add(start, bytes, slot);
                position += self.form.distance;
                slot += 1;
                continue;
            }
            let last = position - self.form.distance;
            let next = self.next_behind(input, last + HEADER_BYTES as u64)?;
            if self.is_pause(input, position, next)? {
                bursts.pause_bytes += next.unwrap_or(self.sound.end) - position;
            } else {
                self.note_loss(&mut bursts, position, next);
                if let Some(next) = next {
                    #[cfg(feature = "repair")]
                    bursts.irregular.push(last..next);
                }
            }
            let Some(next) = next else {
                break;
            };
            if word_starts
                .last()
                .is_some_and(|&start| !(next - start).is_multiple_of(WORD_BYTES))
            {
                word_starts.push(next);
            }
            slot += self.slots_in(next - last) - 1;
            position = next;
        }
        bursts.word_starts = Arc::new(word_starts);
        Ok(bursts)
    }

    /// `position` is where a burst should be and `next` where one is.
    fn note_loss(&self, bursts: &mut Bursts, position: u64, next: Option<u64>) {
        /// Longer sound behind the last burst is something else, and shorter one a burst whose end was not recorded.
        const LOST_AT_END: Range<u64> = 1..5;
        let end = next.unwrap_or(self.sound.end);
        if next.is_none() && !LOST_AT_END.contains(&((end - position) / self.form.distance)) {
            return;
        }
        let error = if end < position {
            bursts.cut_at(end);
            Error::damaged("bytes of a burst are missing", end)
        } else {
            if next.is_none() || self.is_regular_distance(end - position) {
                let whole = (end - position) / self.form.distance;
                let places = (0..whole).map(|index| position + index * self.form.distance);
                bursts.lost.extend(places);
            }
            Error::damaged("no burst where one should be", position)
        };
        bursts.problems.push(Problem::of_container(&error));
        bursts.has_loss = true;
    }

    /// How many bursts there were between two places, at least one.
    fn slots_in(&self, bytes: u64) -> u64 {
        ((bytes + self.form.distance / 2) / self.form.distance).max(1)
    }

    const fn is_regular_distance(&self, bytes: u64) -> bool {
        bytes.is_multiple_of(self.form.distance)
    }

    /// Whether it belongs to a burst of this sound that is not empty.
    const fn is_own(&self, header: &Header) -> bool {
        header.number == self.form.number && header.length > 0
    }

    /// Lost bytes may be an odd number, so words may begin anywhere.
    fn next_behind(&self, input: &mut Input<'_>, mut from: u64) -> Result<Option<u64>> {
        while from + (HEADER_BYTES as u64) <= self.sound.end {
            let len = look_bytes(from..self.sound.end);
            let data = input.exactly(from, len, "the sound")?;
            let mut found = memchr::memmem::find_iter(data, &SWAPPED_PREAMBLE);
            let place = found.find(|&place| {
                let header = data.get(place..).and_then(header_in_file);
                header.is_some_and(|header| self.is_own(&header))
            });
            if let Some(place) = place {
                return Ok(Some(from + place as u64));
            }
            from += (len - HEADER_BYTES) as u64 + 1;
        }
        Ok(None)
    }

    /// Whether what stands in the place of bursts is meant to be silent. After a pause the sound goes on anywhere, while zeros up to the place of a later burst are lost sound.
    fn is_pause(&self, input: &mut Input<'_>, position: u64, next: Option<u64>) -> Result<bool> {
        let end = next.unwrap_or(self.sound.end);
        // A program that pauses goes on with a whole word.
        let is_odd = next.is_some() && !end.abs_diff(position).is_multiple_of(WORD_BYTES);
        if end < position || is_odd {
            return Ok(false);
        }
        let header = header_in_file(input.up_to(position, HEADER_BYTES)?);
        if header.is_some_and(|header| PAUSES.contains(&header.number)) {
            return Ok(true);
        }
        let may_be_lost = next.is_some() && self.is_regular_distance(end - position);
        Ok(!may_be_lost && input.is_zeros(position..end)?)
    }

    /// The input in the usual order of bytes.
    fn in_usual_order<'a>(&self, input: Input<'a>, bursts: &Bursts) -> Input<'a> {
        Swapped::in_parts(input, Arc::clone(&bursts.word_starts), self.sound.end)
    }

    pub(crate) fn open<'a>(
        &self,
        #[cfg_attr(not(feature = "mpegts"), expect(unused_mut, reason = "only the times are read here"))]
        mut input: Input<'a>,
        format: ContainerFormat,
        mut bursts: Bursts,
        mut problems: Problems,
    ) -> Result<Box<dyn Demuxer + 'a>> {
        problems.append(&mut bursts.problems);
        #[cfg(feature = "mpegts")]
        let times = Arc::new(self.times(&mut input, &bursts)?);
        let stream = Stream::new(
            self.in_usual_order(input, &bursts),
            Arc::new(bursts.places),
            bursts.size,
            #[cfg(feature = "mpegts")]
            times,
        );
        pieces::open(stream, (format, self.form.kind), problems)
    }

    /// Where bursts were lost, the place of the next one tells its time.
    #[cfg(feature = "mpegts")]
    fn times(&self, input: &mut Input<'_>, bursts: &Bursts) -> Result<LongList<ToldTime>> {
        let mut times = LongList::default();
        if bursts.behind_loss.is_empty() {
            return Ok(times);
        }
        let Some((samples, rate)) = self.length_of_burst(input, bursts)? else {
            return Ok(times);
        };
        let mut losses = bursts.behind_loss.iter().peekable();
        for (index, (piece, &slot)) in bursts.places.iter().zip(bursts.slots.iter()).enumerate() {
            input.control().cancel.check_step(index)?;
            times.push(ToldTime {
                place: piece.in_stream,
                time: (u128::from(slot * samples) * u128::from(ToldTime::TIME_RATE) / u128::from(rate)) as u64,
                is_behind_loss: losses.next_if(|&&loss| loss == index).is_some(),
                bytes_per_second: 0,
            });
        }
        Ok(times)
    }

    /// Samples of what a burst holds, and their rate. The rate in the headers of the file may be another one.
    #[cfg(feature = "mpegts")]
    fn length_of_burst(&self, input: &mut Input<'_>, bursts: &Bursts) -> Result<Option<(u64, u32)>> {
        const LOOK_PACKETS: usize = 256;
        let first = bursts.places.get(..LOOK_PACKETS).unwrap_or(&bursts.places).to_vec();
        let end = bursts
            .places
            .get(first.len())
            .map_or(bursts.size, |next| next.in_stream);
        let stream = Stream::new(
            self.in_usual_order(input.lend(), bursts),
            Arc::new(first.clone().into()),
            end,
            Arc::default(),
        );
        let mut demuxer = pieces::open_stream(self.form.kind, stream.into_input())?;
        let Some((base, rate)) = demuxer
            .tracks()
            .first()
            .map(|track| (track.time_base, track.sample_rate))
        else {
            return Ok(None);
        };
        // The length of a burst that was read from its start up to the next one.
        let mut ticks = None;
        for _ in 0..LOOK_PACKETS {
            let packet = match demuxer.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => break,
                Err(error) if error.is_damage() => {
                    ticks = None;
                    continue;
                }
                Err(error) => return Err(error),
            };
            let is_start = first
                .binary_search_by_key(&packet.offset, |piece| piece.in_stream)
                .is_ok();
            if is_start && ticks.is_some() {
                break;
            }
            let duration = packet.duration.unwrap_or(0).cast_signed();
            ticks = if is_start {
                Some(duration)
            } else {
                ticks.map(|ticks| ticks + duration)
            };
        }
        let samples = ticks.map(|ticks| base.to_samples(ticks, rate).unsigned_abs());
        Ok(samples.filter(|_| rate > 0).map(|samples| (samples, rate)))
    }
}

/// All bursts of a file.
#[derive(Default)]
pub(crate) struct Bursts {
    /// Of what they hold.
    places: Pieces,
    size: u64,
    /// The number that each would have if none were missing.
    slots: LongList<u64>,
    /// Indexes of those in front of which others are missing.
    behind_loss: LongList<usize>,
    /// Where others begin whose first words are wrong.
    lost: LongList<u64>,
    /// Where the words begin another time, because an odd number of bytes is missing. The first place is that of the sound.
    word_starts: Arc<LongList<u64>>,
    /// From the start of a burst to that of the next one, when that is not where it should be.
    #[cfg(feature = "repair")]
    irregular: LongList<Range<u64>>,
    has_loss: bool,
    pause_bytes: u64,
    problems: Problems,
}

impl Bursts {
    /// Where they begin in the file.
    #[cfg(feature = "cut")]
    pub(crate) fn starts(&self) -> LongList<u64> {
        let starts = self.places.iter().map(|piece| piece.in_file - HEADER_BYTES as u64);
        starts.collect::<Vec<_>>().into()
    }

    fn add(&mut self, start: u64, bytes: u64, slot: u64) {
        if core::mem::take(&mut self.has_loss) {
            self.behind_loss.push(self.places.len());
        }
        self.places.push(Piece {
            in_stream: self.size,
            in_file: start,
        });
        self.slots.push(slot);
        self.size += bytes;
    }

    /// The last one ends early.
    fn cut_at(&mut self, end: u64) {
        if let Some(last) = self.places.last() {
            self.size = self.size.min(last.in_stream + end.saturating_sub(last.in_file));
        }
    }
}

/// The length that a frame tells itself, for codecs in which it may be odd.
fn own_bytes(kind: Kind, frame: &[u8]) -> Option<u64> {
    match kind {
        #[cfg(feature = "mp3")]
        Kind::Mpeg => {
            let header = crate::codecs::mpeg::header::FrameHeader::parse(frame)?;
            header.frame_bytes(None).map(|bytes| bytes as u64)
        }
        #[cfg(feature = "aac")]
        Kind::Adts => {
            let header = crate::codecs::aac::adts::AdtsHeader::parse(frame)?;
            Some(header.frame_bytes() as u64)
        }
        _ => {
            let _ = frame;
            None
        }
    }
}

/// The header of a burst and the first bytes of its frame, in the usual order.
struct Start([u8; HEADER_BYTES + FRAME_LOOK_BYTES]);

impl Start {
    /// Zeros stand for what is behind the end of the file.
    fn read(input: &mut Input<'_>, place: u64) -> Result<Self> {
        let mut start = [0; HEADER_BYTES + FRAME_LOOK_BYTES];
        let data = input.up_to(place, start.len())?;
        start.iter_mut().zip(data).for_each(|(start, &byte)| *start = byte);
        swap(&mut start);
        Ok(Self(start))
    }

    fn header(&self) -> Option<Header> {
        Header::parse(&self.0)
    }

    fn frame(&self) -> &[u8] {
        &self.0[HEADER_BYTES..]
    }
}

fn swap(data: &mut [u8]) {
    data.as_chunks_mut::<{ WORD_BYTES as usize }>()
        .0
        .iter_mut()
        .for_each(|word| word.reverse());
}

fn form_of(number: u16) -> Option<Form> {
    FORMS.into_iter().find(|form| form.number == number)
}

fn header_in_file(data: &[u8]) -> Option<Header> {
    let mut header: [u8; HEADER_BYTES] = *data.first_chunk()?;
    swap(&mut header);
    Header::parse(&header)
}
