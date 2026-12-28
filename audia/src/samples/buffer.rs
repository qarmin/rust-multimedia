use alloc::vec::Vec;
use core::slice::ChunksExactMut;

use super::{AudioSpec, Channels, Sample, SampleFormat};

const EMPTY_SPEC: AudioSpec = AudioSpec {
    sample_rate: 1,
    channels: Channels::MONO,
    format: SampleFormat::I16,
};

/// Native samples of all channels, reused from packet to packet.
///
/// A decoder picks the type with [`Self::start_int`], [`Self::start_f32`] or [`Self::start_f64`] and fills the channels it gets. Lengths count samples of one channel.
#[derive(Debug, Clone)]
pub struct AudioBuffer {
    spec: AudioSpec,
    /// One channel after the other, each `stride` long, of which `start..start + len` counts.
    planes: Planes,
    stride: usize,
    start: usize,
    len: usize,
}

#[derive(Debug, Clone)]
enum Planes {
    Int(Vec<i32>),
    F32(Vec<f32>),
    F64(Vec<f64>),
}

/// Samples of one channel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Channel<'a> {
    Int(&'a [i32]),
    F32(&'a [f32]),
    F64(&'a [f64]),
}

impl Default for AudioBuffer {
    fn default() -> Self {
        Self {
            spec: EMPTY_SPEC,
            planes: Planes::Int(Vec::new()),
            stride: 0,
            start: 0,
            len: 0,
        }
    }
}

macro_rules! start {
    ($(#[$doc:meta])* $name:ident, $ty:ty, $variant:ident, $format:expr, ($($argument:ident: $argument_type:ty)?)) => {
        $(#[$doc])*
        pub fn $name(
            &mut self,
            sample_rate: u32,
            channels: Channels,
            $($argument: $argument_type,)?
            len: usize,
        ) -> ChunksExactMut<'_, $ty> {
            self.set_shape(AudioSpec { sample_rate: sample_rate.max(1), channels, format: $format }, len);
            if !matches!(self.planes, Planes::$variant(_)) {
                self.planes = Planes::$variant(Vec::new());
            }
            let Planes::$variant(samples) = &mut self.planes else {
                return <&mut [$ty]>::default().chunks_exact_mut(1);
            };
            samples.resize(len * usize::from(channels.count()), Default::default());
            samples.chunks_exact_mut(len.max(1))
        }
    };
}

impl AudioBuffer {
    start!(
        /// Makes room for `len` integers in each channel and returns the channels. They hold old samples until they are overwritten.
        start_int, i32, Int, SampleFormat::Int { bits }, (bits: u8)
    );
    start!(
        /// Like [`Self::start_int`] for `f32`.
        start_f32,
        f32,
        F32,
        SampleFormat::F32,
        ()
    );
    start!(
        /// Like [`Self::start_int`] for `f64`.
        start_f64,
        f64,
        F64,
        SampleFormat::F64,
        ()
    );

    /// Replaces the content by `len` samples of silence.
    pub fn fill_silence(&mut self, spec: AudioSpec, len: usize) {
        match spec.format {
            SampleFormat::Int { bits } => self
                .start_int(spec.sample_rate, spec.channels, bits, len)
                .for_each(|channel| channel.fill(0)),
            SampleFormat::F32 => self
                .start_f32(spec.sample_rate, spec.channels, len)
                .for_each(|channel| channel.fill(0.0)),
            SampleFormat::F64 => self
                .start_f64(spec.sample_rate, spec.channels, len)
                .for_each(|channel| channel.fill(0.0)),
        }
    }

    pub const fn spec(&self) -> AudioSpec {
        self.spec
    }

    /// Samples of each channel.
    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub const fn clear(&mut self) {
        self.len = 0;
    }

    /// Drops samples of every channel at the start and at the end.
    pub fn trim(&mut self, start: usize, end: usize) {
        let start = start.min(self.len);
        self.start += start;
        self.len = (self.len - start).saturating_sub(end);
    }

    /// The channels in order, see [`Channels`].
    pub fn channels(&self) -> impl Iterator<Item = Channel<'_>> {
        (0..usize::from(self.spec.channels.count())).map(|index| {
            let start = index * self.stride + self.start;
            let range = start..start + self.len;
            match &self.planes {
                Planes::Int(samples) => Channel::Int(samples.get(range).unwrap_or_default()),
                Planes::F32(samples) => Channel::F32(samples.get(range).unwrap_or_default()),
                Planes::F64(samples) => Channel::F64(samples.get(range).unwrap_or_default()),
            }
        })
    }

    /// Appends the samples to `out`, converted and interleaved.
    pub fn interleave<S: Sample>(&self, out: &mut Vec<S>) {
        let count = usize::from(self.spec.channels.count());
        let old_len = out.len();
        out.resize(old_len + self.len * count, S::default());
        let out = out.get_mut(old_len..).unwrap_or_default();
        if count == 2 && self.interleave_pair(out) {
            return;
        }
        for (index, channel) in self.channels().enumerate() {
            let targets = out.iter_mut().skip(index).step_by(count);
            match (channel, self.spec.format) {
                (Channel::Int(samples), SampleFormat::Int { bits }) => {
                    let convert = S::from_int(bits);
                    targets
                        .zip(samples)
                        .for_each(|(target, &sample)| *target = convert(sample));
                }
                (Channel::F32(samples), _) => targets
                    .zip(samples)
                    .for_each(|(target, &sample)| *target = S::from_f32(sample)),
                (Channel::F64(samples), _) => targets
                    .zip(samples)
                    .for_each(|(target, &sample)| *target = S::from_f64(sample)),
                (Channel::Int(_), _) => {}
            }
        }
    }

    /// Both channels of stereo at once, which takes half of the time.
    fn interleave_pair<S: Sample>(&self, out: &mut [S]) -> bool {
        fn join<T: Copy, S>(out: &mut [S], first: &[T], second: &[T], convert: impl Fn(T) -> S) {
            for ((out, &first), &second) in out.as_chunks_mut().0.iter_mut().zip(first).zip(second) {
                *out = [convert(first), convert(second)];
            }
        }
        let mut channels = self.channels();
        let (Some(first), Some(second)) = (channels.next(), channels.next()) else {
            return false;
        };
        match (first, second, self.spec.format) {
            (Channel::Int(first), Channel::Int(second), SampleFormat::Int { bits }) => {
                join(out, first, second, S::from_int(bits));
            }
            (Channel::F32(first), Channel::F32(second), _) => join(out, first, second, S::from_f32),
            (Channel::F64(first), Channel::F64(second), _) => join(out, first, second, S::from_f64),
            _ => return false,
        }
        true
    }

    /// Appends the native samples to `out`, interleaved and in little endian order, integers in the fewest whole bytes ([`SampleFormat::bytes`]). Hashes of decoded sound are taken over this form, which is also that of the MD5 inside FLAC files.
    pub fn write_bytes(&self, out: &mut Vec<u8>) {
        self.write_mapped(out, |sample| sample);
    }

    /// Like [`Self::write_bytes`] in the form of WAV files: significant bits at the top, single bytes unsigned.
    pub(crate) fn write_wav_bytes(&self, out: &mut Vec<u8>) {
        const UNSIGNED_ZERO: i32 = 0x80;
        let SampleFormat::Int { bits } = self.spec.format else {
            return self.write_bytes(out);
        };
        let width = self.spec.format.bytes();
        let shift = (width * 8).saturating_sub(usize::from(bits));
        let sign_flip = if width == 1 { UNSIGNED_ZERO } else { 0 };
        self.write_mapped(out, |sample| (sample << shift) ^ sign_flip);
    }

    fn write_mapped(&self, out: &mut Vec<u8>, map: impl Fn(i32) -> i32 + Copy) {
        let count = usize::from(self.spec.channels.count());
        let width = self.spec.format.bytes();
        let old_len = out.len();
        out.resize(old_len + self.len * count * width, 0);
        let out = out.get_mut(old_len..).unwrap_or_default();
        for (index, channel) in self.channels().enumerate() {
            let place = (index, count);
            match channel {
                Channel::Int(samples) => match width {
                    1 => put_bytes::<1, _>(out, place, samples, |sample| low_bytes(map(sample))),
                    2 => put_bytes::<2, _>(out, place, samples, |sample| low_bytes(map(sample))),
                    3 => put_bytes::<3, _>(out, place, samples, |sample| low_bytes(map(sample))),
                    _ => put_bytes::<4, _>(out, place, samples, |sample| low_bytes(map(sample))),
                },
                Channel::F32(samples) => put_bytes(out, place, samples, f32::to_le_bytes),
                Channel::F64(samples) => put_bytes(out, place, samples, f64::to_le_bytes),
            }
        }
    }

    const fn set_shape(&mut self, spec: AudioSpec, len: usize) {
        self.spec = spec;
        self.stride = len;
        self.start = 0;
        self.len = len;
    }
}

fn low_bytes<const N: usize>(sample: i32) -> [u8; N] {
    let bytes = sample.to_le_bytes();
    core::array::from_fn(|index| bytes.get(index).copied().unwrap_or_default())
}

fn put_bytes<const N: usize, T: Copy>(
    out: &mut [u8],
    (channel, channels): (usize, usize),
    samples: &[T],
    to_bytes: impl Fn(T) -> [u8; N],
) {
    let targets = out.as_chunks_mut::<N>().0.iter_mut().skip(channel).step_by(channels);
    targets
        .zip(samples)
        .for_each(|(target, &sample)| *target = to_bytes(sample));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stereo() -> AudioBuffer {
        let mut buffer = AudioBuffer::default();
        let channels = buffer.start_int(8000, Channels::STEREO, 16, 4);
        for (channel, values) in channels.zip([[1, 2, 3, 4], [-1, -2, -3, -4]]) {
            channel.copy_from_slice(&values);
        }
        buffer
    }

    #[test]
    fn trims_both_ends_and_interleaves() {
        let mut buffer = stereo();
        buffer.trim(1, 1);
        let mut samples = vec![9_i16];
        buffer.interleave(&mut samples);
        assert_eq!(samples, [9, 2, -2, 3, -3]);
        let mut bytes = Vec::new();
        buffer.write_bytes(&mut bytes);
        assert_eq!(bytes, [2, 0, 0xfe, 0xff, 3, 0, 0xfd, 0xff]);
        buffer.trim(5, 0);
        assert!(buffer.is_empty());
    }

    #[test]
    fn changes_its_type_and_shape() {
        let mut buffer = stereo();
        let spec = AudioSpec {
            sample_rate: 48_000,
            channels: Channels::new(3),
            format: SampleFormat::F32,
        };
        buffer.fill_silence(spec, 2);
        assert_eq!(buffer.spec(), spec);
        assert!(buffer.channels().eq([Channel::F32(&[0.0; 2]); 3]));
        buffer.fill_silence(spec, 0);
        assert_eq!(buffer.channels().count(), 3);
        assert!(buffer.is_empty());
    }
}
