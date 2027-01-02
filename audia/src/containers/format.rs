use core::fmt;

use crate::media::Codec;

/// Enough for the signature of every known container. Formats without any need a few frames.
pub(crate) const DETECT_BYTES: usize = 1 << 13;

/// Of the core of DTS, as it is in bare files.
const DTS_SYNC: [u8; 4] = [0x7f, 0xfe, 0x80, 0x01];
const RIFF_FORM_OFFSET: usize = 8;
const FRM8_FORM_OFFSET: usize = 12;
const DSF_HEADER_BYTES: u64 = 28;
/// Name of the first object of ASF.
const ASF_GUID: [u8; 16] = *b"\x30\x26\xb2\x75\x8e\x66\xcf\x11\xa6\xd9\0\xaa\0\x62\xce\x6c";
pub(crate) const WAVE64_RIFF_GUID: [u8; 16] = *b"riff\x2e\x91\xcf\x11\xa5\xd6\x28\xdb\x04\xc1\0\0";

/// Starts of files that this library reads and that hold frames of their own.
const STARTS: [&[u8]; 9] = [
    b"fLaC",
    b"OggS\0\x02",
    b"caff\0\x01",
    b"ftyp",
    b"moov",
    b"\x1a\x45\xdf\xa3",
    b"RIFF",
    b"FORM",
    b"\x30\x26\xb2\x75\x8e\x66\xcf\x11",
];
/// Files that hold other ones, whose start may also come later.
const HOLDERS: [(&[u8], &str); 7] = [
    (b"DTSHDHDR", "a file of DTS-HD"),
    (b"\0\0\x01\xba", "an MPEG program stream"),
    (b"PK\x03\x04", "a ZIP archive"),
    (b"Rar!\x1a\x07", "a RAR archive"),
    (b"7z\xbc\xaf\x27\x1c", "a 7z archive"),
    (b"ustar", "a tar archive"),
    (b"%PDF-", "a PDF document"),
];
/// Files in whose data a few frames may appear by chance. Some servers also put a picture in front of a stream as a disguise.
const OTHERS: [(&[u8], &str); 18] = [
    (b"\x89PNG", "a PNG picture"),
    (b"\xff\xd8\xff", "a JPEG picture"),
    (b"GIF8", "a GIF picture"),
    (b"II*\0", "a TIFF picture"),
    (b"MM\0*", "a TIFF picture"),
    (b"8BPS", "a Photoshop picture"),
    (b"\0\0\x01\xb3", "a bare MPEG video"),
    (b"MThd", "a MIDI file"),
    (b"\x1f\x8b\x08", "a gzip archive"),
    (b"\xfd7zXZ\0", "an xz archive"),
    (b"\x28\xb5\x2f\xfd", "a Zstandard archive"),
    (b"\x7fELF", "a program"),
    (b"SQLite format 3\0", "a database"),
    (b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1", "an old Office document"),
    (b"Creative Voice File\x1a", "a file of Sound Blaster (VOC)"),
    (b"NIST_1A\n", "speech in a file of NIST"),
    (b"\xff\x55\xff\xaa\xff\x55\xff\xaa", "a file of Covox"),
    (b"PRAM\0\0", "sounds of a Kurzweil synthesizer"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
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
    /// AU, the files of Sun and `NeXT`
    Au,
    /// Frames of GSM 06.10, speech of telephones
    Gsm,
    /// DSF of Sony, sound of one bit
    Dsf,
    /// DSDIFF of Philips, sound of one bit
    Dsdiff,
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
    /// Dolby TrueHD and MLP
    TrueHd,
    /// Frames of DTS, also with the extensions of DTS-HD between them
    Dts,
    /// DTS in the chunks of `.dtshd`
    DtsHd,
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
    /// MPEG program stream, as on DVDs
    MpegPs,
    /// Audio Video Interleave
    Avi,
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
            return find_dts(start).map(|_| Self::Dts);
        }
        Self::by_signature(start).or_else(|| {
            if has_packs(start) || has_packets(start) {
                return None;
            }
            let (format, place) = find_frames(start)?;
            let before = start.get(..place).unwrap_or_default();
            (!holds_other_file(before)).then_some(format)
        })
    }

    /// Whether a file of a known format or its first frame begins exactly with these bytes.
    pub(super) fn begins(start: &[u8]) -> bool {
        is_flac(start) || Self::by_signature(start).is_some() || find_frames(start).is_some_and(|(_, place)| place == 0)
    }

    /// Whether files of this kind can be read from a stream that only goes forward and whose end is not known, see [`crate::Source::size`]. Of WAV everything but DTS, and of MPEG-TS only the first stream of sound with MPEG audio, AAC in ADTS or AC-3, in builds with `std`. MP4 has to have its description in front of the sound, as files for the web and those in fragments do.
    pub const fn reads_forward(self) -> bool {
        matches!(
            self,
            Self::Wav
                | Self::Wave64
                | Self::Au
                | Self::Flac
                | Self::Mpeg
                | Self::Adts
                | Self::Ac3
                | Self::Eac3
                | Self::Ogg
                | Self::Matroska
                | Self::MpegTs
                | Self::Mp4
                | Self::Flv
        )
    }

    /// By how many samples the times of packets may be wrong without telling that sound is missing, for a packet of that many. Programs that copy packets from a stream into MP4 write how far apart they came, which wavers around the true length and is often rounded to milliseconds.
    pub(crate) fn wavering(self, codec: Codec, packet_len: u64, sample_rate: u32) -> u64 {
        const PART: u64 = 10;
        const ROUNDINGS_PER_SECOND: u64 = 500;
        if self != Self::Mp4 || matches!(codec, Codec::Pcm(_)) {
            return 0;
        }
        let rounding = u64::from(sample_rate) / ROUNDINGS_PER_SECOND;
        rounding.min(packet_len / 2).max(packet_len / PART)
    }

    /// Whether [`crate::media::Track::samples`] is the real length.
    pub(crate) const fn tells_exact_length(self) -> bool {
        !matches!(self, Self::Matroska | Self::Flv | Self::Asf)
    }

    pub const ALL: [Self; 30] = [
        Self::Wav,
        Self::Wave64,
        Self::Aiff,
        Self::Adx,
        Self::Au,
        Self::Gsm,
        Self::Dsf,
        Self::Dsdiff,
        Self::Flac,
        Self::Mpeg,
        Self::Adts,
        Self::Ac3,
        Self::Eac3,
        Self::Sbc,
        Self::TrueHd,
        Self::Dts,
        Self::DtsHd,
        Self::Ogg,
        Self::Mp4,
        Self::Caf,
        Self::Matroska,
        Self::Flv,
        Self::MpegTs,
        Self::MpegPs,
        Self::Avi,
        Self::WavPack,
        Self::Tta,
        Self::Ape,
        Self::Musepack,
        Self::Asf,
    ];

    /// The format of files with this ending of the name, in any case and without the point, see [`Self::extensions`].
    pub fn of_extension(extension: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|format| {
            let known = format.extensions().iter();
            known.copied().any(|known| known.eq_ignore_ascii_case(extension))
        })
    }

    /// Endings of names, in lower case and without the point, that files of nothing but sound usually have. An application chooses by them what is worth opening; the library itself never looks at names.
    pub const fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Wav => &["wav", "wave", "bwf", "rf64"],
            Self::Wave64 => &["w64"],
            Self::Aiff => &["aiff", "aif", "aifc", "afc"],
            Self::Adx => &["adx"],
            Self::Au => &["au", "snd"],
            Self::Gsm => &["gsm"],
            Self::Dsf => &["dsf"],
            Self::Dsdiff => &["dff"],
            Self::Flac => &["flac"],
            Self::Mpeg => &["mp3", "mp2", "mp1", "mpa", "mpga", "mp2a", "m3a"],
            Self::Adts => &["aac", "adts"],
            Self::Ac3 => &["ac3"],
            Self::Eac3 => &["eac3", "ec3"],
            Self::Sbc => &["sbc"],
            Self::TrueHd => &["thd", "mlp", "truehd"],
            Self::Dts => &["dts"],
            Self::DtsHd => &["dtshd"],
            Self::Ogg => &["ogg", "oga", "opus", "spx"],
            Self::Mp4 => &["m4a", "m4b", "m4p", "m4r", "mp4a", "f4a", "f4b"],
            Self::Caf => &["caf"],
            Self::Matroska => &["mka", "weba"],
            Self::Flv | Self::MpegTs | Self::MpegPs | Self::Avi => &[],
            Self::WavPack => &["wv"],
            Self::Tta => &["tta"],
            Self::Ape => &["ape"],
            Self::Musepack => &["mpc", "mp+", "mpp"],
            Self::Asf => &["wma"],
        }
    }

    /// The same for files that usually hold pictures next to the sound.
    pub const fn video_extensions(self) -> &'static [&'static str] {
        match self {
            Self::Ogg => &["ogv", "ogx"],
            Self::Mp4 => &["mp4", "m4v", "mov", "qt", "3gp", "3g2", "f4v", "f4p"],
            Self::Matroska => &["mkv", "webm"],
            Self::Flv => &["flv"],
            Self::MpegTs => &["ts", "m2ts", "mts", "m2t"],
            Self::MpegPs => &["mpg", "mpeg", "vob", "m2p"],
            Self::Avi => &["avi", "divx"],
            Self::Asf => &["wmv", "asf"],
            _ => &[],
        }
    }

    fn by_signature(start: &[u8]) -> Option<Self> {
        if is_mp4(start) {
            return Some(Self::Mp4);
        }
        if is_mpeg_ts(start) {
            return Some(Self::MpegTs);
        }
        if is_mpeg_ps(start) {
            return Some(Self::MpegPs);
        }
        if is_flv(start) {
            return Some(Self::Flv);
        }
        if is_adx(start) {
            return Some(Self::Adx);
        }
        if is_au(start) {
            return Some(Self::Au);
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
            b"DTSH" => start.starts_with(b"DTSHDHDR").then_some(Self::DtsHd),
            b"MAC " | b"MACF" => is_ape(start).then_some(Self::Ape),
            b"MPCK" => start
                .get(4..6)
                .is_some_and(|name| name.iter().all(u8::is_ascii_uppercase))
                .then_some(Self::Musepack),
            // Behind the letters stand a small version and the large one, which is always 7.
            [b'M', b'P', b'+', version] => (version & 0x0f == 7).then_some(Self::Musepack),
            b"\x1a\x45\xdf\xa3" => Some(Self::Matroska),
            // The second one is that of cameras of Samsung.
            b"RIFF" if matches!(form, b"AVI " | b"AVI\x19") => Some(Self::Avi),
            b"RIFF" | b"RIFX" | b"RF64" | b"BW64" => (form == b"WAVE").then_some(Self::Wav),
            // Their first chunk always has this size.
            b"DSD " => start
                .get(4..)?
                .starts_with(&DSF_HEADER_BYTES.to_le_bytes())
                .then_some(Self::Dsf),
            b"FRM8" => start
                .get(FRM8_FORM_OFFSET..)?
                .starts_with(b"DSD ")
                .then_some(Self::Dsdiff),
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
        // Also words, but no text has a small number in front of them. Pictures of the first moment and notes of cameras stand in the others.
        Some(b"wide" | b"free" | b"skip" | b"pnot") => u32::from_be_bytes(*size) < 1 << 24,
        _ => false,
    }
}

