//! Opus: RFC 6716 and 8251. Speech is coded by linear prediction (SILK), music by a transform (CELT), and the hybrid mode uses both.

mod celt;
mod head;
mod packet;
mod range;
mod resample;
mod silk;

use alloc::{boxed::Box, vec::Vec};

#[cfg(feature = "cut")]
pub(crate) use self::head::set_skip;
#[cfg(feature = "repair")]
pub(crate) use self::packet::empty;
use self::{
    celt::{Celt, Shape},
    head::{Mapping, SILENT},
    packet::{Bandwidth, Frames, Kind, Mode, PER_MILLISECOND},
    range::RangeDecoder,
    resample::Upsampler,
    silk::{Silk, Speed},
};
pub(crate) use self::{
    head::Head,
    packet::{MAX_SAMPLES as LONGEST_PACKET, duration},
};
use super::Decoder;
use crate::{
    error::{Error, Result},
    media::{Packet, Track},
    samples::AudioBuffer,
};

/// What is wrong with a packet.
type Fault = &'static str;

/// All sound is decoded at this rate, whatever the original had.
pub(crate) const SAMPLE_RATE: u32 = 48_000;
/// One second. RFC 7845 asks for 80 ms at least, but steady tones in speech are still far from the right sound then.
const PREROLL: u32 = SAMPLE_RATE;

/// Samples of 2.5 ms, in which one kind of coding replaces the other.
const BLEND: usize = celt::BLOCK;
/// The hybrid mode codes the bands from 8 kHz on with the transform.
const FIRST_HYBRID_BAND: usize = 17;

/// One of the streams in a packet, with one or two channels.
#[derive(Debug, Default)]
struct Stream {
    silk: Silk,
    celt: Option<Box<Celt>>,
    upsamplers: Option<(Speed, [Upsampler; 2])>,
    /// Two channels came, so the second one is not a copy of the first one any more.
    has_two: bool,
    /// How the last frame was coded.
    mode: Option<Mode>,
    /// Whether the last frame ended with one of the transform, which the next one goes on from.
    has_bridge: bool,
    /// Sound at the rate of SILK.
    speech: [Vec<i16>; 2],
    /// Sound of the transform.
    room: [Vec<f32>; 2],
    /// The packet at 48 kHz.
    sound: [Vec<f32>; 2],
    /// Only the verdict about the packet matters, and the sound means nothing.
    is_unheard: bool,
    /// An encoder has the same number at the end of the packet.
    #[cfg(test)]
    range: u32,
}

/// A frame of 5 ms with the transform inside of one with SILK, where the kind of coding changes.
struct Bridge<'a> {
    data: &'a [u8],
    /// Whether it goes on from the last frame, or else leads to the next one.
    is_first: bool,
}

impl Stream {
    fn decode(&mut self, packet: &Frames<'_>) -> Result<(), Fault> {
        self.sound.iter_mut().for_each(Vec::clear);
        for frame in &packet.frames {
            // One byte cannot hold a frame.
            if frame.len() > 1 {
                self.decode_frame(packet.kind, frame)?;
            } else {
                self.conceal(packet.kind);
            }
        }
        Ok(())
    }

    /// Lets the sound end where a frame was not sent.
    fn conceal(&mut self, kind: Kind) {
        let samples = kind.samples as usize;
        let is_silk = matches!(self.mode, None | Some(Mode::Silk | Mode::Hybrid));
        if let Some((speed, _)) = &self.upsamplers
            && is_silk
        {
            let len = samples * speed.per_millisecond() / PER_MILLISECOND as usize;
            self.speech.iter_mut().for_each(Vec::clear);
            self.silk.conceal(len, &mut self.speech);
            self.upsample();
        } else {
            for channel in &mut self.sound {
                channel.resize(channel.len() + samples, 0.0);
            }
        }
        if let Some(celt) = &mut self.celt {
            self.room.iter_mut().for_each(Vec::clear);
            celt.fade_out(samples, &mut self.room);
            add_to_end(&mut self.sound, &self.room, samples);
        }
        #[cfg(test)]
        {
            self.range = 0;
        }
    }

