//! Tags of the whole file in the list that iTunes began and every player reads.

use super::{full_box, put32, write_box};
use crate::encoders::common::{Error, Result};

/// The names that Matroska has for them.
const KINDS: [(&str, [u8; 4]); 10] = [
    ("TITLE", *b"\xA9nam"),
    ("ARTIST", *b"\xA9ART"),
    ("COMPOSER", *b"\xA9wrt"),
    ("GENRE", *b"\xA9gen"),
    ("DATE", *b"\xA9day"),
    ("DATE_RELEASED", *b"\xA9day"),
    ("COMMENT", *b"\xA9cmt"),
    ("DESCRIPTION", *b"desc"),
    ("SYNOPSIS", *b"ldes"),
    ("COPYRIGHT", *b"cprt"),
];

fn kind_of(name: &str) -> Option<[u8; 4]> {
    let known = KINDS.iter().find(|(known, _)| name.eq_ignore_ascii_case(known));
    known.map(|&(_, kind)| kind)
}

/// The box for the end of `moov`, empty without tags. Fails for a name that MP4 has no place for.
pub(crate) fn user_data(tags: &[(String, String)]) -> Result<Vec<u8>> {
    const IS_UTF8: u32 = 1;
    const ANY_LANGUAGE: u32 = 0;
    let mut items = Vec::new();
    for (name, value) in tags {
        let kind = kind_of(name).ok_or_else(|| Error::Unsupported(format!("the tag {name} in MP4")))?;
        write_box(&mut items, kind, |out| {
            write_box(out, *b"data", |out| {
                put32(out, &[IS_UTF8, ANY_LANGUAGE]);
                out.extend_from_slice(value.as_bytes());
            });
        });
    }
    let mut out = Vec::new();
    if items.is_empty() {
        return Ok(out);
    }
    write_box(&mut out, *b"udta", |out| {
        full_box(out, *b"meta", 0, |out| {
            full_box(out, *b"hdlr", 0, |out| {
                put32(out, &[0]);
                out.extend_from_slice(b"mdirappl");
                out.extend_from_slice(&[0; 9]);
            });
            write_box(out, *b"ilst", |out| out.extend_from_slice(&items));
        });
    });
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_has_its_box() {
        let tag = |name: &str| (name.to_owned(), "hi".to_owned());
        let out = user_data(&[tag("title")]).unwrap();
        assert_eq!(out[..4], (out.len() as u32).to_be_bytes());
        assert!(out.ends_with(b"\0\0\0\x22ilst\0\0\0\x1A\xA9nam\0\0\0\x12data\0\0\0\x01\0\0\0\0hi"));
        user_data(&[tag("ENCODER_SETTINGS")]).unwrap_err();
        assert!(user_data(&[]).unwrap().is_empty());
    }
}
