use std::fmt;

/// Enough for the signature of every known container. Formats without any need a few frames.
pub(crate) const DETECT_BYTES: usize = 1 << 13;

/// Of the core of DTS, as it is in bare files.
const DTS_SYNC: [u8; 4] = [0x7f, 0xfe, 0x80, 0x01];
const RIFF_FORM_OFFSET: usize = 8;
/// Name of the first object of ASF.
const ASF_GUID: [u8; 16] = *b"\x30\x26\xb2\x75\x8e\x66\xcf\x11\xa6\xd9\0\xaa\0\x62\xce\x6c";
const WAVE64_RIFF_GUID: [u8; 16] = *b"riff\x2e\x91\xcf\x11\xa5\xd6\x28\xdb\x04\xc1\0\0";

/// Starts of files that hold other ones or sound without a header of its own.
const STARTS: [&[u8]; 14] = [
    b"fLaC",
    b"OggS\0\x02",
    b"caff\0\x01",
    b"ftyp",
    b"moov",
    b"\x1a\x45\xdf\xa3",
    b"RIFF",
    b"FORM",
    b"PK\x03\x04",
    b"Rar!\x1a\x07",
    b"7z\xbc\xaf\x27\x1c",
    b"ustar",
    b"%PDF-",
    b"\x30\x26\xb2\x75\x8e\x66\xcf\x11",
];
/// Pictures in front of a stream, a disguise that some servers use.
const PICTURES: [&[u8]; 3] = [b"\x89PNG", b"\xff\xd8\xff", b"GIF8"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ContainerFormat {
    /// RIFF WAVE, its big endian form RIFX and its long form RF64, also called BW64
    Wav,
    /// Sony Wave64, WAV with sizes of 64 bits
    Wave64,
    /// AIFF and AIFF-C
    Aiff,
    /// CRI ADX, sound of games
    Adx,
    /// Native FLAC
    Flac,
    /// Frames of MPEG audio, layers I to III, such as MP3 files
    Mpeg,
    /// Frames of AAC with headers of ADTS
    Adts,
    /// Frames of AC-3
    Ac3,
    /// Frames of E-AC-3
    Eac3,
    /// Frames of SBC, the codec of Bluetooth
    Sbc,
    Ogg,
    /// MP4, M4A and QuickTime
    Mp4,
    /// Core Audio Format
    Caf,
    /// Matroska and `WebM`
    Matroska,
    /// Flash Video
    Flv,
    /// MPEG transport stream
    MpegTs,
    WavPack,
    /// True Audio
    Tta,
    /// Monkey's Audio
    Ape,
    /// Musepack, versions 7 and 8
    Musepack,
    /// Advanced Systems Format, which holds WMA
    Asf,
}

impl ContainerFormat {
    /// Recognizes the container by the first bytes, whether or not this build can read it. Eight kilobytes are enough, less than that is taken for a whole file. ID3 tags in front of it have to be left out.
    pub fn detect(start: &[u8]) -> Option<Self> {
        if is_flac(start) {
            return Some(Self::Flac);
        }
        // Among its frames are bytes that look like those of MPEG audio.
        if start.starts_with(&DTS_SYNC) {
            return None;
        }
        Self::by_signature(start).or_else(|| {
            let (format, place) = find_frames(start)?;
            let before = start.get(..place).unwrap_or_default();
            (!holds_other_file(before)).then_some(format)
        })
    }

    /// Whether [`crate::media::Track::samples`] is the real length.
    pub(crate) const fn tells_exact_length(self) -> bool {
        !matches!(self, Self::Matroska | Self::Flv | Self::Asf)
    }

    fn by_signature(start: &[u8]) -> Option<Self> {
        if is_mp4(start) {
            return Some(Self::Mp4);
        }
        if is_mpeg_ts(start) {
            return Some(Self::MpegTs);
        }
        if is_flv(start) {
            return Some(Self::Flv);
        }
        if is_adx(start) {
            return Some(Self::Adx);
        }
        if start.starts_with(&ASF_GUID) {
            return Some(Self::Asf);
        }
        let form = start.get(RIFF_FORM_OFFSET..).unwrap_or_default();
        let form = form.first_chunk()?;
        match start.first_chunk()? {
            b"OggS" => Some(Self::Ogg),
            b"caff" => Some(Self::Caf),
            b"wvpk" => Some(Self::WavPack),
            b"TTA1" => Some(Self::Tta),
            b"MAC " | b"MACF" => is_ape(start).then_some(Self::Ape),
            b"MPCK" => start
                .get(4..6)
                .is_some_and(|name| name.iter().all(u8::is_ascii_uppercase))
                .then_some(Self::Musepack),
            // Behind the letters stand a small version and the large one, which is always 7.
            [b'M', b'P', b'+', version] => (version & 0x0f == 7).then_some(Self::Musepack),
            b"\x1a\x45\xdf\xa3" => Some(Self::Matroska),
            b"RIFF" | b"RIFX" | b"RF64" | b"BW64" => (form == b"WAVE").then_some(Self::Wav),
            b"FORM" => matches!(form, b"AIFF" | b"AIFC").then_some(Self::Aiff),
            b"riff" => {
                let guids = start.strip_prefix(&WAVE64_RIFF_GUID)?.get(size_of::<u64>()..)?;
                guids.starts_with(b"wave").then_some(Self::Wave64)
            }
            _ => None,
        }
    }
}

/// Behind words that also begin texts, Monkey's Audio has a version from 3.0 to 4.99, which is no text.
fn is_ape(start: &[u8]) -> bool {
    const MAGIC_BYTES: usize = 4;
    let version = start.get(MAGIC_BYTES..).and_then(<[u8]>::first_chunk);
    version.is_some_and(|&version| (3000..5000).contains(&u16::from_le_bytes(version)))
}

/// Whether a file begins with a box that stands at the start of MP4 and QuickTime.
fn is_mp4(start: &[u8]) -> bool {
    let Some((size, rest)) = start.split_first_chunk() else {
        return false;
    };
    match rest.first_chunk() {
        Some(b"ftyp" | b"moov" | b"mdat") => true,
        // Also words, but no text has a small number in front of them.
        Some(b"wide" | b"free") => u32::from_be_bytes(*size) < 1 << 24,
        _ => false,
    }
}

/// Whether the bytes in front of the first frame belong to a file of another kind, so that the frames are a part of what it holds.
pub(super) fn holds_other_file(before: &[u8]) -> bool {
    let is_there = |known: &&[u8]| before.windows(known.len()).any(|window| window == *known);
    STARTS.iter().any(is_there) || PICTURES.iter().any(|known| before.starts_with(known))
}

/// The kind of frames that follow each other without any container, and where the first one is.
#[cfg_attr(
    not(any(feature = "aac", feature = "ac3", feature = "mp3", feature = "sbc")),
    expect(unused_variables, reason = "without codecs whose frames can be found")
)]
fn find_frames(start: &[u8]) -> Option<(ContainerFormat, usize)> {
    // The surest of them, because every header has a checksum.
    #[cfg(feature = "sbc")]
    if let Some(place) = super::sbc::find_start(start) {
        return Some((ContainerFormat::Sbc, place));
    }
    #[cfg(feature = "ac3")]
    if let Some(place) = super::ac3::find_start(start) {
        let frame = crate::codecs::ac3::header::Group::parse(start.get(place..)?)?;
        let format = if frame.first.is_enhanced {
            ContainerFormat::Eac3
        } else {
            ContainerFormat::Ac3
        };
        return Some((format, place));
    }
    #[cfg(feature = "aac")]
    if let Some(place) = super::adts::find_start(start) {
        return Some((ContainerFormat::Adts, place));
    }
    #[cfg(feature = "mp3")]
    if let Some(place) = super::mpeg::find_start(start) {
        return Some((ContainerFormat::Mpeg, place));
    }
    None
}