    /// Fills `sound` with the frame in front of the packet, of which speech may have a copy in the first frame; false when there is none, and the sound is silent then.
    fn recover(&mut self, packet: &Frames<'_>) -> bool {
        self.sound.iter_mut().for_each(Vec::clear);
        let kind = packet.kind;
        let samples = kind.samples as usize;
        let frame = packet.frames.first().filter(|frame| frame.len() > 1);
        let is_found = kind.mode != Mode::Celt && frame.is_some_and(|frame| self.decode_copy(kind, frame));
        for channel in &mut self.sound {
            channel.resize(samples, 0.0);
        }
        is_found
    }

    fn decode_copy(&mut self, kind: Kind, frame: &[u8]) -> bool {
        if self.mode == Some(Mode::Celt) {
            self.silk = Silk::default();
            self.upsamplers = None;
        }
        let speed = speed_of(kind);
        self.speech.iter_mut().for_each(Vec::clear);
        let mut range = RangeDecoder::new(frame);
        let milliseconds = (kind.samples / PER_MILLISECOND) as usize;
        if !self
            .silk
            .recover(&mut range, speed, milliseconds, kind.is_stereo, &mut self.speech)
        {
            return false;
        }
        self.expect_channels(kind);
        self.set_speed(speed);
        self.upsample();
        if let Some(celt) = &mut self.celt {
            self.room.iter_mut().for_each(Vec::clear);
            celt.fade_out(kind.samples as usize, &mut self.room);
            add_to_end(&mut self.sound, &self.room, kind.samples as usize);
        }
        // High frequencies have no copies.
        self.mode = Some(Mode::Silk);
        self.has_bridge = false;
        true
    }

    /// Lets the second channel go its own way from the first packet on that has two.
    fn expect_channels(&mut self, kind: Kind) {
        if kind.is_stereo && !self.has_two {
            self.has_two = true;
            if let Some((_, [first, second])) = &mut self.upsamplers {
                second.clone_from(first);
            }
        }
    }

    fn set_speed(&mut self, speed: Speed) {
        if self.upsamplers.as_ref().is_none_or(|(old, _)| *old != speed) {
            self.upsamplers = Some((speed, [Upsampler::new(speed), Upsampler::new(speed)]));
        }
    }

    fn upsample(&mut self) {
        let Some((_, upsamplers)) = &mut self.upsamplers else {
            return;
        };
        if self.has_two {
            for ((upsampler, from), to) in upsamplers.iter_mut().zip(&self.speech).zip(&mut self.sound) {
                upsampler.run(from, to);
            }
            return;
        }
        let ([upsampler, _], [from, _], [first, second]) = (upsamplers, &self.speech, &mut self.sound);
        let start = first.len();
        upsampler.run(from, first);
        second.extend_from_slice(first.get(start..).unwrap_or_default());
    }

