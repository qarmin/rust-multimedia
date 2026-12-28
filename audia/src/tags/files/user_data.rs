//! Tags of MP4 that are boxes of their own beside the list of iTunes: those of old QuickTime and of 3GPP (TS 26.244).

use crate::{
    control::Cancel,
    error::Result,
    media::Endian,
    tags::{
        data::MAX_TEXT,
        mp4::{Atom, ItemList},
        text::{from_utf8_or_latin1, from_utf16, until_zero},
    },
};

/// Names of QuickTime begin with it, and those of iTunes were made after them.
const COPYRIGHT_SIGN: u8 = 0xa9;
const YEAR: [u8; 4] = *b"yrrc";
const DATE: [u8; 4] = *b"\xa9day";
/// Boxes of 3GPP with a text and what iTunes calls the same.
const TEXTS: [([u8; 4], [u8; 4]); 8] = [
    (*b"titl", *b"\xa9nam"),
    (*b"perf", *b"\xa9ART"),
    (*b"albm", *b"\xa9alb"),
    (*b"auth", *b"\xa9wrt"),
    (*b"gnre", *b"\xa9gen"),
    (*b"cprt", *b"cprt"),
    (*b"dscp", *b"\xa9cmt"),
    (*b"coll", *b"\xa9grp"),
];
const VERSION: [u8; 4] = [0; 4];

/// Every text has its length and its language in front of it.
fn quicktime_texts(mut body: &[u8]) -> Option<Vec<String>> {
    let mut texts = Vec::new();
    while let Some((&[l1, l0, _, _], rest)) = body.split_first_chunk() {
        let (text, rest) = rest.split_at_checked(u16::from_be_bytes([l1, l0]).into())?;
        texts.push(from_utf8_or_latin1(until_zero(text)));
        body = rest;
    }
    Some(texts)
}

fn text_of_3gpp(body: &[u8]) -> Option<String> {
    const LANGUAGE_BYTES: usize = 2;
    let text = body.strip_prefix(&VERSION)?.get(LANGUAGE_BYTES..)?;
    if text.len() > MAX_TEXT {
        return None;
    }
    let Some(wide) = text.strip_prefix(&[0xfe, 0xff]) else {
        return Some(from_utf8_or_latin1(until_zero(text)));
    };
    let text = from_utf16(wide, Endian::Big);
    text.split('\0').next().map(str::to_owned)
}

/// Name in the list of iTunes and texts.
fn item_of(atom: &Atom, cancel: &Cancel) -> Result<Option<([u8; 4], Vec<String>)>> {
    let kind = atom.kind;
    let name = TEXTS.iter().find(|(old, _)| *old == kind).map(|&(_, name)| name);
    if name.is_none() && kind != YEAR && kind[0] != COPYRIGHT_SIGN || atom.body.len() > MAX_TEXT {
        return Ok(None);
    }
    let body = atom.body.joined(cancel)?;
    let body = body.bytes();
    let texts = if let Some(name) = name {
        text_of_3gpp(body).map(|text| (name, vec![text]))
    } else if kind == YEAR {
        let year = body.strip_prefix(&VERSION).and_then(|year| year.first_chunk());
        year.map(|year| (DATE, vec![u16::from_be_bytes(*year).to_string()]))
    } else {
        quicktime_texts(body).map(|texts| (kind, texts))
    };
    let is_text = |texts: &[String]| texts.iter().any(|text| !text.is_empty());
    Ok(texts.filter(|(_, texts)| is_text(texts)))
}

pub(super) fn read_old_items(user_data: &[Atom], cancel: &Cancel) -> Result<Option<ItemList>> {
    let mut items = None::<ItemList>;
    for atom in user_data {
        if let Some((name, texts)) = item_of(atom, cancel)? {
            items.get_or_insert_default().push_texts(name, texts);
        }
    }
    Ok(items)
}

/// Those that were read are in the list of iTunes now.
pub(super) fn forget_old_items(user_data: &mut Vec<Atom>, cancel: &Cancel) -> Result<()> {
    let count = user_data.len();
    let mut kept = Vec::with_capacity(count);
    for atom in user_data.drain(..) {
        if item_of(&atom, cancel)?.is_none() {
            kept.push(atom);
        }
    }
    *user_data = kept;
    Ok(())
}
