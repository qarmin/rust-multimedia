use alloc::{vec, vec::Vec};

use super::header;
use crate::{
    bytes::ByteReader,
    containers::{
        ContainerFormat,
        blocks::{BlockFile, BlockFormat, Counts, SizeField, bytes_of_sound},
        riff::{Chunk, ChunkId, Chunks, UNKNOWN_SIZE},
    },
    error::{Error, Result},
    input::Input,
    media::Endian,
    problem::{Problem, Problems},
};

pub(super) const FORMAT: ChunkId = *b"fmt ";
pub(super) const DATA: ChunkId = *b"data";
const FACT: ChunkId = *b"fact";
/// Sizes of 64 bits for a file whose other sizes are 0xFFFFFFFF.
const LONG_SIZES: ChunkId = *b"ds64";
/// The sizes of the file and of the sound and the number of samples.
const LONG_SIZES_BYTES: usize = 24;
/// Longer format chunks are cut: 18 fixed bytes and an extension with a size of 16 bits.
const MAX_FORMAT_BYTES: usize = 18 + u16::MAX as usize;
/// Bytes of the four letters `WAVE` behind the header of the file.
const RIFF_FORM_BYTES: u64 = 4;
/// The same as a GUID in Wave64.
const WAVE64_FORM_BYTES: u64 = 16;

/// What the first bytes of a file say about all that follows.
struct Form {
    container: ContainerFormat,
    chunks: Chunks,
    /// Offset of the first chunk.
    first: u64,
    /// The sizes stand in a chunk of their own.
    is_long: bool,
}

impl Form {
    fn read(input: &mut Input<'_>, start: u64) -> Result<Self> {
        let magic: &[u8] = input.exactly(start, size_of::<ChunkId>(), "the header of the file")?;
        let (container, chunks, form_bytes) = match magic {
            b"RIFX" => (ContainerFormat::Wav, Chunks::Riff(Endian::Big), RIFF_FORM_BYTES),
            b"riff" => (ContainerFormat::Wave64, Chunks::Wave64, WAVE64_FORM_BYTES),
            _ => (ContainerFormat::Wav, Chunks::Riff(Endian::Little), RIFF_FORM_BYTES),
        };
        let is_long = matches!(magic, b"RF64" | b"BW64");
        Ok(Self {
            is_long,
            container,
            chunks,
            first: start + chunks.header_bytes() as u64 + form_bytes,
        })
    }

    /// The size field at the end of a chunk header.
    const fn size_field(&self, body: u64, counts: Counts) -> SizeField {
        let bytes = self.chunks.size_bytes();
        SizeField {
            offset: body - bytes as u64,
            bytes,
            counts,
        }
    }

    /// From where the size of a chunk with this body counts.
    const fn counted_from(&self, body: u64) -> u64 {
        match self.chunks {
            Chunks::Riff(_) => body,
            Chunks::Wave64 => body - self.chunks.header_bytes() as u64,
        }
    }
}

/// Reads the file from its first header at `start` up to the sound; the format has to come before it.
pub(in crate::containers) fn read(input: &mut Input<'_>, start: u64, problems: &mut Problems) -> Result<BlockFile> {
    let form = Form::read(input, start)?;
    let body = start + form.chunks.header_bytes() as u64;
    let mut sizes = vec![form.size_field(body, Counts::FileFrom(form.counted_from(body)))];
    let mut format = None;
    let mut long_size = None;
    let mut samples = None;
    let mut chunk = form.chunks.read(input, form.first)?;
    let mut end = form.first;
    while let Some(mut current) = chunk {
        match (current.id, format.take()) {
            (DATA, Some(format)) => {
                let counts = match long_size {
                    None => Counts::SoundFrom(form.counted_from(current.start)),
                    Some(_) => Counts::Elsewhere,
                };
                sizes.push(form.size_field(current.start, counts));
                if current.size == UNKNOWN_SIZE {
                    if form.is_long && long_size.is_none() {
                        let error =
                            Error::damaged("the chunk with the size of the sound (ds64) is missing", form.first);
                        problems.push(Problem::of_container(&error));
                    }
                    current.size = long_size.unwrap_or(UNKNOWN_SIZE);
                }
                return describe(input, &form, format, current, sizes, samples, problems);
            }
            (DATA, None) => {
                return Err(Error::damaged("the sound comes without a format chunk", current.start));
            }
            (FORMAT, None) => format = Some(read_format(input, form.chunks, current)?),
            (LONG_SIZES, found) if form.chunks == Chunks::Riff(Endian::Little) => {
                format = found;
                let bytes = input.exactly(current.start, LONG_SIZES_BYTES, "the chunk of long sizes")?;
                let mut reader = ByteReader::new(bytes, current.start, Endian::Little, "the chunk of long sizes");
                let _file_bytes = reader.u64()?;
                long_size = Some(reader.u64()?);
                sizes = vec![form.size_field(body, Counts::Elsewhere)];
                sizes.extend(long_size_fields(body, current.start));
            }
            (FACT, found) => {
                format = found;
                let bytes = form.chunks.size_bytes();
                if current.size >= u64::from(bytes) && long_size.is_none() {
                    let data = input.up_to(current.start, usize::from(bytes))?;
                    let mut reader =
                        ByteReader::new(data, current.start, form.chunks.endian(), "the number of samples");
                    samples = match form.chunks {
                        Chunks::Riff(_) => reader.u32().ok().map(u64::from),
                        Chunks::Wave64 => reader.u64().ok(),
                    };
                    sizes.push(SizeField {
                        offset: current.start,
                        bytes,
                        counts: Counts::Samples,
                    });
                }
            }
            (_, found) => format = found,
        }
        end = current.end();
        chunk = form.chunks.next(input, current)?;
    }
    Err(Error::truncated(
        "the file ends before the sound",
        end.min(input.size()),
    ))
}

fn long_size_fields(file_body: u64, long_sizes: u64) -> [SizeField; 3] {
    let field = |index: u64, counts| SizeField {
        offset: long_sizes + index * size_of::<u64>() as u64,
        bytes: size_of::<u64>() as u8,
        counts,
    };
    [
        field(0, Counts::FileFrom(file_body)),
        field(1, Counts::Sound),
        field(2, Counts::Samples),
    ]
}

pub(super) fn read_format(input: &mut Input<'_>, chunks: Chunks, chunk: Chunk) -> Result<BlockFormat> {
    let len = usize::try_from(chunk.size).unwrap_or(usize::MAX).min(MAX_FORMAT_BYTES);
    let limits = input.control().limits;
    let bytes = input.exactly(chunk.start, len, "the format chunk")?;
    header::parse(bytes, chunk.start, chunks.endian(), &limits)
}

fn describe(
    input: &mut Input<'_>,
    form: &Form,
    format: BlockFormat,
    data: Chunk,
    sizes: Vec<SizeField>,
    samples: Option<u64>,
    problems: &mut Problems,
) -> Result<BlockFile> {
    let (bytes, missing_bytes) = bytes_of_sound(input, form.chunks, data, problems)?;
    Ok(BlockFile {
        container: form.container,
        format,
        start: data.start,
        bytes,
        missing_bytes,
        endian: form.chunks.endian(),
        alignment: form.chunks.alignment(),
        told_samples: samples,
        sizes,
    })
}
