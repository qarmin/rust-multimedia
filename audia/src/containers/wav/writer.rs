use alloc::{format, vec::Vec};
use std::{
    io,
    io::{Seek, SeekFrom, Write},
};

use super::{EXTENSION_BYTES, GUID_TAIL, TAG_EXTENSIBLE, TAG_FLOAT, TAG_PCM};
use crate::{
    error::{Error, Result},
    samples::{AudioBuffer, AudioSpec, Channels, Sample, SampleFormat},
};

/// Bytes from the end of the size field of RIFF to the first chunk.
const FORM_BYTES: u32 = 4;
const RIFF_SIZE_OFFSET: u64 = 4;
const CHUNK_HEADER_BYTES: u32 = 8;
const FORMAT_BYTES: u32 = 16;
const EXTENSIBLE_FORMAT_BYTES: u32 = 18 + EXTENSION_BYTES as u32;
const BITS_PER_BYTE: u16 = 8;
/// More bits or channels need the extensible form.
const MAX_PLAIN_BITS: u16 = 16;
const MAX_PLAIN_CHANNELS: u16 = 2;

/// The sizes of a long file: of the file, of the sound, the number of samples and the length of an empty table.
const LONG_SIZES_BYTES: u32 = 28;

/// Writes PCM into a WAV file. [`Self::finish`] has to be called, it writes the sizes.
///
/// A file that gets longer than 4 GiB becomes RF64, the form of WAV with sizes of 64 bits, but only when it was started with [`Self::with_length`].
#[derive(Debug)]
pub struct WavWriter<W: Write + Seek> {
    out: W,
    spec: AudioSpec,
    /// Bytes between the start of the file and the sound.
    header_bytes: u32,
    data_bytes: u64,
    /// Room for the sizes of a long file was left behind the first header.
    has_room: bool,
    /// Longest file whose sizes fit 32 bits; tests make it shorter.
    max_plain_bytes: u64,
    bytes: Vec<u8>,
}

impl<W: Write + Seek> WavWriter<W> {
    /// `out` has to be empty.
    pub fn new(out: W, spec: AudioSpec) -> Result<Self> {
        Self::start(out, spec, false)
    }

    /// Like [`Self::new`] for a file with this many samples in each channel, `None` when it is not known. Leaves room for longer sizes when they may be needed.
    pub fn with_length(out: W, spec: AudioSpec, samples: Option<u64>) -> Result<Self> {
        const LONGEST_HEADER: u64 = 1024;
        let sample_bytes = u64::from(spec.channels.count()) * spec.format.bytes() as u64;
        let bytes = samples.and_then(|samples| samples.checked_mul(sample_bytes));
        let fits = bytes.is_some_and(|bytes| bytes < u64::from(u32::MAX) - LONGEST_HEADER);
        Self::start(out, spec, !fits)
    }

    fn start(mut out: W, spec: AudioSpec, has_room: bool) -> Result<Self> {
        let header = header(spec, has_room)?;
        out.write_all(&header).map_err(write_error)?;
        Ok(Self {
            out,
            spec,
            header_bytes: header.len() as u32,
            data_bytes: 0,
            has_room,
            max_plain_bytes: u64::from(u32::MAX) - 1,
            bytes: Vec::new(),
        })
    }

    pub const fn spec(&self) -> AudioSpec {
        self.spec
    }

    /// Appends native samples, which have to be of the kind the file was started with.
    pub fn write_native(&mut self, samples: &AudioBuffer) -> Result<()> {
        self.check_spec(samples.spec())?;
        self.bytes.clear();
        samples.write_wav_bytes(&mut self.bytes);
        self.write_collected()
    }

    /// Appends interleaved samples; the file has to be started with [`Sample::FORMAT`].
    pub fn write_samples<S: Sample>(&mut self, samples: &[S]) -> Result<()> {
        self.check_spec(AudioSpec {
            format: S::FORMAT,
            ..self.spec
        })?;
        self.bytes.clear();
        for &sample in samples {
            sample.write_le_bytes(&mut self.bytes);
        }
        self.write_collected()
    }