/// Whether the bytes in front of the first frame belong to a file of another kind, so that the frames are a part of what it holds.
pub(super) fn holds_other_file(before: &[u8]) -> bool {
    let is_there = |known: &[u8]| before.windows(known.len()).any(|window| window == known);
    STARTS.iter().any(|known| is_there(known))
        || HOLDERS.iter().any(|(known, _)| is_there(known))
        || OTHERS.iter().any(|(known, _)| before.starts_with(known))
}

/// What a file is that has no format of this library, if that is known.
pub(super) fn name_of_other(start: &[u8]) -> Option<&'static str> {
    HOLDERS
        .iter()
        .chain(&OTHERS)
        .find_map(|(known, name)| start.starts_with(known).then_some(*name))
}

#[cfg(feature = "ac3")]
fn find_ac3(start: &[u8]) -> Option<(ContainerFormat, usize)> {
    let place = super::ac3::find_start(start)?;
    let frame = crate::codecs::ac3::header::Group::parse(start.get(place..)?)?;
    let format = if frame.first.is_enhanced {
        ContainerFormat::Eac3
    } else {
        ContainerFormat::Ac3
    };
    Some((format, place))
}

#[cfg(feature = "dts")]
fn find_dts(start: &[u8]) -> Option<usize> {
    use super::dts::{find_start, in_usual_order};
    find_start(start).or_else(|| find_start(&in_usual_order(start)?))
}

