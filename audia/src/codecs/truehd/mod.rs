//! Dolby TrueHD and Meridian Lossless Packing (MLP), the sound without loss of Blu-ray and DVD-Audio.

mod channel;
mod header;
#[cfg(feature = "repair")]
pub(crate) mod rewrite;
mod substream;

use alloc::{boxed::Box, vec, vec::Vec};

pub(crate) use self::header::{Group, MajorSync, UNIT_HEADER_BYTES, has_sync, is_followed, unit_samples};
use self::{
    header::{MOST_SUBSTREAMS, MOST_UNITS, Unit},
    substream::{INNER_BITS, LIMIT, Planes, Substream, silent_planes},
};
use super::Decoder;
use crate::{
    error::{Error, Result},
    media::{Packet, TimeBase, Track},
    samples::{AudioBuffer, AudioSpec, SampleFormat},
};

/// Whether a packet of `len` bytes has nothing behind its first unit, of which `start` is the start.
#[cfg(feature = "matroska")]
pub(crate) fn is_one_unit(start: &[u8], len: u64) -> bool {
    header::unit_bytes(start).is_some_and(|bytes| bytes as u64 == len)
}

#[cfg(feature = "mpegps")]
pub(crate) use self::header::start_of_cut_unit;

/// Length that the start of a unit tells.
#[cfg(all(feature = "mpegps", feature = "repair"))]
pub(crate) fn bytes_of_unit(start: &[u8]) -> Option<usize> {
    header::unit_bytes(start)
}

/// What is wrong with a unit.
#[derive(Debug)]
enum Fault {
    Damaged(&'static str),
    Unsupported(&'static str),
}

impl From<&'static str> for Fault {
    fn from(what: &'static str) -> Self {
        Self::Damaged(what)
    }
}

/// Decodes packets with one unit or with many.
#[derive(Debug)]
pub(super) struct TrueHdDecoder {
    time_base: TimeBase,
    spec: AudioSpec,
    sync: Option<MajorSync>,
    substreams: [Substream; MOST_SUBSTREAMS],
    planes: Box<Planes>,
    /// The place of each channel of the stream in the output.
    order: Vec<usize>,
    /// The sound of the packet so far, channel after channel.
    sound: Vec<Vec<i32>>,
    /// Samples of it before the first fault.
    good: usize,
    /// The bytes that they take.
    good_bytes: usize,
}

impl TrueHdDecoder {
    pub(super) fn new(track: &Track) -> Self {
        Self {
            time_base: track.time_base,
            ..Self::with_spec(track.spec())
        }
    }

    /// Every start tells the format, so this is only that of the silence in front of the first one.
    fn with_spec(spec: AudioSpec) -> Self {
        Self {
            time_base: TimeBase::of_samples(spec.sample_rate),
            spec,
            sync: None,
            substreams: Default::default(),
            planes: silent_planes(),
            order: Vec::new(),
            sound: Vec::new(),
            good: 0,
            good_bytes: 0,
        }
    }

    /// Returns where a fault is as well.
    fn decode_packet(&mut self, data: &[u8]) -> Result<(), (Fault, usize)> {
        (self.good, self.good_bytes) = (0, 0);
        self.sound.iter_mut().for_each(Vec::clear);
        let mut place = 0;
        while let Some(rest) = data.get(place..).filter(|rest| !rest.is_empty()) {
            if self.sync.is_none() && MajorSync::parse(rest).is_none() && !has_sync(rest) {
                // Sound without a start tells nothing but its length.
                self.push_silence(unit_samples(self.spec.sample_rate));
                let bytes = header::unit_bytes(rest).filter(|bytes| *bytes <= rest.len());
                place += bytes.ok_or((Fault::Damaged("the length of a unit is wrong"), place))?;
                continue;
            }
            let unit = Unit::parse(rest, self.sync.as_ref());
            let unit = unit.ok_or((Fault::Damaged("the header of a unit is wrong"), place))?;
            if let Some(sync) = unit.sync {
                if place > 0 && self.sync.is_some_and(|last| !last.is_same_stream(&sync)) {
                    return Err((
                        Fault::Unsupported("sound that changes its kind inside of a packet"),
                        place,
                    ));
                }
                self.begin(sync);
            }
            self.decode_unit(&unit)
                .map_err(|(fault, inner)| (fault, place + inner))?;
            place += unit.data.len();
            self.good_bytes = place;
        }
        Ok(())
    }

    fn begin(&mut self, sync: MajorSync) {
        if self.sync == Some(sync) {
            return;
        }
        self.sync = Some(sync);
        self.reset();
        self.spec = sync.spec();
        let places = sync.places();
        self.order = (0..places.len()).collect();
        if self.spec.channels.speakers().is_some() {
            self.order = places
                .iter()
                .map(|place| places.iter().filter(|other| *other < place).count())
                .collect();
        }
        self.sound.resize(places.len(), vec![0; self.good]);
    }