    fn decode_frame(&mut self, kind: Kind, frame: &[u8]) -> Result<(), Fault> {
        let samples = kind.samples as usize;
        self.expect_channels(kind);
        let mut range = RangeDecoder::new(frame);
        let old = self.mode.replace(kind.mode);
        let had_bridge = core::mem::take(&mut self.has_bridge);
        let mut bridge = None;
        if kind.mode == Mode::Celt || self.is_unheard {
            for channel in &mut self.sound {
                channel.resize(channel.len() + samples, 0.0);
            }
        }
        if kind.mode != Mode::Celt {
            if old == Some(Mode::Celt) {
                self.silk = Silk::default();
                self.upsamplers = None;
            }
            self.decode_silk(&mut range, kind);
            bridge = read_bridge(&mut range, kind.mode);
        }
        #[cfg(test)]
        {
            self.range = 0;
        }

        let shape = Shape {
            start: 0,
            end: kind.bandwidth.bands(),
            doublings: 1,
            channels: if kind.is_stereo { 2 } else { 1 },
        };
        let mut between = [Vec::new(), Vec::new()];
        if let Some(Bridge { data, is_first: true }) = bridge {
            let mut range = RangeDecoder::new(data);
            celt_of(&mut self.celt, self.is_unheard).decode(&mut range, shape, &mut between)?;
            #[cfg(test)]
            {
                self.range = range.state();
            }
        }

        let has_ended = old.is_some_and(|old| old != kind.mode && old != Mode::Silk);
        if let Some(celt) = &mut self.celt
            && has_ended
            && !had_bridge
        {
            // What the transform still has to say fades into the new sound.
            let mut rest = [Vec::new(), Vec::new()];
            if between[0].is_empty() {
                celt.fade_out(BLEND, &mut rest);
                add_to_end(&mut self.sound, &rest, samples);
            }
        }
        if kind.mode != Mode::Silk {
            let celt = celt_of(&mut self.celt, self.is_unheard);
            if old.is_some_and(|old| old != kind.mode) && !had_bridge {
                celt.reset();
            }
            let shape = Shape {
                start: if kind.mode == Mode::Hybrid {
                    FIRST_HYBRID_BAND
                } else {
                    0
                },
                doublings: (samples / BLEND).ilog2() as usize,
                ..shape
            };
            self.room.iter_mut().for_each(Vec::clear);
            if range.all_bits() > u8::BITS {
                celt.decode(&mut range, shape, &mut self.room)?;
            } else {
                celt.fade_out(samples, &mut self.room);
            }
            add_to_end(&mut self.sound, &self.room, samples);
        }

        if let Some(Bridge { is_first: true, .. }) = bridge
            && let Some(celt) = &self.celt
            && (old != Some(Mode::Silk) || had_bridge)
        {
            for (sound, between) in self.sound.iter_mut().zip(&between) {
                let place = sound.len() - samples;
                let Some((start, blended)) = sound
                    .get_mut(place..)
                    .and_then(|sound| sound.split_at_mut_checked(BLEND))
                else {
                    continue;
                };
                let (first, second) = between.split_at(BLEND);
                start.copy_from_slice(first);
                for ((new, old), part) in blended.iter_mut().zip(second).zip(celt.blend()) {
                    *new = old + part * (*new - old);
                }
            }
        }
        if let Some(Bridge { data, is_first: false }) = bridge {
            let mut range = RangeDecoder::new(data);
            let celt = celt_of(&mut self.celt, self.is_unheard);
            celt.reset();
            celt.decode(&mut range, shape, &mut between)?;
            for (sound, between) in self.sound.iter_mut().zip(&between) {
                let old = sound.iter_mut().rev().take(BLEND).rev();
                let new = between.iter().skip(BLEND);
                for ((old, new), part) in old.zip(new).zip(celt.blend()) {
                    *old += part * (new - *old);
                }
            }
            self.has_bridge = true;
            #[cfg(test)]
            {
                self.range = range.state();
            }
        }
        #[cfg(test)]
        {
            self.range = if range.all_bits() > u8::BITS {
                self.range ^ range.state()
            } else {
                0
            };
        }
        Ok(())
    }

    fn decode_silk(&mut self, range: &mut RangeDecoder<'_>, kind: Kind) {
        let speed = speed_of(kind);
        let milliseconds = (kind.samples / PER_MILLISECOND) as usize;
        self.speech.iter_mut().for_each(Vec::clear);
        self.silk.is_unheard = self.is_unheard;
        self.silk
            .decode(range, speed, milliseconds, kind.is_stereo, &mut self.speech);
        self.set_speed(speed);
        self.upsample();
    }
}

