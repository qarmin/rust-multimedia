//! The tables of MPEG-TS: which programs and streams there are, and what their descriptors tell.

use alloc::vec::Vec;

use super::Codec;

/// The body of the first descriptor of a kind.
fn descriptor_in(mut descriptors: &[u8], wanted: u8) -> Option<&[u8]> {
    while let [tag, len, others @ ..] = descriptors {
        let (body, behind) = others.split_at_checked(usize::from(*len)).unwrap_or((others, &[]));
        if *tag == wanted {
            return Some(body);
        }
        descriptors = behind;
    }
    None
}

/// What the descriptor of DVB for Opus tells: up to 8 channels in the usual order, or something else.
fn opus_channels(descriptors: &[u8]) -> u8 {
    const EXTENSION: u8 = 0x7f;
    const OPUS: u8 = 0x80;
    const STEREO: u8 = 2;
    match descriptor_in(descriptors, EXTENSION) {
        Some([OPUS, channels, ..]) => *channels,
        _ => STEREO,
    }
}

const REGISTRATION: u8 = 0x05;

/// Whether there are no descriptors but such that streams of every kind have.
fn tells_nothing(mut descriptors: &[u8]) -> bool {
    const LANGUAGE: u8 = 0x0a;
    const NUMBER: u8 = 0x52;
    while let [LANGUAGE | NUMBER, len, others @ ..] = descriptors {
        descriptors = others.get(usize::from(*len)..).unwrap_or_default();
    }
    descriptors.is_empty()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Known(Codec),
    Other(&'static str),
    /// Private data without a descriptor that explains them, until the first unit is there.
    Private,
}

impl Kind {
    fn of(entry: &Entry<'_>) -> Option<Self> {
        // In broadcasts these numbers have other meanings, 0x80 is that of pictures.
        let of_blu_ray = match entry.kind {
            0x80 => Some(Codec::BluRayPcm),
            // The second one is a commentary, as is the next.
            0x84 | 0xa1 => Some(Codec::Ac3),
            0xa2 => Some(Codec::Dts),
            _ => None,
        };
        if let Some(codec) = of_blu_ray.filter(|_| entry.is_of_blu_ray) {
            return Some(Self::Known(codec));
        }
        Self::new(entry.kind, entry.descriptors)
    }

    /// `descriptors` tell what private data are.
    fn new(stream_type: u8, descriptors: &[u8]) -> Option<Self> {
        const AC3: u8 = 0x6a;
        const EAC3: u8 = 0x7a;
        const DTS: u8 = 0x7b;
        const OPUS: &[u8] = b"Opus";
        const AC3_NAMES: [&[u8]; 2] = [b"AC-3", b"EAC3"];
        /// PCM of SMPTE ST 302.
        const STUDIO_NAME: &[u8] = b"BSSD";
        /// Behind it stands a number of the kind of frames.
        const DTS_NAME: &[u8] = b"DTS";
        let name = descriptor_in(descriptors, REGISTRATION).unwrap_or_default();
        let has = |wanted: u8| descriptor_in(descriptors, wanted).is_some();
        Some(match stream_type {
            0x03 | 0x04 => Self::Known(Codec::Mpeg),
            0x0f => Self::Known(Codec::Adts),
            0x11 => Self::Known(Codec::Latm),
            0x81 | 0x87 => Self::Known(Codec::Ac3),
            0x82 | 0x85 | 0x86 | 0x88 => Self::Known(Codec::Dts),
            0x83 => Self::Other("TrueHD"),
            0x06 if has(AC3) || has(EAC3) || AC3_NAMES.iter().any(|known| name.starts_with(known)) => {
                Self::Known(Codec::Ac3)
            }
            0x06 if has(DTS) || name.starts_with(DTS_NAME) => Self::Known(Codec::Dts),
            0x06 if name.starts_with(OPUS) => Self::Known(Codec::Opus(opus_channels(descriptors))),
            0x06 if name.starts_with(STUDIO_NAME) => Self::Known(Codec::StudioPcm),
            0x06 if tells_nothing(descriptors) => Self::Private,
            _ => return None,
        })
    }

    /// The highest one is played.
    const fn rank(self) -> u8 {
        match self {
            Self::Private => 0,
            Self::Other(_) => 1,
            // The first is never decoded, the second may hold coded sound that nobody decodes.
            Self::Known(Codec::Dts | Codec::StudioPcm) => 2,
            Self::Known(_) => 3,
        }
    }
}

/// For each program the packets that hold the table of its streams.
pub(super) fn programs_of(section: &[u8]) -> Vec<u16> {
    let (programs, _) = section.get(5..).unwrap_or_default().as_chunks::<4>();
    let programs = programs.iter().filter(|program| program[..2] != [0, 0]);
    programs
        .map(|program| u16::from_be_bytes([program[2] & 0x1f, program[3]]))
        .collect()
}

struct Entry<'a> {
    kind: u8,
    pid: u16,
    descriptors: &'a [u8],
    /// The program names itself like those of Blu-ray and cameras.
    is_of_blu_ray: bool,
}

/// The streams of a program, as far as the table goes.
fn entries(section: &[u8]) -> impl Iterator<Item = Entry<'_>> {
    const BLU_RAY: &[u8] = b"HDMV";
    let len_at = |place: usize| {
        let &[high, low] = section.get(place..)?.first_chunk::<2>()?;
        Some(usize::from(u16::from_be_bytes([high & 0x0f, low])))
    };
    let about_program = len_at(7).and_then(|len| section.get(9..9 + len)).unwrap_or_default();
    let is_of_blu_ray = descriptor_in(about_program, REGISTRATION).is_some_and(|name| name.starts_with(BLU_RAY));
    let mut rest = len_at(7).and_then(|len| section.get(9 + len..)).unwrap_or_default();
    core::iter::from_fn(move || {
        let (&[kind, high, low, len_high, len_low], others) = rest.split_first_chunk::<5>()?;
        let len = usize::from(u16::from_be_bytes([len_high & 0x0f, len_low]));
        rest = others.get(len..).unwrap_or_default();
        Some(Entry {
            kind,
            pid: u16::from_be_bytes([high & 0x1f, low]),
            descriptors: others.get(..len).unwrap_or(others),
            is_of_blu_ray,
        })
    })
}

