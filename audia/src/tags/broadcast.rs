//! What recorders write into WAV beside tags: the chunk `bext` of Broadcast Wave and the chunk `iXML`. They tell where a recording comes from, so only a change that names one of their own fields changes them.

use std::{fmt::Write, ops::Range};

use super::{
    Field, Picture, TagFormat, TagKey,
    data::{MAX_TEXT, Shared},
    ixml,
    store::TagStore,
    text::{from_utf8_or_latin1, until_zero},
};
use crate::{control::Cancel, error::Result, media::Endian};

const TIME_REFERENCE: &str = "TIME_REFERENCE";
const CODING_HISTORY: &str = "CODING_HISTORY";
/// Of the time in samples, and of the history behind all fields of fixed sizes.
const TIME_PLACE: usize = 338;
const HISTORY_PLACE: usize = 602;

#[derive(Debug, Clone, Copy)]
pub(super) enum NotesKind {
    Broadcast(Endian),
    Ixml,
}

impl NotesKind {
    const BROADCAST: [u8; 4] = *b"bext";
    const IXML: [u8; 4] = *b"iXML";
    pub(super) const IDS: [[u8; 4]; 2] = [Self::BROADCAST, Self::IXML];

    pub(super) fn of(id: [u8; 4], endian: Endian) -> Option<Self> {
        match id {
            Self::BROADCAST => Some(Self::Broadcast(endian)),
            Self::IXML => Some(Self::Ixml),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct RecorderNotes {
    pub(super) kind: NotesKind,
    pub(super) body: Shared,
}

fn field(name: &str, value: &str) -> Option<Field> {
    let value = value.trim();
    (!value.is_empty()).then(|| Field {
        key: TagKey::Custom(name.to_owned()),
        name: name.to_owned(),
        value: value.to_owned(),
    })
}

/// Goes through fields of fixed sizes. Some programs write a shorter chunk, whose missing fields are empty.
struct Fixed<'a> {
    rest: &'a [u8],
    endian: Endian,
}

impl<'a> Fixed<'a> {
    fn take(&mut self, len: usize) -> &'a [u8] {
        let (taken, rest) = self.rest.split_at(len.min(self.rest.len()));
        self.rest = rest;
        taken
    }

    fn text(&mut self, name: &str, len: usize) -> Option<Field> {
        field(name, &from_utf8_or_latin1(until_zero(self.take(len))))
    }

    fn number<const N: usize>(&mut self) -> Option<u64> {
        let bytes: &[u8; N] = self.take(N).first_chunk()?;
        let join = |number: u64, &byte: &u8| number << 8 | u64::from(byte);
        Some(match self.endian {
            Endian::Little => bytes.iter().rev().fold(0, join),
            Endian::Big => bytes.iter().fold(0, join),
        })
    }

    /// Hundredths, with a value of its own for what was not measured.
    fn level(&mut self, name: &str, unit: &str) -> Option<Field> {
        const NOT_MEASURED: i16 = i16::MAX;
        let level = (self.number::<2>()? as u16).cast_signed();
        (level != NOT_MEASURED)
            .then(|| field(name, &format!("{:.2} {unit}", f32::from(level) / 100.0)))
            .flatten()
    }
}

/// The fields of EBU Tech 3285.
fn broadcast_fields(body: &[u8], endian: Endian) -> Vec<Field> {
    const UMID_BYTES: usize = 64;
    const RESERVED_BYTES: usize = 180;
    const FIRST_WITH_UMID: u64 = 1;
    const FIRST_WITH_LEVELS: u64 = 2;
    let mut fixed = Fixed { rest: body, endian };
    let mut fields = vec![
        fixed.text("DESCRIPTION", 256),
        fixed.text("ORIGINATOR", 32),
        fixed.text("ORIGINATOR_REFERENCE", 32),
        fixed.text("ORIGINATION_DATE", 10),
        fixed.text("ORIGINATION_TIME", 8),
    ];
    // The lower half stands first, whatever the order of the bytes.
    if let (Some(low), Some(high)) = (fixed.number::<4>(), fixed.number::<4>()) {
        fields.push(field(TIME_REFERENCE, &(high << 32 | low).to_string()));
    }
    let version = fixed.number::<2>().unwrap_or(0);
    let umid = fixed.take(UMID_BYTES);
    if version >= FIRST_WITH_UMID && umid.iter().any(|&byte| byte != 0) {
        let mut number = String::new();
        for byte in umid {
            let _ = write!(number, "{byte:02X}");
        }
        fields.push(field("UMID", &number));
    }
    let levels = [
        fixed.level("LOUDNESS_VALUE", "LUFS"),
        fixed.level("LOUDNESS_RANGE", "LU"),
        fixed.level("MAX_TRUE_PEAK_LEVEL", "dBTP"),
        fixed.level("MAX_MOMENTARY_LOUDNESS", "LUFS"),
        fixed.level("MAX_SHORT_TERM_LOUDNESS", "LUFS"),
    ];
    if version >= FIRST_WITH_LEVELS {
        fields.extend(levels);
    }
    fixed.take(RESERVED_BYTES);
    fields.push(fixed.text(CODING_HISTORY, MAX_TEXT));
    fields.into_iter().flatten().collect()
}

/// Place and length of a field with text, `None` for one that is not there or not text.
fn text_place(name: &TagKey) -> Option<Range<usize>> {
    const TEXTS: [(&str, Range<usize>); 5] = [
        ("DESCRIPTION", 0..256),
        ("ORIGINATOR", 256..288),
        ("ORIGINATOR_REFERENCE", 288..320),
        ("ORIGINATION_DATE", 320..330),
        ("ORIGINATION_TIME", 330..338),
    ];
    let (_, place) = TEXTS.into_iter().find(|(known, _)| is_called(name, known))?;
    Some(place)
}

fn is_called(key: &TagKey, name: &str) -> bool {
    matches!(key, TagKey::Custom(custom) if custom.eq_ignore_ascii_case(name))
}

/// The chunk with another value for a field, an empty one to remove it. `None` when it cannot hold that.
fn changed_broadcast(body: &[u8], endian: Endian, key: &TagKey, value: &str) -> Option<Vec<u8>> {
    let mut new = body.to_vec();
    // Some programs write a shorter chunk.
    new.resize(new.len().max(HISTORY_PLACE), 0);
    if let Some(place) = text_place(key) {
        let field = new.get_mut(place)?;
        field.fill(0);
        field.get_mut(..value.len())?.copy_from_slice(value.as_bytes());
    } else if is_called(key, TIME_REFERENCE) {
        let samples: u64 = if value.is_empty() {
            0
        } else {
            value.trim().parse().ok()?
        };
        let halves = [samples as u32, (samples >> 32) as u32];
        let halves = match endian {
            Endian::Little => halves.map(u32::to_le_bytes),
            Endian::Big => halves.map(u32::to_be_bytes),
        };
        new.get_mut(TIME_PLACE..)?
            .first_chunk_mut::<8>()?
            .copy_from_slice(halves.as_flattened());
    } else if is_called(key, CODING_HISTORY) {
        const LINE_END: &str = "\r\n";
        new.truncate(HISTORY_PLACE);
        if !value.is_empty() {
            new.extend(value.trim_end().bytes());
            new.extend(LINE_END.bytes());
        }
    } else {
        return None;
    }
    Some(new)
}

impl RecorderNotes {
    /// The body of a new chunk: version 0 of `bext`, which has neither `UMID` nor levels, or nothing but the root of `iXML`.
    pub(super) fn empty(kind: NotesKind) -> Self {
        let body = match kind {
            NotesKind::Broadcast(_) => vec![0; HISTORY_PLACE],
            NotesKind::Ixml => ixml::EMPTY.as_bytes().to_vec(),
        };
        Self {
            kind,
            body: body.into(),
        }
    }