#[cfg(feature = "mpegts")]
fn is_mpeg_ts(start: &[u8]) -> bool {
    super::mpeg_ts::is_start(start)
}

#[cfg(not(feature = "mpegts"))]
fn is_mpeg_ts(_start: &[u8]) -> bool {
    false
}

#[cfg(feature = "flv")]
fn is_flv(start: &[u8]) -> bool {
    super::flv::is_start(start)
}

#[cfg(not(feature = "flv"))]
fn is_flv(start: &[u8]) -> bool {
    start.starts_with(b"FLV\x01")
}

#[cfg(feature = "adx")]
fn is_adx(start: &[u8]) -> bool {
    super::adx::is_start(start)
}

#[cfg(not(feature = "adx"))]
fn is_adx(_start: &[u8]) -> bool {
    false
}

#[cfg(feature = "flac")]
fn is_flac(start: &[u8]) -> bool {
    super::flac::is_start(start)
}

#[cfg(not(feature = "flac"))]
fn is_flac(start: &[u8]) -> bool {
    start.starts_with(b"fLaC")
}

impl fmt::Display for ContainerFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Wav => "wav",
            Self::Wave64 => "w64",
            Self::Aiff => "aiff",
            Self::Adx => "adx",
            Self::Flac => "flac",
            Self::Mpeg => "mp3",
            Self::Adts => "aac",
            Self::Ac3 => "ac3",
            Self::Eac3 => "eac3",
            Self::Sbc => "sbc",
            Self::Ogg => "ogg",
            Self::Mp4 => "mp4",
            Self::Caf => "caf",
            Self::Matroska => "matroska",
            Self::Flv => "flv",
            Self::MpegTs => "mpegts",
            Self::WavPack => "wv",
            Self::Tta => "tta",
            Self::Ape => "ape",
            Self::Musepack => "mpc",
            Self::Asf => "asf",
        })
    }
}