#[cfg(not(feature = "dts"))]
const fn find_dts(_start: &[u8]) -> Option<usize> {
    None
}

/// The kind of frames that follow each other without any container, and where the first one is.
fn find_frames(start: &[u8]) -> Option<(ContainerFormat, usize)> {
    if let Some(place) = find_dts(start) {
        return Some((ContainerFormat::Dts, place));
    }
    #[cfg(feature = "truehd")]
    if let Some(place) = super::truehd::find_start(start) {
        return Some((ContainerFormat::TrueHd, place));
    }
    // The surest of the others, because every header has a checksum.
    #[cfg(feature = "sbc")]
    if let Some(place) = super::sbc::find_start(start) {
        return Some((ContainerFormat::Sbc, place));
    }
    #[cfg(feature = "ac3")]
    if let Some(found) = find_ac3(start).or_else(|| find_ac3(&super::ac3::in_usual_order(start)?)) {
        return Some(found);
    }
    #[cfg(feature = "aac")]
    if let Some(place) = super::adts::find_start(start) {
        return Some((ContainerFormat::Adts, place));
    }
    #[cfg(feature = "mp3")]
    if let Some(place) = super::mpeg::find_start(start) {
        return Some((ContainerFormat::Mpeg, place));
    }
    #[cfg(feature = "gsm")]
    if super::gsm::is_start(start) {
        return Some((ContainerFormat::Gsm, 0));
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

#[cfg(feature = "mpegps")]
fn is_mpeg_ps(start: &[u8]) -> bool {
    super::mpeg_ps::is_start(start)
}

/// Whether the first frames are only a part of a program stream whose start is missing.
#[cfg(feature = "mpegps")]
fn has_packs(start: &[u8]) -> bool {
    super::mpeg_ps::has_packs(start)
}

#[cfg(not(feature = "mpegps"))]
const fn has_packs(_start: &[u8]) -> bool {
    false
}

/// Whether the first frames are only a part of an MPEG transport stream whose start is missing.
#[cfg(feature = "mpegts")]
fn has_packets(start: &[u8]) -> bool {
    super::mpeg_ts::has_packets(start)
}

#[cfg(not(feature = "mpegts"))]
const fn has_packets(_start: &[u8]) -> bool {
    false
}

/// A pack, whose next byte tells the version by its upper bits.
#[cfg(not(feature = "mpegps"))]
fn is_mpeg_ps(start: &[u8]) -> bool {
    matches!(start, [0, 0, 1, 0xba, 0x21..=0x2f | 0x40..=0x7f, ..])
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

#[cfg(feature = "au")]
fn is_au(start: &[u8]) -> bool {
    super::au::is_start(start)
}

#[cfg(not(feature = "au"))]
fn is_au(start: &[u8]) -> bool {
    start.starts_with(b".snd\0")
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
            Self::Au => "au",
            Self::Gsm => "gsm",
            Self::Dsf => "dsf",
            Self::Dsdiff => "dff",
            Self::Flac => "flac",
            Self::Mpeg => "mp3",
            Self::Adts => "aac",
            Self::Ac3 => "ac3",
            Self::Eac3 => "eac3",
            Self::Sbc => "sbc",
            Self::TrueHd => "truehd",
            Self::Dts => "dts",
            Self::DtsHd => "dtshd",
            Self::Ogg => "ogg",
            Self::Mp4 => "mp4",
            Self::Caf => "caf",
            Self::Matroska => "matroska",
            Self::Flv => "flv",
            Self::MpegTs => "mpegts",
            Self::MpegPs => "mpegps",
            Self::Avi => "avi",
            Self::WavPack => "wv",
            Self::Tta => "tta",
            Self::Ape => "ape",
            Self::Musepack => "mpc",
            Self::Asf => "asf",
        })
    }
}