    /// Fails for sound of another kind than that the file was started with.
    pub fn check_spec(&self, spec: AudioSpec) -> Result<()> {
        if spec == self.spec {
            return Ok(());
        }
        Err(Error::unsupported(format!(
            "a WAV file whose sound changes from {} to {spec}",
            self.spec
        )))
    }

    fn write_collected(&mut self) -> Result<()> {
        self.data_bytes += self.bytes.len() as u64;
        if self.is_long() && !self.has_room {
            return Err(Error::limit("the size of a WAV file", "4 GiB"));
        }
        self.out.write_all(&self.bytes).map_err(write_error)
    }

    const fn is_long(&self) -> bool {
        self.header_bytes as u64 + self.data_bytes > self.max_plain_bytes
    }

    pub fn finish(mut self) -> Result<W> {
        self.write_sizes().map_err(write_error)?;
        Ok(self.out)
    }

    fn write_sizes(&mut self) -> io::Result<()> {
        let padding = self.data_bytes % 2;
        if padding == 1 {
            self.out.write_all(&[0])?;
        }
        let riff_bytes = u64::from(self.header_bytes - CHUNK_HEADER_BYTES) + self.data_bytes + padding;
        let is_long = self.is_long();
        let short = |size: u64| if is_long { u32::MAX } else { size as u32 }.to_le_bytes();
        if is_long {
            let sample_bytes = u64::from(self.spec.channels.count()) * self.spec.format.bytes() as u64;
            self.out.seek(SeekFrom::Start(0))?;
            self.out.write_all(b"RF64")?;
            self.out
                .seek(SeekFrom::Start(u64::from(CHUNK_HEADER_BYTES + FORM_BYTES)))?;
            self.out.write_all(b"ds64")?;
            self.out.write_all(&LONG_SIZES_BYTES.to_le_bytes())?;
            for size in [riff_bytes, self.data_bytes, self.data_bytes / sample_bytes] {
                self.out.write_all(&size.to_le_bytes())?;
            }
        }
        self.out.seek(SeekFrom::Start(RIFF_SIZE_OFFSET))?;
        self.out.write_all(&short(riff_bytes))?;
        self.out.seek(SeekFrom::Start(u64::from(self.header_bytes) - 4))?;
        self.out.write_all(&short(self.data_bytes))?;
        self.out.seek(SeekFrom::End(0))?;
        self.out.flush()
    }
}

fn write_error(source: io::Error) -> Error {
    Error::io("cannot write the WAV file", source)
}