/// The first stream of sound of a program that can be played, or else one that can at least be read.
pub(super) fn sound_of(section: &[u8]) -> Option<(u16, Kind)> {
    let mut found: Option<(u16, Kind)> = None;
    for entry in entries(section) {
        let Some(kind) = Kind::of(&entry) else {
            continue;
        };
        if found.is_none_or(|(_, best)| best.rank() < kind.rank()) {
            found = Some((entry.pid, kind));
        }
    }
    found
}

/// The other streams of sound of a program that can be read.
pub(super) fn others_beside(section: &[u8], first: u16) -> Vec<(u16, Kind)> {
    /// No program needs more, and every one costs memory.
    const MOST: usize = 31;
    let mut found = Vec::<(u16, Kind)>::new();
    for entry in entries(section) {
        let is_new = entry.pid != first && found.iter().all(|(pid, _)| *pid != entry.pid);
        if let Some(kind @ Kind::Known(_)) = Kind::of(&entry)
            && is_new
            && found.len() < MOST
        {
            found.push((entry.pid, kind));
        }
    }
    found
}

/// Whether a program has more than one stream.
pub(super) fn has_others(section: &[u8]) -> bool {
    entries(section).nth(1).is_some()
}

/// The language of a stream, three letters of ISO 639-2, also when several are told for its channels.
pub(super) fn language_of(section: &[u8], pid: u16) -> Option<[u8; 3]> {
    const LANGUAGE: u8 = 0x0a;
    let descriptors = entries(section).find(|entry| entry.pid == pid)?.descriptors;
    let language = *descriptor_in(descriptors, LANGUAGE)?.first_chunk::<3>()?;
    language.iter().all(u8::is_ascii_alphabetic).then_some(language)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sound_that_can_be_decoded_goes_first() {
        let dts = [0x86, 0xe1, 0, 0xf0, 0];
        let ac3 = [0x81, 0xe1, 1, 0xf0, 0];
        let section = [&[0, 1, 0xc1, 0, 0, 0xe1, 0, 0xf0, 0][..], &dts, &ac3].concat();
        assert_eq!(sound_of(&section), Some((0x101, Kind::Known(Codec::Ac3))));
        assert_eq!(others_beside(&section, 0x101), [(0x100, Kind::Known(Codec::Dts))]);
        let without = &section[..section.len() - ac3.len()];
        assert_eq!(sound_of(without), Some((0x100, Kind::Known(Codec::Dts))));
    }

    #[test]
    fn descriptors_explain_private_data() {
        const PRIVATE: u8 = 0x06;
        let kind = |descriptors: &[u8]| Kind::new(PRIVATE, descriptors);
        assert_eq!(kind(b"\x05\x04DTS1"), Some(Kind::Known(Codec::Dts)));
        assert_eq!(kind(b"\x0a\x04eng\0\x05\x04AC-3"), Some(Kind::Known(Codec::Ac3)));
        assert_eq!(kind(b"\x0a\x04eng\0\x52\x01\x02"), Some(Kind::Private));
        assert_eq!(kind(b"\x0a\xff"), Some(Kind::Private));
        assert_eq!(kind(b"\x05\x04BSSD"), Some(Kind::Known(Codec::StudioPcm)));
        // Subtitles.
        assert_eq!(kind(b"\x0a\x04eng\0\x59\x00"), None);
        assert_eq!(kind(b"\x05\x04KLVA"), None);
    }

    #[test]
    fn some_numbers_only_mean_sound_on_blu_ray() {
        let sound = |name: &[u8; 4], kind: u8| {
            let program = [&[0, 1, 0xc1, 0, 0, 0xe1, 0, 0xf0, 6, 5, 4][..], name].concat();
            sound_of(&[&program[..], &[kind, 0xf1, 0, 0xf0, 0]].concat())
        };
        for (kind, codec) in [
            (0x80, Codec::BluRayPcm),
            (0x84, Codec::Ac3),
            (0xa1, Codec::Ac3),
            (0xa2, Codec::Dts),
        ] {
            assert_eq!(sound(b"HDMV", kind), Some((0x1100, Kind::Known(codec))));
            assert_eq!(sound(b"GA94", kind), None);
        }
    }

    #[test]
    fn descriptors_tell_the_language() {
        let section = [
            0, 1, 0xc1, 0, 0, 0xe1, 0, 0xf0, 0, 0x1b, 0xe1, 0, 0xf0, 0, 0x0f, 0xe1, 1, 0xf0, 6, 0x0a, 4, b'p', b'o',
            b'l', 0,
        ];
        assert_eq!(sound_of(&section), Some((0x101, Kind::Known(Codec::Adts))));
        assert_eq!(language_of(&section, 0x101), Some(*b"pol"));
        assert_eq!(language_of(&section, 0x100), None);
        assert!(has_others(&section));
        assert!(others_beside(&section, 0x101).is_empty());
        let others = others_beside(&section, 0x100);
        assert_eq!(others, [(0x101, Kind::Known(Codec::Adts))]);
        for len in 0..section.len() {
            sound_of(&section[..len]);
            assert_eq!(language_of(&section[..len], 0x100), None);
        }
    }
}
