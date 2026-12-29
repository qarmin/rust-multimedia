//! Encodings of text.

use super::data::MAX_TEXT;
use crate::{control::Cancel, error::Result, media::Endian};

pub(super) fn from_latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&byte| char::from(byte)).collect()
}

/// `None` when a character has no place in it.
pub(super) fn to_latin1(text: &str) -> Option<Vec<u8>> {
    text.chars().map(|letter| u8::try_from(letter).ok()).collect()
}

pub(super) fn from_utf16(bytes: &[u8], endian: Endian) -> String {
    let units = bytes.as_chunks().0.iter().map(|&unit| match endian {
        Endian::Little => u16::from_le_bytes(unit),
        Endian::Big => u16::from_be_bytes(unit),
    });
    char::decode_utf16(units)
        .map(|letter| letter.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

/// UTF-8, or Latin-1 when it is none, as old programs write.
pub(super) fn from_utf8_or_latin1(bytes: &[u8]) -> String {
    std::str::from_utf8(bytes).map_or_else(|_| from_latin1(bytes), str::to_owned)
}

/// The part in front of the first zero, which is not looked for in all of a long picture.
pub(super) fn until_zero(bytes: &[u8]) -> &[u8] {
    let bytes = bytes.get(..MAX_TEXT).unwrap_or(bytes);
    bytes.split(|&byte| byte == 0).next().unwrap_or_default()
}

/// Text as GStreamer writes strings of its own configuration, which its Matroska muxer does in tags: in quotes and with a backslash in
/// front of everything but letters, digits and a few signs, bytes outside of ASCII as three octal digits.
pub(super) fn without_gstreamer_escapes(text: &str) -> Option<String> {
    const PLAIN: &[u8] = b"_-+/:.";
    let mut bytes = text.strip_prefix('"')?.strip_suffix('"')?.bytes();
    let mut plain = Vec::with_capacity(bytes.len());
    let mut has_escape = false;
    while let Some(byte) = bytes.next() {
        plain.push(match byte {
            b'\\' => {
                has_escape = true;
                match bytes.next()? {
                    high @ b'0'..=b'3' => {
                        let mut digit = || bytes.next().filter(|digit| (b'0'..=b'7').contains(digit));
                        let (middle, low) = (digit()?, digit()?);
                        (high - b'0') << 6 | (middle - b'0') << 3 | (low - b'0')
                    }
                    escaped => escaped,
                }
            }
            byte if byte.is_ascii_alphanumeric() || PLAIN.contains(&byte) => byte,
            _ => return None,
        });
    }
    has_escape.then(|| String::from_utf8(plain).ok()).flatten()
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Appends to a text.
pub(super) fn to_base64(data: &[u8], text: &mut Vec<u8>, cancel: &Cancel) -> Result<()> {
    text.reserve_exact(data.len().div_ceil(3) * 4);
    for (step, group) in data.chunks(3).enumerate() {
        cancel.check_step(step)?;
        let bits = (0..3).fold(0, |bits, index| {
            bits << 8 | u32::from(group.get(index).copied().unwrap_or(0))
        });
        for index in 0..4 {
            let letter = BASE64.get((bits >> (18 - 6 * index) & 63) as usize).copied();
            text.push(letter.filter(|_| index <= group.len()).unwrap_or(b'='));
        }
    }
    Ok(())
}

/// `None` when the text is something else.
pub(super) fn from_base64(text: &[u8], cancel: &Cancel) -> Result<Option<Vec<u8>>> {
    let mut data = Vec::with_capacity(text.len() / 4 * 3);
    let (mut bits, mut count) = (0_u32, 0);
    for (step, &letter) in text.iter().enumerate() {
        cancel.check_step(step)?;
        if letter.is_ascii_whitespace() {
            continue;
        }
        if letter == b'=' {
            break;
        }
        let value = match letter {
            b'A'..=b'Z' => letter - b'A',
            b'a'..=b'z' => letter - b'a' + 26,
            b'0'..=b'9' => letter - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Ok(None),
        };
        bits = bits << 6 | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            data.push((bits >> count) as u8);
        }
    }
    Ok(Some(data))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_goes_there_and_back() {
        let cancel = Cancel::default();
        for (data, text) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foobar", "Zm9vYmFy"),
        ] {
            let mut coded = Vec::new();
            to_base64(data.as_bytes(), &mut coded, &cancel).unwrap();
            assert_eq!(coded, text.as_bytes());
            assert_eq!(from_base64(text.as_bytes(), &cancel).unwrap().unwrap(), data.as_bytes());
        }
        assert_eq!(from_base64(b"a?", &cancel).unwrap(), None);
    }

    #[test]
    fn strings_of_gstreamer_are_plain_text() {
        let plain = |text| without_gstreamer_escapes(text);
        assert_eq!(
            plain(r#""Za\305\274\303\263\305\202\304\207\ 3/4""#).as_deref(),
            Some("Zażółć 3/4")
        );
        assert_eq!(plain(r#""\"b\"\,\ \\""#).as_deref(), Some(r#""b", \"#));
        for other in [
            r#""Heroes""#,
            r#""two words""#,
            r#""a\""#,
            r#""a\30""#,
            r#""\377""#,
            r"a\ b",
            "\"",
            "",
        ] {
            assert_eq!(plain(other), None, "{other}");
        }
    }
}
