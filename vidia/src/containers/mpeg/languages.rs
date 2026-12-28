//! Languages in the tables of transport streams.

use super::ts::{CHECKSUM, PID_MASK, SECTION_HEAD};
use crate::containers::convert::Language;

/// ISO/IEC 13818-1, section 2.6.18: codes of three letters, each with a byte about the kind of sound.
const LANGUAGE_DESCRIPTOR: u8 = 0x0A;

/// The first language that the table of the streams of a program gives for one of them.
pub(super) fn language_of(section: &[u8], wanted: u16) -> Option<Language> {
    let length = |high: u8, low: u8| usize::from(high & 0xF) << 8 | usize::from(low);
    let entries = section.get(SECTION_HEAD..section.len().saturating_sub(CHECKSUM))?;
    let [_, _, high, low, rest @ ..] = entries else {
        return None;
    };
    let mut rest = rest.get(length(*high, *low)..)?;
    while let [_, pid_high, pid_low, high, low, body @ ..] = rest {
        let (descriptors, next) = body.split_at_checked(length(*high, *low)).unwrap_or((body, &[]));
        if u16::from_be_bytes([*pid_high, *pid_low]) & PID_MASK == wanted {
            return described(descriptors);
        }
        rest = next;
    }
    None
}

fn described(mut descriptors: &[u8]) -> Option<Language> {
    while let [tag, length, rest @ ..] = descriptors {
        let (body, next) = rest.split_at_checked(usize::from(*length)).unwrap_or((rest, &[]));
        if *tag == LANGUAGE_DESCRIPTOR {
            // some stations write capital letters
            return Language::new(&body.first_chunk::<3>()?.map(|letter| letter.to_ascii_lowercase()));
        }
        descriptors = next;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_stream_has_its_language() {
        let mut section = vec![2, 0xB0, 0, 0, 1, 0xC1, 0, 0, 0xE1, 0, 0xF0, 2, 0x0E, 0];
        section.extend([0x1B, 0xE1, 0, 0xF0, 0]);
        section.extend([0x0F, 0xE1, 1, 0xF0, 8, 0x52, 0, 0x0A, 4, b'P', b'O', b'L', 0]);
        section.extend([0x0F, 0xE1, 2, 0xF0, 6, 0x0A, 4, b'd', b'e', b'u', 0]);
        section.extend([0x0F, 0xE1, 3, 0xF0, 6, 0x0A, 4, 0, 0, 0, 0]);
        // too long for the table
        section.extend([0x0F, 0xE1, 4, 0xF0, 9, 0x0A, 4, b'e']);
        section.extend([0; CHECKSUM]);
        assert_eq!(language_of(&section, 0x100), None);
        assert_eq!(language_of(&section, 0x101), Language::new(b"pol"));
        assert_eq!(language_of(&section, 0x102), Language::new(b"deu"));
        for pid in 0x103..0x106 {
            assert_eq!(language_of(&section, pid), None);
        }
        assert_eq!(language_of(&section[..9], 0x101), None);
    }
}
