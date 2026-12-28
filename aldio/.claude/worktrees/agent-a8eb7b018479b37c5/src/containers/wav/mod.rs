//! RIFF WAVE, its big endian form RIFX and the forms for long files, RF64 (also called BW64) and Wave64.

mod header;
mod reader;
mod writer;

use std::{ops::Range, sync::Arc};

#[cfg(feature = "matroska")]
pub(super) use header::parse_little_endian as parse_format;
pub(super) use reader::read;
pub use writer::WavWriter;

use super::{
    ContainerFormat, Demuxer,
    blocks::{BlockDemuxer, BlockFile},
    pieces::{self, Kind, Piece, Stream},
};
use crate::{
    error::Result,
    input::Input,
    media::{Codec, CodecId},
    problem::Problems,
};

const TAG_PCM: u16 = 1;
const TAG_MS_ADPCM: u16 = 2;
const TAG_FLOAT: u16 = 3;
const TAG_ALAW: u16 = 6;
const TAG_MULAW: u16 = 7;
const TAG_IMA_ADPCM: u16 = 0x11;
const TAG_G726: u16 = 0x45;
const TAG_MPEG: u16 = 0x50;
const TAG_MP3: u16 = 0x55;
const TAG_AC3: u16 = 0x2000;
const TAG_G722: u16 = 0x28f;
/// The real tag starts the GUID of `WAVEFORMATEXTENSIBLE`.
const TAG_EXTENSIBLE: u16 = 0xfffe;
/// What follows the tag in a GUID made from a format tag.
const GUID_TAIL: [u8; 14] = [0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71];
/// As the bytes stand in files, which is 38FAC13A-1D81-6143-A40D-CE53CA607CD1 for programs that read the fields of a GUID.
const GUID_OF_DFPWM: [u8; 16] = *b"\x3a\xc1\xfa\x38\x81\x1d\x43\x61\xa4\x0d\xce\x53\xca\x60\x7c\xd1";
/// Bytes that `WAVEFORMATEXTENSIBLE` adds to `WAVEFORMATEX`.
const EXTENSION_BYTES: u16 = 22;

/// The codec when its frames tell their length themselves and this build can read them.
fn framed(codec: Codec) -> Option<Kind> {
    match codec {
        Codec::Other(CodecId::Wave(TAG_MPEG | TAG_MP3)) if cfg!(feature = "mp3") => Some(Kind::Mpeg),
        Codec::Other(CodecId::Wave(TAG_AC3)) if cfg!(feature = "ac3") => Some(Kind::Ac3),
        _ => None,
    }
}

/// Whether the sound consists of frames that tell their length themselves.
#[cfg(feature = "repair")]
pub(super) fn has_frames(file: &BlockFile) -> bool {
    framed(file.format.codec).is_some()
}

/// The description of a file whose sound consists of frames, `None` for all others.
#[cfg(feature = "repair")]
pub(crate) fn read_framed(input: &mut Input<'_>, start: u64) -> Result<Option<(Kind, BlockFile)>> {
    let file = read(input, start, &mut Problems::default())?;
    Ok(framed(file.format.codec).map(|kind| (kind, file)))
}

/// A part of the file as a stream of its own.
pub(super) fn sound_of(input: Input<'_>, place: Range<u64>) -> Stream<'_> {
    let piece = Piece {
        in_stream: 0,
        in_file: place.start,
    };
    Stream::new(
        input,
        Arc::new(vec![piece].into()),
        place.end - place.start,
        #[cfg(feature = "mpegts")]
        Arc::default(),
    )
}

/// Sound of codecs with frames is read like a bare file, everything else in blocks.
pub(super) fn open<'a>(mut input: Input<'a>, start: u64, format: ContainerFormat) -> Result<Box<dyn Demuxer + 'a>> {
    let mut problems = Problems::default();
    let file = read(&mut input, start, &mut problems)?;
    let Some(kind) = framed(file.format.codec) else {
        return Ok(Box::new(BlockDemuxer::new(input, file, problems)));
    };
    pieces::open(
        sound_of(input, file.start..file.start + file.bytes),
        (format, kind),
        problems,
    )
}