fn celt_of(celt: &mut Option<Box<Celt>>, is_unheard: bool) -> &mut Celt {
    let celt = celt.get_or_insert_default();
    celt.is_unheard = is_unheard;
    celt
}

const fn speed_of(kind: Kind) -> Speed {
    match (kind.mode, kind.bandwidth) {
        (Mode::Silk, Bandwidth::Narrow) => Speed::Narrow,
        (Mode::Silk, Bandwidth::Medium) => Speed::Medium,
        _ => Speed::Wide,
    }
}

/// Takes the additional frame out of one with SILK: RFC 6716, section 4.5.1.
fn read_bridge<'a>(range: &mut RangeDecoder<'a>, mode: Mode) -> Option<Bridge<'a>> {
    const LEAST_BITS: u32 = 17;
    const LEAST_BITS_OF_HYBRID: u32 = 37;
    const RARITY: u32 = 12;
    let is_hybrid = mode == Mode::Hybrid;
    let least = if is_hybrid { LEAST_BITS_OF_HYBRID } else { LEAST_BITS };
    if range.used_bits() + least > range.all_bits() || is_hybrid && !range.rare_bit(RARITY) {
        return None;
    }
    let is_first = range.even_bit();
    let len = if is_hybrid {
        range.number(256) + 2
    } else {
        range.all_bits() / u8::BITS - range.used_bits().div_ceil(u8::BITS)
    };
    if range.used_bits() + len * u8::BITS > range.all_bits() {
        // No encoder writes this. The reference decoder leaves out both.
        range.split_off(usize::MAX);
        return None;
    }
    Some(Bridge {
        data: range.split_off(len as usize),
        is_first,
    })
}

/// Adds sound to the beginning of the last `samples`.
fn add_to_end(sound: &mut [Vec<f32>; 2], more: &[Vec<f32>; 2], samples: usize) {
    for (sound, more) in sound.iter_mut().zip(more) {
        let start = sound.len().saturating_sub(samples);
        for (to, from) in sound.iter_mut().skip(start).zip(more) {
            *to += from;
        }
    }
}

pub(super) struct OpusDecoder {
    head: Head,
    /// For each channel of the output, its place in the stream.
    order: Vec<usize>,
    factor: f32,
    streams: Vec<Stream>,
    /// A packet had other bytes than zeros.
    has_heard: bool,
    /// Whether somebody needs the sound and not only the verdict.
    is_heard: bool,
}

impl OpusDecoder {
    pub(super) fn new(track: &Track) -> Result<Self> {
        let head = if track.codec_config.is_empty() {
            let channels = u8::try_from(track.channels.count()).ok();
            channels
                .and_then(Head::plain)
                .ok_or("a stream of Opus with many channels has no header")
        } else {
            Head::parse(&track.codec_config)
        };
        let head = head.map_err(|fault| Error::damaged(fault, 0))?;
        if head.mapping == Mapping::Unknown {
            return Err(Error::unsupported("Opus with an unknown meaning of its channels"));
        }
        Ok(Self {
            order: head.order(),
            factor: head.factor(),
            streams: (0..head.streams).map(|_| Stream::default()).collect(),
            head,
            has_heard: false,
            is_heard: true,
        })
    }

    fn decode_packet(&mut self, data: &[u8], out: &mut AudioBuffer) -> Result<(), Fault> {
        /// Encoders begin padded packets with other bytes.
        const LEAST_ZEROS: usize = 16;
        let is_blank = data.iter().all(|&byte| byte == 0);
        if is_blank && self.has_heard && data.len() >= LEAST_ZEROS {
            return Err("a packet has nothing but zeros");
        }
        self.has_heard |= !is_blank;
        let is_heard = self.is_heard;
        let samples = self.each_packet(data, |stream, packet| {
            stream.is_unheard = !is_heard;
            stream.decode(packet)?;
            Ok(packet.samples())
        })?;
        if is_heard {
            self.hand_out(samples as usize, out);
        } else {
            let _ = out.start_f32(SAMPLE_RATE, self.head.layout(), samples as usize);
        }
        Ok(())
    }

