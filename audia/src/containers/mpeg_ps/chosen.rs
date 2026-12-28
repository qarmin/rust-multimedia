//! Any stream of a program stream to be cut, and PCM of DVDs in new packs, which have whole units of 1/600 s.

use alloc::{sync::Arc, vec::Vec};
use core::ops::Range;

use super::{
    END, Found, PREFIX_BYTES, SHORTEST_BITS,
    filling::{Edit, copy_edited, keep_cut_packets},
    headers::{Id, Kind},
    music,
    pcm_filling::Filled,
    read,
    writer::{
        DELAY, FIRST_TIME, LEAST_PACKET_BYTES, PACK_BYTES, PACKET_HEADER_BYTES, PsFile, add_filler, description,
        pack_header, packet_start, time_fields,
    },
};
use crate::{
    containers::{
        dvd_pcm::LONG_BITS,
        mpeg_ts::TIME_RATE,
        pieces::{Piece, Pieces, Stream, place_in_file},
    },
    control::LongList,
    error::{Error, Result},
    input::{Input, ToldTime},
    output::Output,
};

/// Units of PCM in a second.
const UNIT_RATE: u64 = 600;
/// The kind, the number of units, where the first one begins, and three bytes about the format.
pub(super) const PCM_BYTES: usize = 7;
/// The first unit counts from the last byte of its own number.
const BEHIND_PLACE: u64 = 4;
/// Of 20 and 24 bits, whose lowest bits stand behind the others.
const LONG_GROUP: u64 = 2;

pub(crate) enum Chosen {
    Frames(PsFile),
    Pcm(PcmStream),
}

impl Chosen {
    #[cfg(feature = "cut")]
    pub(crate) fn read(input: &mut Input<'_>, start: u64, track: u32) -> Result<Self> {
        let mut found = read(input, start)?;
        if track == 0 {
            return Self::new(found);
        }
        let others = found.take_others().into_iter();
        let others = others.filter_map(|other| Self::new(other).ok());
        crate::containers::several::stream_beside(input, others.collect(), track, |input, stream| match stream {
            Self::Frames(file) => crate::containers::pieces::open_stream(file.codec(), file.sound(input)).map(drop),
            Self::Pcm(_) => Ok(()),
        })
    }

    fn new(found: Found) -> Result<Self> {
        if let Some((
            id,
            Kind::Pcm {
                bits,
                sample_rate,
                channels,
                is_of_music,
            },
        )) = found.sound
        {
            return Ok(Self::Pcm(PcmStream {
                id,
                is_of_music,
                bits,
                sample_rate,
                channels,
                size: found.size,
                pieces: Arc::new(found.pieces),
                units: Arc::new(found.units),
            }));
        }
        let file = PsFile::new(found)?;
        file.map(Self::Frames)
            .ok_or_else(|| Error::unsupported("cutting this sound of an MPEG program stream"))
    }
}

/// The sound of a program stream as a repair sees it.
pub(crate) struct Repairable {
    /// `None` when there is more than one stream or an unknown one, whose times have to stay.
    pub(crate) only: Option<Chosen>,
    /// Packs or packets are damaged, and not only the sound in them.
    pub(crate) has_wrong_structure: bool,
    /// The streams that consist of frames, when there are several streams.
    pub(crate) framed: Vec<PsFile>,
    /// The streams of PCM, when there are several streams.
    pub(crate) pcm: Vec<PcmStream>,
    foreign: LongList<Range<u64>>,
}

