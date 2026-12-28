//! The forms of Enhanced RTMP in which a tag holds several tracks, or additions in front of a packet.

use alloc::collections::BTreeMap;
use core::ops::Range;

use super::{
    Role,
    extended::{NewCodec, role_of},
};
use crate::{error::Result, input::Input};

/// Kinds of packets, the second half of the first byte.
const SEVERAL_TRACKS: u8 = 5;
const ADDITION: u8 = 7;
/// How the tracks are written, the first half of the next byte.
const ONE_TRACK: u8 = 0;
const SAME_CODEC: u8 = 1;
const OWN_CODECS: u8 = 2;

/// In how many tags or parts of them every track was seen.
pub(super) type Seen = BTreeMap<u8, u32>;

/// What a tag holds of one track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Body {
    pub(super) track: u8,
    pub(super) role: Role,
    /// Bytes of the tag in front of it, without those of the header of the tag.
    pub(super) start: u32,
    pub(super) bytes: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Found {
    Body(NewCodec, Body),
    /// Only other tracks.
    Others,
    /// The tag ends too early or has a form that is not known.
    Nothing,
}

/// Whether a tag of the newer form has more in front of a packet than the name of its codec.
pub(super) const fn has_long_header(first: u8) -> bool {
    matches!(first & 0xf, SEVERAL_TRACKS | ADDITION)
}

struct Fields {
    start: u64,
    rest: Range<u64>,
}

impl Fields {
    fn take<const N: usize>(&mut self, input: &mut Input<'_>) -> Result<Option<[u8; N]>> {
        let left = self.rest.end.saturating_sub(self.rest.start);
        if left < N as u64 {
            return Ok(None);
        }
        let found = input.up_to(self.rest.start, N)?.first_chunk().copied();
        self.rest.start += N as u64;
        Ok(found)
    }

    /// Everything up to the end, or so many bytes, `None` when there are fewer.
    fn body(&self, bytes: Option<u32>, (track, role): (u8, Role)) -> Option<Body> {
        let left = u32::try_from(self.rest.end.checked_sub(self.rest.start)?).ok()?;
        let bytes = bytes.unwrap_or(left);
        (bytes <= left).then_some(Body {
            track,
            role,
            start: (self.rest.start - self.start) as u32,
            bytes,
        })
    }
}

/// Looks for a track in the body of a tag, or for its first one, and counts all of them.
pub(super) fn find(input: &mut Input<'_>, tag: Range<u64>, wanted: Option<u8>, seen: &mut Seen) -> Result<Found> {
    let found = search(input, tag, wanted, seen)?;
    Ok(found.unwrap_or(Found::Nothing))
}

fn search(input: &mut Input<'_>, tag: Range<u64>, wanted: Option<u8>, seen: &mut Seen) -> Result<Option<Found>> {
    let is_wanted = |track: u8| wanted.is_none_or(|wanted| wanted == track);
    let mut count = |track: u8| *seen.entry(track).or_default() += 1;
    let mut fields = Fields {
        start: tag.start,
        rest: tag,
    };
    let Some([first]) = fields.take(input)? else {
        return Ok(None);
    };
    let mut kind = first & 0xf;
    while kind == ADDITION {
        let Some(next) = skip_addition(input, &mut fields)? else {
            return Ok(None);
        };
        kind = next;
    }
    let mut form = None;
    if kind == SEVERAL_TRACKS {
        let Some([both]) = fields.take(input)? else {
            return Ok(None);
        };
        (form, kind) = (Some(both >> 4), both & 0xf);
    }
    let Some(role) = role_of(kind) else {
        return Ok(None);
    };
    let codec = if form == Some(OWN_CODECS) {
        None
    } else {
        let Some(name) = fields.take(input)? else {
            return Ok(None);
        };
        Some(NewCodec::of(name))
    };
    match (form, codec) {
        (None, Some(codec)) => {
            count(0);
            let body = fields.body(None, (0, role));
            return Ok(body.map(|body| {
                if is_wanted(0) {
                    Found::Body(codec, body)
                } else {
                    Found::Others
                }
            }));
        }
        (Some(ONE_TRACK), Some(codec)) => {
            let Some([track]) = fields.take(input)? else {
                return Ok(None);
            };
            count(track);
            let body = fields.body(None, (track, role));
            return Ok(body.map(|body| {
                if is_wanted(track) {
                    Found::Body(codec, body)
                } else {
                    Found::Others
                }
            }));
        }
        (Some(SAME_CODEC | OWN_CODECS), _) => {}
        _ => return Ok(None),
    }
    if fields.rest.is_empty() {
        return Ok(None);
    }
    let mut found = None;
    while !fields.rest.is_empty() {
        let codec = if let Some(codec) = codec {
            codec
        } else {
            let Some(name) = fields.take(input)? else {
                return Ok(found);
            };
            NewCodec::of(name)
        };
        let Some([track, s2, s1, s0]) = fields.take(input)? else {
            return Ok(found);
        };
        let bytes = u32::from_be_bytes([0, s2, s1, s0]);
        let Some(body) = fields.body(Some(bytes), (track, role)) else {
            return Ok(found);
        };
        count(track);
        if found.is_none() && is_wanted(track) {
            found = Some(Found::Body(codec, body));
        }
        fields.rest.start += u64::from(bytes);
    }
    Ok(Some(found.unwrap_or(Found::Others)))
}