    /// The text of `iXML` that may be changed: programs that write another encoding tell it at the start.
    fn xml(&self) -> Option<&str> {
        let body = self.body.bytes();
        let is_short = body.len() <= MAX_TEXT;
        str::from_utf8(until_zero(body)).ok().filter(|_| is_short)
    }

    fn change_broadcast(&mut self, endian: Endian, key: &TagKey, value: &str) {
        let body = self.body.bytes();
        if body.len() <= MAX_TEXT
            && let Some(new) = changed_broadcast(body, endian, key, value)
        {
            self.body = new.into();
        }
    }
}

impl TagStore for RecorderNotes {
    fn format(&self) -> TagFormat {
        TagFormat::Broadcast
    }

    fn fields(&self, cancel: &Cancel) -> Result<Vec<Field>> {
        let body = self.body.bytes();
        if body.len() > MAX_TEXT {
            return Ok(Vec::new());
        }
        match self.kind {
            NotesKind::Broadcast(endian) => Ok(broadcast_fields(body, endian)),
            NotesKind::Ixml => ixml::fields(&from_utf8_or_latin1(until_zero(body)), cancel),
        }
    }

    fn pictures(&self, _cancel: &Cancel) -> Result<Vec<Picture>> {
        Ok(Vec::new())
    }