impl Repairable {
    pub(crate) fn read(input: &mut Input<'_>, start: u64) -> Result<Self> {
        let mut found = read(input, start)?;
        if found.has_others() {
            let mut file = Self {
                has_wrong_structure: found.problems.has_damage(),
                foreign: core::mem::take(&mut found.foreign),
                framed: Vec::new(),
                pcm: Vec::new(),
                only: None,
            };
            let others = found.take_others();
            for stream in core::iter::once(found).chain(others) {
                match Chosen::new(stream) {
                    Ok(Chosen::Frames(stream)) => file.framed.push(stream),
                    Ok(Chosen::Pcm(stream)) => file.pcm.push(stream),
                    // Sound of an unknown kind stays as it is.
                    Err(_) => {}
                }
            }
            return Ok(file);
        }
        Ok(Self {
            has_wrong_structure: found.problems.has_damage(),
            foreign: core::mem::take(&mut found.foreign),
            framed: Vec::new(),
            pcm: Vec::new(),
            only: Some(Chosen::new(found)?),
        })
    }

    /// Silence for the gaps of a stream of PCM.
    pub(crate) fn fill_pcm(&self, input: &mut Input<'_>, stream: &PcmStream, most_samples: u64) -> Result<Vec<Filled>> {
        stream.fill(input, &self.foreign, most_samples)
    }

    /// Copies the file with silence in the place of lost sound and without packs and packets that are not whole, but with the sound in them. Returns the places of the latter.
    pub(crate) fn copy_edited(
        &self,
        input: &mut Input<'_>,
        start: u64,
        mut edits: Vec<Edit>,
        out: &mut Output<'_>,
    ) -> Result<&[Range<u64>]> {
        let framed = self.framed.iter().map(|file| (file.id, &file.pieces, file.size));
        let pcm = self.pcm.iter().map(|stream| (stream.id, &stream.pieces, stream.size));
        for (id, pieces, size) in framed.chain(pcm) {
            keep_cut_packets(input, (id, pieces, size), &self.foreign, &mut edits)?;
        }
        copy_edited(input, start, &self.foreign, edits, out)?;
        Ok(&self.foreign)
    }
}

pub(crate) struct PcmStream {
    pub(super) id: Id,
    /// Keeps the fields of DVD-Audio.
    pub(super) is_of_music: bool,
    bits: u8,
    pub(crate) sample_rate: u32,
    channels: u8,
    size: u64,
    pub(super) pieces: Arc<Pieces>,
    units: Arc<LongList<ToldTime>>,
}

impl PcmStream {
    /// Samples of a channel that cannot be separated.
    pub(crate) const fn group(&self) -> u64 {
        if self.bits > SHORTEST_BITS { LONG_GROUP } else { 1 }
    }

    /// Leaves out what fills gaps. Returns the places and lengths in the file and in samples.
    pub(crate) fn gaps(&self) -> impl Iterator<Item = (u64, Range<u64>)> {
        let ends = self.pieces.iter().skip(1).map(|next| next.in_stream).chain([self.size]);
        let gaps = self.pieces.iter().zip(ends).filter(|(piece, _)| piece.is_silence());
        let samples = |bytes: u64| bytes / self.bytes_of(self.group()) * self.group();
        gaps.map(move |(piece, end)| (piece.place_of(piece.in_stream), samples(piece.in_stream)..samples(end)))
    }

    /// The sound gets shorter by its gaps.
    pub(crate) fn without_gaps(self) -> Self {
        let ends = self.pieces.iter().skip(1).map(|next| next.in_stream).chain([self.size]);
        let mut size = 0;
        let mut pieces = Vec::with_capacity(self.pieces.len());
        for (piece, end) in self.pieces.iter().zip(ends) {
            if !piece.is_silence() {
                pieces.push(Piece {
                    in_stream: size,
                    ..*piece
                });
                size += end - piece.in_stream;
            }
        }
        Self {
            size,
            pieces: Arc::new(pieces.into()),
            units: Arc::default(),
            ..self
        }
    }

    pub(crate) fn samples(&self) -> u64 {
        self.size / self.bytes_of(self.group()) * self.group()
    }

    /// Of whole groups.
    pub(super) fn bytes_of(&self, samples: u64) -> u64 {
        samples * u64::from(self.channels) * u64::from(self.bits) / 8
    }