    /// Says whether any stream had a copy of the lost frame.
    fn recover_packet(&mut self, data: &[u8], out: &mut AudioBuffer) -> Result<bool, Fault> {
        let mut is_found = false;
        let samples = self.each_packet(data, |stream, packet| {
            is_found |= stream.recover(packet);
            Ok(packet.kind.samples)
        })?;
        if is_found {
            self.hand_out(samples as usize, out);
        }
        Ok(is_found)
    }

    /// Hands the packet of every stream to `decode`, which returns the length of the sound that it made.
    fn each_packet(
        &mut self,
        data: &[u8],
        mut decode: impl FnMut(&mut Stream, &Frames<'_>) -> Result<u32, Fault>,
    ) -> Result<u32, Fault> {
        const UNEQUAL: Fault = "the streams of a packet have different lengths";
        let mut rest = data;
        let mut samples = None;
        let mut made = None;
        let count = self.streams.len();
        for (index, stream) in self.streams.iter_mut().enumerate() {
            // All packets but the last one tell their length.
            let packet = if index + 1 == count {
                Frames::parse(rest)?
            } else {
                let (packet, following) = Frames::parse_delimited(rest)?;
                rest = following;
                packet
            };
            if *samples.get_or_insert(packet.samples()) != packet.samples() {
                return Err(UNEQUAL);
            }
            let len = decode(stream, &packet)?;
            if *made.get_or_insert(len) != len {
                return Err(UNEQUAL);
            }
        }
        Ok(made.unwrap_or(0))
    }

    /// Brings the channels of all streams in order.
    fn hand_out(&self, samples: usize, out: &mut AudioBuffer) {
        let planes = out.start_f32(SAMPLE_RATE, self.head.layout(), samples);
        for (plane, &place) in planes.zip(&self.order) {
            let decoded = match &self.head.mapping {
                Mapping::Places(places) => places.get(place).copied().unwrap_or(SILENT),
                Mapping::Matrix(matrix) => {
                    let channels = self.order.len();
                    let factors = matrix.iter().skip(place).step_by(channels).copied();
                    mix(&self.streams, self.head.pairs, factors, self.factor, plane);
                    continue;
                }
                Mapping::Unknown => SILENT,
            };
            match channel(&self.streams, self.head.pairs, decoded) {
                Source::Silence => plane.fill(0.0),
                Source::Side(sound) => {
                    for (to, from) in plane.iter_mut().zip(sound) {
                        *to = from * self.factor;
                    }
                }
                Source::Both([left, right]) => {
                    for (to, (left, right)) in plane.iter_mut().zip(left.iter().zip(right)) {
                        *to = f32::midpoint(*left, *right) * self.factor;
                    }
                }
            }
        }
    }
}

enum Source<'a> {
    Silence,
    /// A channel of a stream with two.
    Side(&'a [f32]),
    /// A stream with one channel, whose packets may have two nevertheless.
    Both([&'a [f32]; 2]),
}

fn channel(streams: &[Stream], pairs: usize, decoded: u8) -> Source<'_> {
    let decoded_place = usize::from(decoded);
    if decoded == SILENT {
        return Source::Silence;
    }
    if decoded_place < pairs * 2 {
        let stream = streams.get(decoded_place / 2);
        let sound = stream.and_then(|stream| stream.sound.get(decoded_place % 2));
        return sound.map_or(Source::Silence, |sound| Source::Side(sound));
    }
    streams.get(decoded_place - pairs).map_or(Source::Silence, |stream| {
        let [left, right] = &stream.sound;
        Source::Both([left, right])
    })
}

/// Makes one channel of all decoded ones, given its row of the matrix.
fn mix(streams: &[Stream], pairs: usize, row: impl Iterator<Item = i16>, factor: f32, plane: &mut [f32]) {
    const UNIT: f32 = 32_768.0;
    plane.fill(0.0);
    for (decoded, share) in (0..SILENT).zip(row) {
        if share == 0 {
            continue;
        }
        let share = f32::from(share) / UNIT * factor;
        match channel(streams, pairs, decoded) {
            Source::Silence => {}
            Source::Side(sound) => {
                for (to, from) in plane.iter_mut().zip(sound) {
                    *to += from * share;
                }
            }
            Source::Both([left, right]) => {
                for (to, (left, right)) in plane.iter_mut().zip(left.iter().zip(right)) {
                    *to += f32::midpoint(*left, *right) * share;
                }
            }
        }
    }
}

impl Decoder for OpusDecoder {
    fn decode(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        self.decode_packet(&packet.data, out)
            .map_err(|fault| Error::damaged(fault, packet.offset))
    }

    fn verify(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        self.is_heard = false;
        let result = self.decode(packet, out);
        self.is_heard = true;
        result
    }

    fn recover(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<bool> {
        self.recover_packet(&packet.data, out)
            .map_err(|fault| Error::damaged(fault, packet.offset))
    }

    fn reset(&mut self) {
        self.streams.fill_with(Stream::default);
    }

    fn preroll(&self) -> u32 {
        PREROLL
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use super::*;

    #[test]
    fn a_matrix_mixes_the_decoded_channels() {
        let stream = |left: f32, right: f32| Stream {
            sound: [vec![left; 2], vec![right; 2]],
            ..Stream::default()
        };
        // A stream with two channels and one with a single one.
        let streams = [stream(0.5, -0.25), stream(0.125, 0.125)];
        let mut plane = [9.0; 2];
        mix(&streams, 1, [16_384, -32_768, 8192].into_iter(), 2.0, &mut plane);
        assert_eq!(plane, [1.0625; 2]);
    }

    /// Packets of a test vector with the state that the encoder had after them.
    fn vector(path: &Path) -> Vec<(u32, Vec<u8>)> {
        let data = fs::read(path).unwrap();
        let mut rest = &data[..];
        let mut packets = Vec::new();
        while let Some((head, following)) = rest.split_first_chunk::<8>() {
            let [l0, l1, l2, l3, r0, r1, r2, r3] = *head;
            let (packet, after) = following.split_at(u32::from_be_bytes([l0, l1, l2, l3]) as usize);
            packets.push((u32::from_be_bytes([r0, r1, r2, r3]), packet.to_vec()));
            rest = after;
        }
        packets
    }

    /// Compares every packet with the state of the encoder, and writes the sound next to the vectors, to be compared with theirs.
    #[test]
    #[ignore = "needs the test vectors of RFC 8251 in tmp/opus_vectors"]
    fn test_vectors() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tmp/opus_vectors/opus_newvectors");
        for number in 1..=12 {
            let packets = vector(&folder.join(format!("testvector{number:02}.bit")));
            let mut stream = Stream::default();
            let mut wrong = Vec::new();
            let mut sound = Vec::new();
            for (index, (state, packet)) in packets.iter().enumerate() {
                let frames = Frames::parse(packet).unwrap();
                if stream.decode(&frames).is_err() || stream.range != *state {
                    wrong.push(index);
                }
                let [left, other] = &mut stream.sound;
                left.resize(frames.samples() as usize, 0.0);
                other.resize(frames.samples() as usize, 0.0);
                for (left, right) in left.iter().zip(other) {
                    sound.extend(left.to_le_bytes());
                    sound.extend(right.to_le_bytes());
                }
            }
            assert!(
                wrong.is_empty(),
                "test vector {number}: {} of {} packets are wrong, the first ones {:?}",
                wrong.len(),
                packets.len(),
                &wrong[..wrong.len().min(8)]
            );
            fs::write(folder.join(format!("testvector{number:02}.f32")), sound).unwrap();
        }
    }
}