    fn remove(&mut self, key: &TagKey, cancel: &Cancel) -> Result<()> {
        match self.kind {
            NotesKind::Broadcast(endian) => self.change_broadcast(endian, key, ""),
            NotesKind::Ixml => {
                let new = match self.xml() {
                    Some(xml) => ixml::without(xml, key, cancel)?,
                    None => None,
                };
                if let Some(new) = new {
                    self.body = new.into_bytes().into();
                }
            }
        }
        Ok(())
    }

    fn add(&mut self, key: &TagKey, values: &[String]) {
        let value = values.join("; ");
        match self.kind {
            NotesKind::Broadcast(endian) => self.change_broadcast(endian, key, &value),
            NotesKind::Ixml => {
                // `remove` was called before, which would have been stopped.
                let new = self.xml().map(|xml| ixml::with(xml, key, &value, &Cancel::default()));
                if let Some(Ok(Some(new))) = new {
                    self.body = new.into_bytes().into();
                }
            }
        }
    }

    fn set_pictures(&mut self, _pictures: &[Picture], _cancel: &Cancel) -> Result<()> {
        Ok(())
    }

    /// Editors need them to put a recording in its place, so only fields that are named are taken away.
    fn clear(&mut self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(fields: &[Field]) -> Vec<(&str, &str)> {
        fields
            .iter()
            .map(|field| (field.name.as_str(), field.value.as_str()))
            .collect()
    }

    #[test]
    fn fields_of_broadcast_wave_have_fixed_places() {
        let mut body = vec![0; 602];
        body[..6].copy_from_slice(b"A door");
        body[256..266].copy_from_slice(b"Recorder 7");
        body[320..338].copy_from_slice(b"2020-05-0607:08:09");
        body[338..342].copy_from_slice(&172_800_000_u32.to_le_bytes());
        body[342..346].copy_from_slice(&1_u32.to_le_bytes());
        body[346] = 2;
        body[412..414].copy_from_slice(&(-2305_i16).to_le_bytes());
        body[414..416].copy_from_slice(&i16::MAX.to_le_bytes());
        body.extend(b"A=PCM\r\n");
        let fields = broadcast_fields(&body, Endian::Little);
        let found = values(&fields);
        assert_eq!(
            found[..6],
            [
                ("DESCRIPTION", "A door"),
                ("ORIGINATOR", "Recorder 7"),
                ("ORIGINATION_DATE", "2020-05-06"),
                ("ORIGINATION_TIME", "07:08:09"),
                ("TIME_REFERENCE", "4467767296"),
                ("LOUDNESS_VALUE", "-23.05 LUFS"),
            ]
        );
        assert!(!found.iter().any(|(name, _)| *name == "LOUDNESS_RANGE"));
        assert_eq!(found.last(), Some(&("CODING_HISTORY", "A=PCM")));
        for len in 0..body.len() {
            broadcast_fields(&body[..len], Endian::Big);
        }
    }

    #[test]
    fn fields_of_broadcast_wave_are_changed() {
        let custom = |name: &str| TagKey::Custom(name.to_owned());
        for endian in [Endian::Little, Endian::Big] {
            let mut body = Vec::new();
            for (name, value) in [
                ("description", "Another door"),
                ("ORIGINATION_DATE", "2021-01-02"),
                (TIME_REFERENCE, "4467767296"),
                (CODING_HISTORY, "A=PCM"),
            ] {
                body = changed_broadcast(&body, endian, &custom(name), value).unwrap();
            }
            let fields = broadcast_fields(&body, endian);
            let expected = [
                ("DESCRIPTION", "Another door"),
                ("ORIGINATION_DATE", "2021-01-02"),
                (TIME_REFERENCE, "4467767296"),
                (CODING_HISTORY, "A=PCM"),
            ];
            assert_eq!(values(&fields), expected);
            let less = changed_broadcast(&body, endian, &custom(CODING_HISTORY), "").unwrap();
            assert_eq!(less.len(), HISTORY_PLACE);
            assert!(changed_broadcast(&body, endian, &custom("ORIGINATION_TIME"), "much too long").is_none());
            assert!(changed_broadcast(&body, endian, &custom("UMID"), "00").is_none());
            assert!(changed_broadcast(&body, endian, &TagKey::Title, "a title").is_none());
        }
    }
}