    fn decode_unit(&mut self, unit: &Unit<'_>) -> Result<(), (Fault, usize)> {
        let Some(sync) = self.sync else {
            return Ok(());
        };
        let mut samples = unit.samples;
        for (index, substream) in self.substreams.iter_mut().enumerate().take(sync.substreams) {
            let offset = unit.directory.offset_of(index);
            let at_offset = |fault: Fault| (fault, offset);
            let data = unit.directory.substream(unit.data, index);
            let (data, checksums) = data.ok_or(at_offset("a substream is too short".into()))?;
            if checksums.is_some_and(|checksums| checksums != header::checksums_of(data)) {
                return Err(at_offset("the checksum of a substream is wrong".into()));
            }
            if sync.used >> index & 1 == 0 || !(substream.is_started() || Substream::is_new_start(data)) {
                continue;
            }
            let makes_sound = index == sync.top();
            let done = substream
                .read(data, &mut self.planes, sync.unit_samples(), makes_sound)
                .map_err(at_offset)?;
            samples = samples.min(done);
        }
        let mut substreams = self.substreams.iter().enumerate();
        if substreams.all(|(index, substream)| sync.used >> index & 1 == 0 || substream.is_started()) {
            self.push(sync, samples).map_err(|fault| (fault, 0))?;
        } else {
            self.push_silence(samples);
        }
        Ok(())
    }

    fn push(&mut self, sync: MajorSync, samples: usize) -> Result<(), Fault> {
        const OTHER_CHANNELS: Fault = Fault::Unsupported("TrueHD whose channels are not those that it tells");
        let outputs = self
            .substreams
            .iter()
            .skip(sync.top())
            .take(1)
            .flat_map(Substream::outputs);
        let mut filled = 0;
        for ((output, shift), plane) in outputs.zip(self.planes.iter()) {
            let place = self.order.get(output).ok_or(OTHER_CHANNELS)?;
            let sound = self.sound.get_mut(*place).ok_or(OTHER_CHANNELS)?;
            let unused = INNER_BITS - u32::from(sync.bits);
            let raised = shift.max(0).unsigned_abs();
            let lowered = shift.min(0).unsigned_abs() + unused;
            let samples = plane.iter().take(samples);
            sound.extend(samples.map(|&sample| {
                let sample = i64::from(sample) << raised >> lowered;
                sample.clamp(-LIMIT, LIMIT - 1) as i32
            }));
            filled += 1;
        }
        let len = self.good + samples;
        let is_whole = self.sound.iter().all(|sound| sound.len() == len);
        if is_whole && filled == self.sound.len() {
            self.good = len;
            Ok(())
        } else {
            Err(OTHER_CHANNELS)
        }
    }

    fn push_silence(&mut self, samples: usize) {
        self.sound.resize(self.spec.channels.count().into(), Vec::new());
        for sound in &mut self.sound {
            sound.resize(self.good + samples, 0);
        }
        self.good += samples;
    }

    fn write(&self, out: &mut AudioBuffer, good: usize, len: usize) {
        let AudioSpec {
            sample_rate, channels, ..
        } = self.spec;
        out.fill_silence(self.spec, len);
        let bits = match self.spec.format {
            SampleFormat::Int { bits } => bits,
            SampleFormat::F32 | SampleFormat::F64 => INNER_BITS as u8,
        };
        for (out, sound) in out.start_int(sample_rate, channels, bits, len).zip(&self.sound) {
            for (out, sample) in out.iter_mut().zip(sound.iter().take(good)) {
                *out = *sample;
            }
        }
    }
}

impl Decoder for TrueHdDecoder {
    fn decode(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        self.decode_packet(&packet.data).map_err(|(fault, place)| {
            self.reset();
            let offset = packet.offset + place as u64;
            match fault {
                Fault::Damaged(what) => Error::damaged(what, offset),
                Fault::Unsupported(what) => Error::unsupported(what).at_offset(offset),
            }
        })?;
        self.write(out, self.good, self.good);
        Ok(())
    }

    fn salvage(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> bool {
        let Some(ticks) = packet.duration.filter(|_| self.good > 0) else {
            return false;
        };
        let rate = self.spec.sample_rate;
        let len = self.time_base.to_samples(ticks.cast_signed(), rate);
        let len = usize::try_from(len).unwrap_or(0).min(MOST_UNITS * unit_samples(rate));
        self.write(out, self.good.min(len), len);
        true
    }

    fn reset(&mut self) {
        self.substreams.iter_mut().for_each(Substream::reset);
    }

    fn preroll(&self) -> u32 {
        (MOST_UNITS * unit_samples(self.spec.sample_rate)) as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::samples::Channels;

    #[test]
    fn a_start_inside_of_a_packet_ends_the_silence() {
        let file = include_bytes!("../../../tests/corpus/truehd/surround.thd");
        let group = Group::parse(file).unwrap();
        let packet = &file[header::unit_bytes(file).unwrap()..];
        let spec = AudioSpec {
            sample_rate: group.sync.sample_rate,
            channels: Channels::new(1),
            format: SampleFormat::Int { bits: 24 },
        };
        let mut decoder = TrueHdDecoder::with_spec(spec);
        decoder.decode_packet(packet).unwrap();
        let silent = group.samples as usize - group.sync.unit_samples();
        let mut whole = TrueHdDecoder::with_spec(spec);
        whole.decode_packet(file).unwrap();
        assert_eq!(decoder.good, whole.good - group.sync.unit_samples());
        for (found, expected) in decoder.sound.iter().zip(&whole.sound) {
            assert!(found[..silent].iter().all(|&sample| sample == 0));
            assert_eq!(found[silent..], expected[group.samples as usize..]);
        }
    }
}
