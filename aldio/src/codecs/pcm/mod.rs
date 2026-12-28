//! Samples without compression, and the logarithmic ones of G.711.

mod g711;

use alloc::{format, vec::Vec};

use super::Decoder;
use crate::{
    error::{Error, Result},
    media::{Endian, Packet, PcmEncoding, PcmLayout, Track},
    samples::{AudioBuffer, Channels, SampleFormat},
};

const SIGN_BIT: u32 = 1 << 31;

#[derive(Debug)]
pub(super) struct PcmDecoder {
    sample_rate: u32,
    channels: Channels,
    layout: PcmLayout,
    /// For every channel its place in a sample, see [`crate::media::Codec::Pcm`]; empty when it is the usual one.
    places: Vec<u8>,
}

impl PcmDecoder {
    pub(super) fn new(track: &Track, layout: PcmLayout) -> Result<Self> {
        let known_bytes = match layout.encoding {
            PcmEncoding::Signed | PcmEncoding::Unsigned => 1..=8,
            PcmEncoding::Float => 4..=8,
            PcmEncoding::ALaw | PcmEncoding::MuLaw => 1..=1,
        };
        let bits = u32::from(layout.bits);
        let has_known_width = known_bytes.contains(&layout.bytes) && (1..=u32::from(layout.bytes) * 8).contains(&bits);
        let is_odd_float = layout.encoding == PcmEncoding::Float && !matches!(layout.bytes, 4 | 8);
        if !has_known_width || is_odd_float || track.channels.count() == 0 {
            return Err(Error::unsupported(format!(
                "{} with {} bits and {}",
                track.codec, layout.bits, track.channels
            )));
        }
        Ok(Self {
            sample_rate: track.sample_rate,
            channels: track.channels,
            layout,
            places: if is_order(&track.codec_config, track.channels) {
                track.codec_config.clone()
            } else {
                Vec::new()
            },
        })
    }

    /// Fills integer channels from samples of `N` bytes.
    fn decode_int<const N: usize>(
        &self,
        data: &[u8],
        len: usize,
        out: &mut AudioBuffer,
        read: impl Fn([u8; N]) -> i32,
    ) {
        let SampleFormat::Int { bits } = self.layout.sample_format() else {
            return;
        };
        let channels = out.start_int(self.sample_rate, self.channels, bits, len);
        fill(channels, data, self.channels, &self.places, read);
    }

    fn decode_linear<const N: usize>(&self, data: &[u8], len: usize, out: &mut AudioBuffer) {
        let sign_flip = if self.layout.encoding == PcmEncoding::Unsigned {
            SIGN_BIT
        } else {
            0
        };
        // Bits below those of a word are not decoded.
        let shift = u32::from(SampleFormat::MAX_INT_BITS.saturating_sub(self.layout.bits));
        let finish = move |word: u32| (word ^ sign_flip).cast_signed() >> shift;
        match self.layout.endian {
            Endian::Little => self.decode_int(data, len, out, |bytes| finish(top_aligned_le::<N>(bytes))),
            Endian::Big => self.decode_int(data, len, out, |bytes| finish(top_aligned_be::<N>(bytes))),
        }
    }

    fn decode_float(&self, data: &[u8], len: usize, out: &mut AudioBuffer) {
        let (rate, channels, endian) = (self.sample_rate, self.channels, self.layout.endian);
        let places = &*self.places;
        match (self.layout.bytes, endian) {
            (4, Endian::Little) => fill(
                out.start_f32(rate, channels, len),
                data,
                channels,
                places,
                f32::from_le_bytes,
            ),
            (4, Endian::Big) => fill(
                out.start_f32(rate, channels, len),
                data,
                channels,
                places,
                f32::from_be_bytes,
            ),
            (_, Endian::Little) => fill(
                out.start_f64(rate, channels, len),
                data,
                channels,
                places,
                f64::from_le_bytes,
            ),
            (_, Endian::Big) => fill(
                out.start_f64(rate, channels, len),
                data,
                channels,
                places,
                f64::from_be_bytes,
            ),
        }
    }
}

/// Whether every channel is named exactly once.
fn is_order(places: &[u8], channels: Channels) -> bool {
    let mut sorted = places.to_vec();
    sorted.sort_unstable();
    sorted.len() == usize::from(channels.count()) && sorted.into_iter().eq(0..places.len() as u8)
}

fn fill<'o, T: 'o, const N: usize>(
    outputs: impl Iterator<Item = &'o mut [T]>,
    data: &[u8],
    channels: Channels,
    places: &[u8],
    read: impl Fn([u8; N]) -> T,
) {
    let samples = data.as_chunks::<N>().0;
    for (index, output) in outputs.enumerate() {
        let place = places.get(index).map_or(index, |&place| usize::from(place));
        let of_channel = samples.iter().skip(place).step_by(usize::from(channels.count()));
        output
            .iter_mut()
            .zip(of_channel)
            .for_each(|(target, &bytes)| *target = read(bytes));
    }
}

/// The bytes of a sample, or the highest four of them, as the highest ones of a word.
fn top_aligned_le<const N: usize>(bytes: [u8; N]) -> u32 {
    let mut word = [0; 4];
    word.iter_mut()
        .rev()
        .zip(bytes.iter().rev())
        .for_each(|(to, &from)| *to = from);
    u32::from_le_bytes(word)
}

fn top_aligned_be<const N: usize>(bytes: [u8; N]) -> u32 {
    let mut word = [0; 4];
    word.iter_mut().zip(bytes).for_each(|(to, from)| *to = from);
    u32::from_be_bytes(word)
}

