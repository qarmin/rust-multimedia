//! RIFF WAVE, its big endian form RIFX and the forms for long files, RF64 (also called BW64) and Wave64.

mod bare_dts;
pub(crate) mod bursts;
#[cfg(all(feature = "repair", feature = "adpcm"))]
pub(crate) mod gap;
mod header;
mod look;
mod reader;
#[cfg(feature = "repair")]
pub(crate) mod remains;
#[cfg(feature = "std")]
mod writer;

#[cfg(any(feature = "repair", all(feature = "aac", feature = "avi")))]
use alloc::vec::Vec;
use alloc::{boxed::Box, sync::Arc, vec};
use core::ops::Range;

#[cfg(any(feature = "avi", feature = "matroska"))]
pub(super) use header::parse_little_endian as parse_format;
pub(super) use reader::read;
#[cfg(feature = "std")]
pub use writer::WavWriter;

#[cfg(feature = "repair")]
use self::bursts::Bursts;
use self::bursts::Packed;
use super::{
    ContainerFormat, Demuxer,
    blocks::{BlockDemuxer, BlockFile, BlockFormat},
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
const TAG_OKI_ADPCM: u16 = 0x10;
const TAG_IMA_ADPCM: u16 = 0x11;
const TAG_DIALOGIC_ADPCM: u16 = 0x17;
const TAG_YAMAHA_ADPCM: u16 = 0x20;
const TAG_GSM: u16 = 0x31;
const TAG_G726: u16 = 0x45;
pub(super) const TAG_MPEG: u16 = 0x50;
pub(super) const TAG_MP3: u16 = 0x55;
const TAG_CREATIVE_ADPCM: u16 = 0x200;
pub(super) const TAG_AC3: u16 = 0x2000;
#[cfg(feature = "dts")]
const TAG_DTS: u16 = 0x2001;
/// AAC in ADTS, or in packets that only containers with chunks can hold.
#[cfg(any(feature = "aac", all(feature = "avi", feature = "repair")))]
pub(super) const TAG_AAC: u16 = 0xff;
#[cfg(feature = "aac")]
const TAG_ADTS: u16 = 0x1600;
#[cfg(all(feature = "aac", feature = "mpegts"))]
const TAG_LOAS: u16 = 0x1602;
/// The same with a `HEAACWAVEINFO`, which tells the form of the packets.
#[cfg(feature = "aac")]
const TAG_HE_AAC: u16 = 0x1610;
#[cfg(all(feature = "aac", feature = "avi"))]
const PACKETS_WITHOUT_HEADERS: [u8; 2] = [0, 0];
#[cfg(all(feature = "aac", feature = "mpegts"))]
const PACKETS_IN_LOAS: [u8; 2] = [3, 0];
/// The fields of `HEAACWAVEINFO` behind the form of the packets. The configuration of AAC follows them.
#[cfg(all(feature = "aac", feature = "avi"))]
const HE_AAC_FIELDS_BYTES: usize = 10;
const TAG_G722: u16 = 0x28f;
/// The real tag starts the GUID of `WAVEFORMATEXTENSIBLE`.
const TAG_EXTENSIBLE: u16 = 0xfffe;
/// What follows the tag in a GUID made from a format tag.
const GUID_TAIL: [u8; 14] = [0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71];
/// As the bytes stand in files, which is 38FAC13A-1D81-6143-A40D-CE53CA607CD1 for programs that read the fields of a GUID.
const GUID_OF_DFPWM: [u8; 16] = *b"\x3a\xc1\xfa\x38\x81\x1d\x43\x61\xa4\x0d\xce\x53\xca\x60\x7c\xd1";
/// Codecs with a GUID that is not made from their tag, as the bytes stand in files. The frames tell AC-3 and E-AC-3 apart.
const OTHER_GUIDS: [([u8; 16], u16); 3] = [
    // MEDIASUBTYPE_DOLBY_AC3 and KSDATAFORMAT_SUBTYPE_AC3_AUDIO
    (
        *b"\x2c\x80\x6d\xe0\x46\xdb\xcf\x11\xb4\xd1\x00\x80\x5f\x6c\xbb\xea",
        TAG_AC3,
    ),
    // MEDIASUBTYPE_DOLBY_DDPLUS
    (
        *b"\xaf\x87\xfb\xa7\x02\x2d\xfb\x42\xa4\xd4\x05\xcd\x93\x84\x3b\xdd",
        TAG_AC3,
    ),
    // MEDIASUBTYPE_MPEG2_AUDIO
    (
        *b"\x2b\x80\x6d\xe0\x46\xdb\xcf\x11\xb4\xd1\x00\x80\x5f\x6c\xbb\xea",
        TAG_MPEG,
    ),
];
/// Bytes that `WAVEFORMATEXTENSIBLE` adds to `WAVEFORMATEX`.
const EXTENSION_BYTES: u16 = 22;

/// The codec when its frames tell their length themselves and this build can read them. `start` is where the sound begins.
#[cfg_attr(
    not(any(feature = "aac", feature = "dts")),
    expect(clippy::unnecessary_wraps, reason = "looking at the sound may fail")
)]
pub(super) fn framed(input: &mut Input<'_>, format: &BlockFormat, start: u64) -> Result<Option<Kind>> {
    #[cfg(not(any(feature = "aac", feature = "dts")))]
    let _ = (input, start);
    Ok(match format.codec {
        #[cfg(feature = "aac")]
        Codec::Other(CodecId::Wave(TAG_ADTS)) => Some(Kind::Adts),
        #[cfg(all(feature = "aac", feature = "mpegts"))]
        Codec::Other(CodecId::Wave(TAG_LOAS)) => Some(Kind::Latm),
        #[cfg(all(feature = "aac", feature = "mpegts"))]
        Codec::Other(CodecId::Wave(TAG_HE_AAC)) if format.codec_config.starts_with(&PACKETS_IN_LOAS) => {
            Some(Kind::Latm)
        }
        #[cfg(feature = "aac")]
        Codec::Other(CodecId::Wave(TAG_AAC | TAG_HE_AAC)) if super::adts::begins_at(input, start)? => Some(Kind::Adts),
        Codec::Other(CodecId::Wave(TAG_MPEG | TAG_MP3)) if cfg!(feature = "mp3") => Some(Kind::Mpeg),
        Codec::Other(CodecId::Wave(TAG_AC3)) if cfg!(feature = "ac3") => Some(Kind::Ac3),
        // Discs of music have words of 14 bits instead, which are not read.
        #[cfg(feature = "dts")]
        Codec::Other(CodecId::Wave(TAG_DTS)) if super::dts::begins_at(input, start)? => Some(Kind::Dts),
        _ => None,
    })
}