    /// `part` is counted in samples and has whole groups.
    pub(crate) fn write(&self, input: Input<'_>, part: Range<u64>, out: &mut Output<'_>) -> Result<()> {
        let mut sound = Stream::new(input, Arc::clone(&self.pieces), self.size, Arc::clone(&self.units)).into_input();
        let mut position = part.start;
        let mut number = 0;
        while position < part.end {
            let written = position - part.start;
            let time = FIRST_TIME + (u128::from(written) * u128::from(TIME_RATE) / u128::from(self.sample_rate)) as u64;
            let mut pack = pack_header(time - DELAY).to_vec();
            if written == 0 {
                /// 58 KiB, as on DVDs.
                const MEMORY: [u8; 2] = [0xe0, 0x3a];
                pack.extend(description(self.id.code, MEMORY));
            }
            let room = PACK_BYTES - pack.len() - PACKET_HEADER_BYTES - self.fields_bytes();
            let samples = self.samples_in(room as u64).min(part.end - position);
            let bytes = self.bytes_of(samples) as usize;
            let place = self.bytes_of(position);
            let data = sound.exactly(place, bytes, "the sound");
            let data = data.map_err(|error| error.at_offset(place_in_file(&self.pieces, place)))?;

            let left = room - bytes;
            let more = if left < LEAST_PACKET_BYTES { left } else { 0 };
            let body_bytes = PACKET_HEADER_BYTES - LEAST_PACKET_BYTES + more + self.fields_bytes() + bytes;
            pack.extend(packet_start(self.id.code, body_bytes));
            pack.extend(time_fields(Some(time), more));
            if self.is_of_music {
                pack.extend(self.fields_of_music(number, written, samples));
            } else {
                pack.extend(self.fields(written, samples));
            }
            number += 1;
            pack.extend_from_slice(data);
            add_filler(&mut pack, left - more);
            out.write(&pack)?;
            position += samples;
            sound.control().report(self.bytes_of(position), self.size);
        }
        out.write(&packet_start(END, 0)[..PREFIX_BYTES])?;
        out.flush()
    }

    const fn fields_bytes(&self) -> usize {
        if self.is_of_music { music::PCM_BYTES } else { PCM_BYTES }
    }

    /// Samples of a unit. `None` when it has no whole number of them.
    fn unit(&self) -> Option<u64> {
        let rate = u64::from(self.sample_rate);
        if self.is_of_music {
            Some(music::unit_samples(self.sample_rate))
        } else {
            rate.is_multiple_of(UNIT_RATE).then_some(rate / UNIT_RATE)
        }
    }

    /// Whole units when they fit, so that the time of a packet is that of its first sample.
    fn samples_in(&self, room: u64) -> u64 {
        let most = room / self.bytes_of(self.group()) * self.group();
        match self.unit() {
            Some(unit) if most >= unit => most / unit * unit,
            _ => most,
        }
    }

    /// The same as [`Self::fields`] for the packet with a `number`.
    fn fields_of_music(&self, number: usize, position: u64, samples: u64) -> Vec<u8> {
        let ahead = position.next_multiple_of(music::unit_samples(self.sample_rate)) - position;
        let place = (ahead < samples).then(|| self.bytes_of(ahead) as usize);
        let mut fields = music::lead(music::PCM, number, music::PCM_BYTES, place).to_vec();
        fields.extend(music::pcm_fields(self.bits, self.sample_rate, self.channels));
        fields
    }