/// Returns the kind of what follows, such as a packet behind a more exact time.
fn skip_addition(input: &mut Input<'_>, fields: &mut Fields) -> Result<Option<u8>> {
    /// Stands for a longer number that follows.
    const LONG: u8 = u8::MAX;
    let Some([short]) = fields.take(input)? else {
        return Ok(None);
    };
    let bytes = if short == LONG {
        let Some(long) = fields.take(input)? else {
            return Ok(None);
        };
        u64::from(u16::from_be_bytes(long)) + 1
    } else {
        u64::from(short) + 1
    };
    fields.rest.start = fields.rest.start.saturating_add(bytes);
    let next = fields.take(input)?;
    Ok(next.map(|[both]| both & 0xf))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::Control;

    fn found(tag: &[u8], wanted: Option<u8>) -> Found {
        let mut input = Input::new(Box::new(tag), Control::default());
        find(&mut input, 0..tag.len() as u64, wanted, &mut Seen::new()).unwrap()
    }

    fn body(track: u8, codec: NewCodec, start: u32, bytes: u32) -> Found {
        Found::Body(
            codec,
            Body {
                track,
                role: Role::Packet,
                start,
                bytes,
            },
        )
    }

    #[test]
    fn tracks_are_found() {
        let one = b"\x95\x01fLaC\x01sound";
        assert_eq!(found(one, None), body(1, NewCodec::Flac, 7, 5));
        assert_eq!(found(one, Some(0)), Found::Others);
        let same = b"\x95\x11Opus\0\0\0\x02ab\x03\0\0\x01c";
        assert_eq!(found(same, None), body(0, NewCodec::Opus, 10, 2));
        assert_eq!(found(same, Some(3)), body(3, NewCodec::Opus, 16, 1));
        let own = b"\x95\x21Opus\0\0\0\x02abfLaC\x01\0\0\x01c";
        assert_eq!(found(own, Some(1)), body(1, NewCodec::Flac, 20, 1));
        assert_eq!(found(own, Some(2)), Found::Others);
        for len in 1..12 {
            assert_eq!(found(&own[..len], None), Found::Nothing, "{len}");
        }
    }

    #[test]
    fn all_tracks_are_counted() {
        let mut seen = Seen::new();
        for tag in [&b"\x95\x01fLaC\x01sound"[..], b"\x95\x11Opus\0\0\0\x02ab\x03\0\0\x01c"] {
            let mut input = Input::new(Box::new(tag), Control::default());
            find(&mut input, 0..tag.len() as u64, None, &mut seen).unwrap();
        }
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), [(0, 1), (1, 1), (3, 1)]);
    }

    #[test]
    fn additions_are_skipped() {
        let nanoseconds = b"\x97\x02\0\0\x01\x01Opusab";
        assert_eq!(found(nanoseconds, None), body(0, NewCodec::Opus, 10, 2));
        let long = [&b"\x97\xff\0\x03abcd\x01"[..], b"Opusab"].concat();
        assert_eq!(found(&long, None), body(0, NewCodec::Opus, 13, 2));
        assert_eq!(found(b"\x97\xff\xff\xff\x01", None), Found::Nothing);
    }
}