impl Decoder for PcmDecoder {
    fn decode(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> Result<()> {
        let data = &*packet.data;
        let block = usize::from(self.layout.bytes) * usize::from(self.channels.count());
        let len = data.len() / block;
        if !data.len().is_multiple_of(block) {
            let end = packet.offset + data.len() as u64;
            return Err(Error::truncated("a packet of PCM ends inside a sample", end));
        }
        match (self.layout.encoding, self.layout.bytes) {
            (PcmEncoding::ALaw, _) => self.decode_int(data, len, out, |[code]| g711::from_alaw(code)),
            (PcmEncoding::MuLaw, _) => self.decode_int(data, len, out, |[code]| g711::from_mulaw(code)),
            (PcmEncoding::Float, _) => self.decode_float(data, len, out),
            (_, 1) => self.decode_linear::<1>(data, len, out),
            (_, 2) => self.decode_linear::<2>(data, len, out),
            (_, 3) => self.decode_linear::<3>(data, len, out),
            (_, 4) => self.decode_linear::<4>(data, len, out),
            (_, 5) => self.decode_linear::<5>(data, len, out),
            (_, 6) => self.decode_linear::<6>(data, len, out),
            (_, 7) => self.decode_linear::<7>(data, len, out),
            (_, _) => self.decode_linear::<8>(data, len, out),
        }
        Ok(())
    }

    fn reset(&mut self) {}
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::*;
    use crate::{
        media::{Codec, TimeBase, TrackLabel, Trim},
        samples::Channel,
    };

    fn decode(encoding: PcmEncoding, endian: Endian, bytes: u8, bits: u8, data: &[u8]) -> AudioBuffer {
        let layout = PcmLayout {
            encoding,
            endian,
            bytes,
            bits,
        };
        decode_channels(layout, Channels::MONO, &[], data)
    }

    fn decode_channels(layout: PcmLayout, channels: Channels, places: &[u8], data: &[u8]) -> AudioBuffer {
        let track = Track {
            id: 0,
            codec: Codec::Pcm(layout),
            sample_rate: 8000,
            channels,
            sample_format: layout.sample_format(),
            time_base: TimeBase::of_samples(8000),
            samples: None,
            label: TrackLabel::NONE,
            coded_bytes: None,
            codec_config: places.to_vec(),
        };
        let packet = Packet {
            track: 0,
            offset: 0,
            time: None,
            duration: None,
            trim: Trim::default(),
            new_track: None,
            data: Cow::Borrowed(data),
        };
        let mut out = AudioBuffer::default();
        let mut decoder = PcmDecoder::new(&track, layout).unwrap();
        decoder.decode(&packet, &mut out).unwrap();
        assert_eq!(out.spec(), track.spec());
        out
    }

    #[test]
    fn integers_of_every_width_and_order() {
        use Endian::{Big, Little};
        use PcmEncoding::{Signed, Unsigned};
        for (encoding, endian, bytes, bits, data, expected) in [
            (Unsigned, Little, 1, 8, vec![0, 128, 255], vec![-128, 0, 127]),
            (Signed, Little, 1, 8, vec![0, 128, 255], vec![0, -128, -1]),
            (Signed, Little, 2, 16, vec![0xfe, 0xff, 1, 0], vec![-2, 1]),
            (Signed, Big, 2, 16, vec![0xff, 0xfe, 0, 1], vec![-2, 1]),
            (Signed, Little, 2, 12, vec![0xf0, 0xff], vec![-1]),
            (Signed, Little, 3, 24, vec![1, 0, 0x80], vec![-0x007f_ffff]),
            (Signed, Big, 3, 20, vec![0x7f, 0xff, 0xf0], vec![0x7_ffff]),
            (Signed, Little, 4, 24, vec![0, 5, 0, 0], vec![5]),
            (Unsigned, Big, 4, 32, vec![0, 0, 0, 0], vec![i32::MIN]),
            (
                Signed,
                Little,
                8,
                64,
                vec![9, 9, 9, 9, 0xfe, 0xff, 0xff, 0xff],
                vec![-2],
            ),
            (Signed, Big, 8, 64, vec![0, 0, 0, 7, 0xff, 0xff, 0xff, 0xff], vec![7]),
            (Signed, Big, 5, 36, vec![0x80, 0, 0, 1, 0xf0], vec![i32::MIN + 1]),
        ] {
            let out = decode(encoding, endian, bytes, bits, &data);
            assert!(out.channels().eq([Channel::Int(&expected)]), "{encoding:?} {bits}");
        }
    }

    #[test]
    fn floats_stay_as_they_are() {
        let double = decode(PcmEncoding::Float, Endian::Big, 8, 64, &(-0.25_f64).to_be_bytes());
        assert!(double.channels().eq([Channel::F64(&[-0.25])]));
        let single = decode(PcmEncoding::Float, Endian::Little, 4, 32, &1.5_f32.to_le_bytes());
        assert!(single.channels().eq([Channel::F32(&[1.5])]));
    }

    #[test]
    fn channels_are_put_in_order() {
        let layout = PcmLayout {
            encoding: PcmEncoding::Signed,
            endian: Endian::Little,
            bytes: 1,
            bits: 8,
        };
        let channels = Channels::with_mask(3, 7);
        for (places, expected) in [
            (&[1, 2, 0][..], [[2, 5], [3, 6], [1, 4]]),
            (&[][..], [[1, 4], [2, 5], [3, 6]]),
            // No order of three channels.
            (&[1, 2, 2][..], [[1, 4], [2, 5], [3, 6]]),
            (&[1, 0][..], [[1, 4], [2, 5], [3, 6]]),
        ] {
            let out = decode_channels(layout, channels, places, &[1, 2, 3, 4, 5, 6]);
            assert!(
                out.channels().eq(expected.iter().map(|samples| Channel::Int(samples))),
                "{places:?}"
            );
        }
    }
}