/// The configuration of AAC whose chunks are packets without headers, empty when it is missing. `None` for everything else.
#[cfg(all(feature = "aac", feature = "avi"))]
pub(super) fn config_of_packets(format: &BlockFormat) -> Option<Vec<u8>> {
    match format.codec {
        Codec::Other(CodecId::Wave(TAG_AAC)) => Some(format.codec_config.clone()),
        Codec::Other(CodecId::Wave(TAG_HE_AAC)) => {
            let fields = format.codec_config.strip_prefix(&PACKETS_WITHOUT_HEADERS)?;
            Some(fields.get(HE_AAC_FIELDS_BYTES..).unwrap_or_default().to_vec())
        }
        _ => None,
    }
}

/// The description of a file whose sound consists of frames, `None` for all others.
#[cfg(feature = "repair")]
pub(crate) fn read_framed(input: &mut Input<'_>, start: u64) -> Result<Option<(Kind, BlockFile)>> {
    let file = read(input, start, &mut Problems::default())?;
    Ok(framed(input, &file.format, file.start)?.map(|kind| (kind, file)))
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
    let mut file = read(&mut input, start, &mut problems)?;
    let Some(kind) = framed(&mut input, &file.format, file.start)? else {
        if let Some(packed) = Packed::find(&mut input, &file)?
            && let Some(bursts) = packed.read(&mut input)?
        {
            return packed.open(input, format, bursts, problems);
        }
        bare_dts::describe(&mut input, &mut file)?;
        return Ok(Box::new(BlockDemuxer::new(input, file, problems)));
    };
    let place = file.start..file.start.saturating_add(file.bytes);
    if input.is_endless() {
        return pieces::open_live(input, place, (format, kind), problems);
    }
    pieces::open(sound_of(input, place), (format, kind), problems)
}

/// Sound that is packed for a digital output, `None` for all other files.
#[cfg(feature = "repair")]
pub(crate) fn read_packed(input: &mut Input<'_>, start: u64) -> Result<Option<(BlockFile, Packed, Bursts)>> {
    let file = read(input, start, &mut Problems::default())?;
    let Some(packed) = Packed::find(input, &file)? else {
        return Ok(None);
    };
    Ok(packed.read(input)?.map(|bursts| (file, packed, bursts)))
}

/// Also tells where the sound lies.
#[cfg(feature = "repair")]
pub(super) fn open_with_media(
    mut input: Input<'_>,
    start: u64,
    format: ContainerFormat,
) -> Result<(Box<dyn Demuxer + '_>, Vec<Range<u64>>)> {
    let mut problems = Problems::default();
    let file = read(&mut input, start, &mut problems)?;
    if let Some(packed) = Packed::find(&mut input, &file)?
        && let Some(bursts) = packed.read(&mut input)?
    {
        let media = Packed::media(&bursts);
        return Ok((packed.open(input, format, bursts, problems)?, media));
    }
    let media = file.start..file.start.saturating_add(file.bytes);
    Ok((Box::new(BlockDemuxer::new(input, file, problems)), vec![media]))
}