    /// What stands in front of `samples` that begin at `position` of the new sound.
    pub(super) fn fields(&self, position: u64, samples: u64) -> [u8; PCM_BYTES] {
        /// Neither louder nor quieter.
        const GAIN: u8 = 0x80;
        const LONG: u8 = 0b10;
        const MIDDLE: u8 = 0b01;
        let rate = u64::from(self.sample_rate);
        let unit_at = |position: u64| (position * UNIT_RATE).div_ceil(rate);
        let first = unit_at(position);
        let count = unit_at(position + samples) - first;
        let place = if count == 0 {
            0
        } else {
            // A unit of 44.1 kHz may begin inside of a group.
            let ahead = (first * rate).div_ceil(UNIT_RATE) - position;
            self.bytes_of(ahead.next_multiple_of(self.group())) + BEHIND_PLACE
        };
        let bits = match self.bits {
            SHORTEST_BITS => 0,
            LONG_BITS => LONG,
            _ => MIDDLE,
        };
        let rate = match self.sample_rate {
            96_000 => 1,
            44_100 => 2,
            32_000 => 3,
            _ => 0,
        };
        let [place_high, place_low] = (place as u16).to_be_bytes();
        // The number of the frame of pictures, of which there are none.
        let number = 0;
        let format = bits << 6 | rate << 4 | (self.channels - 1);
        [
            self.id.private.unwrap_or_default(),
            count as u8,
            place_high,
            place_low,
            number,
            format,
            GAIN,
        ]
    }
}

#[cfg(test)]
mod tests {
    use alloc::{boxed::Box, vec};

    use super::{super::walk, *};
    use crate::control::Control;

    fn stream(bits: u8, sample_rate: u32, channels: u8) -> PcmStream {
        PcmStream {
            id: Id {
                code: super::super::PRIVATE,
                private: Some(0xa0),
            },
            is_of_music: false,
            bits,
            sample_rate,
            channels,
            size: 0,
            pieces: Arc::default(),
            units: Arc::default(),
        }
    }

    #[test]
    fn packets_have_whole_units() {
        assert_eq!(stream(16, 48_000, 2).samples_in(2013), 6 * 80);
        assert_eq!(stream(24, 96_000, 2).samples_in(2013), 2 * 160);
        // A unit is too long for a packet.
        assert_eq!(stream(16, 96_000, 8).samples_in(2013), 125);
        assert_eq!(stream(20, 44_100, 1).samples_in(2013) % 2, 0);
    }

    #[test]
    fn fields_tell_units_and_format() {
        assert_eq!(stream(16, 48_000, 2).fields(480, 480), [0xa0, 6, 0, 4, 0, 0x01, 0x80]);
        assert_eq!(stream(24, 96_000, 1).fields(0, 320), [0xa0, 2, 0, 4, 0, 0x90, 0x80]);
        // The second unit begins behind 160 samples of 16 bytes.
        assert_eq!(stream(16, 96_000, 8).fields(125, 125)[1..4], [1, 2, 0x34]);
        assert_eq!(stream(16, 96_000, 8).fields(161, 100)[1..4], [0, 0, 0]);
    }

    #[test]
    fn packs_are_read_again() {
        const BYTES: usize = 48_000;
        let data: Vec<u8> = (0..BYTES).map(|index| (index * 7 % 251) as u8).collect();
        let sound = PcmStream {
            size: BYTES as u64,
            pieces: Arc::new(
                vec![crate::containers::pieces::Piece {
                    in_stream: 0,
                    in_file: 0,
                }]
                .into(),
            ),
            ..stream(16, 48_000, 2)
        };
        let mut file = std::io::Cursor::new(Vec::new());
        let control = Control::default();
        let input = Input::new(Box::new(&data[..]), control.clone());
        let mut out = Output::new(&mut file, control.cancel.clone());
        sound.write(input, 100..11_000, &mut out).unwrap();
        let file = file.into_inner();
        assert_eq!(file.len() % PACK_BYTES, PREFIX_BYTES);
        let mut input = Input::new(Box::new(&file[..]), control);
        let found = walk(&mut input, Found::default(), 0..file.len() as u64).unwrap();
        assert!(found.problems.is_empty(), "{:?}", found.problems);
        assert_eq!(found.size, 10_900 * 4);
        let Chosen::Pcm(new) = Chosen::new(found).unwrap() else {
            panic!("no PCM");
        };
        assert_eq!((new.sample_rate, new.channels, new.bits), (48_000, 2, 16));
        let mut new = Stream::new(input, new.pieces, new.size, new.units).into_input();
        assert_eq!(new.exactly(0, 10_900 * 4, "the sound").unwrap(), &data[400..44_000]);
    }
}