fn header(spec: AudioSpec, has_room: bool) -> Result<Vec<u8>> {
    let channels = spec.channels.count();
    let bytes = spec.format.bytes() as u16;
    let (tag, valid_bits) = match spec.format {
        SampleFormat::Int { bits } => (TAG_PCM, u16::from(bits)),
        SampleFormat::F32 | SampleFormat::F64 => (TAG_FLOAT, bytes * BITS_PER_BYTE),
    };
    let block = channels.checked_mul(bytes).filter(|&block| block > 0);
    let block = block.ok_or_else(|| Error::unsupported(format!("{channels} channels in a WAV file")))?;
    let bits = bytes * BITS_PER_BYTE;
    let is_usual = spec.channels == Channels::new(channels) && channels <= MAX_PLAIN_CHANNELS;
    let is_plain = is_usual && bits == valid_bits && (bits <= MAX_PLAIN_BITS || tag == TAG_FLOAT);

    let mut out = Vec::new();
    out.extend(b"RIFF");
    out.extend(FORM_BYTES.to_le_bytes());
    out.extend(b"WAVE");
    if has_room {
        out.extend(b"JUNK");
        out.extend(LONG_SIZES_BYTES.to_le_bytes());
        out.extend([0; LONG_SIZES_BYTES as usize]);
    }
    out.extend(b"fmt ");
    out.extend(
        if is_plain {
            FORMAT_BYTES
        } else {
            EXTENSIBLE_FORMAT_BYTES
        }
        .to_le_bytes(),
    );
    out.extend(if is_plain { tag } else { TAG_EXTENSIBLE }.to_le_bytes());
    out.extend(channels.to_le_bytes());
    out.extend(spec.sample_rate.to_le_bytes());
    out.extend(spec.sample_rate.saturating_mul(u32::from(block)).to_le_bytes());
    out.extend(block.to_le_bytes());
    out.extend(bits.to_le_bytes());
    if !is_plain {
        out.extend(EXTENSION_BYTES.to_le_bytes());
        out.extend(valid_bits.to_le_bytes());
        out.extend(spec.channels.speakers().unwrap_or_default().mask().to_le_bytes());
        out.extend(tag.to_le_bytes());
        out.extend(GUID_TAIL);
    }
    out.extend(b"data");
    out.extend(0_u32.to_le_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::{Control, containers, media::Codec, samples::AudioBuffer};

    #[test]
    fn a_written_file_describes_itself() {
        let spec = AudioSpec {
            sample_rate: 96_000,
            channels: Channels::with_mask(6, 0x3f),
            format: SampleFormat::Int { bits: 20 },
        };
        let mut samples = AudioBuffer::default();
        for channel in samples.start_int(spec.sample_rate, spec.channels, 20, 3) {
            channel.copy_from_slice(&[1, -1, 0x7_ffff]);
        }
        let mut writer = WavWriter::new(Cursor::new(Vec::new()), spec).unwrap();
        writer.write_native(&samples).unwrap();
        writer.write_samples(&[0_i16; 6]).unwrap_err();
        let file = writer.finish().unwrap().into_inner();
        assert_eq!(file.len(), 68 + 3 * 6 * 3);
        assert_eq!(file[68..77], [0x10, 0, 0, 0x10, 0, 0, 0x10, 0, 0]);

        let mut demuxer = containers::open(file, &Control::default()).unwrap();
        let track = demuxer.tracks()[0].clone();
        assert_eq!(track.spec(), spec);
        assert_eq!(track.samples, Some(3));
        assert!(matches!(track.codec, Codec::Pcm(_)));
        assert!(demuxer.take_problems().is_empty());
    }

    #[test]
    fn a_long_file_becomes_rf64() {
        let write = |samples, max_plain_bytes| {
            let mut writer = WavWriter::with_length(
                Cursor::new(Vec::new()),
                AudioSpec {
                    sample_rate: 8000,
                    channels: Channels::STEREO,
                    format: SampleFormat::I16,
                },
                samples,
            )?;
            writer.max_plain_bytes = max_plain_bytes;
            writer.write_samples(&[1_i16; 200])?;
            writer.finish().map(Cursor::into_inner)
        };
        assert!(write(Some(100), u64::MAX).unwrap().starts_with(b"RIFF"));
        write(Some(100), 200).unwrap_err();
        let unknown = write(None, u64::MAX).unwrap();
        let long = write(None, 200).unwrap();
        assert!(unknown.starts_with(b"RIFF") && long.starts_with(b"RF64"));
        for file in [unknown, long] {
            let mut demuxer = containers::open(file, &Control::default()).unwrap();
            assert_eq!(demuxer.tracks()[0].samples, Some(100));
            assert!(demuxer.take_problems().is_empty());
        }
    }

    #[test]
    fn an_odd_length_is_padded() {
        let spec = AudioSpec {
            sample_rate: 8000,
            channels: Channels::MONO,
            format: SampleFormat::Int { bits: 8 },
        };
        let mut samples = AudioBuffer::default();
        samples.fill_silence(spec, 3);
        let mut writer = WavWriter::new(Cursor::new(Vec::new()), spec).unwrap();
        writer.write_native(&samples).unwrap();
        let file = writer.finish().unwrap().into_inner();
        assert_eq!(file[40..], [3, 0, 0, 0, 0x80, 0x80, 0x80, 0]);
        assert_eq!(file[4..8], 40_u32.to_le_bytes());
    }
}
