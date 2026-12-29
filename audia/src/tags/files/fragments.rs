//! Places inside of fragments of MP4 that count from the start of the file, which have to move when the description in front of them gets longer.

use std::ops::Range;

use super::{
    boxes::{FRAGMENT, read_header},
    read_tag,
};
use crate::{
    error::{Error, Result},
    input::Input,
    tags::plan::{Data, Splice},
};

const TRACK_FRAGMENT: [u8; 4] = *b"traf";
const FRAGMENT_HEADER: [u8; 4] = *b"tfhd";
const RUN: [u8; 4] = *b"trun";
/// The table at the end of the file with the fragments of all tracks, and that of a track.
const RANDOM_ACCESS: [u8; 4] = *b"mfra";
const TRACK_ACCESS: [u8; 4] = *b"tfra";
const WHAT: &str = "the fragments of MP4";
/// Version, flags and the number of a track.
const START_BYTES: usize = 8;

/// Bytes that tell a place in the file.
struct Place {
    field: Range<usize>,
    /// How far behind that place its data begins.
    distance: i64,
}

/// Kinds and contents of the boxes in `part` of `data`, `None` when one of them is broken.
fn boxes(data: &[u8], mut part: Range<usize>) -> Option<Vec<([u8; 4], Range<usize>)>> {
    const HEADER_BYTES: usize = 8;
    let mut found = Vec::new();
    while !part.is_empty() {
        let (&size, rest) = data.get(part.clone())?.split_first_chunk::<4>()?;
        let &kind = rest.first_chunk()?;
        let size = usize::try_from(u32::from_be_bytes(size)).ok()?;
        if size < HEADER_BYTES || size > part.len() {
            return None;
        }
        let end = part.start + size;
        found.push((kind, part.start + HEADER_BYTES..end));
        part.start = end;
    }
    Some(found)
}

/// Where the headers of the tracks in a fragment tell a place in the file.
fn places_in_fragment(data: &[u8]) -> Option<Vec<Place>> {
    const HAS_PLACE: u8 = 1;
    let mut places = Vec::new();
    for (_, track) in boxes(data, 0..data.len())?
        .into_iter()
        .filter(|(kind, _)| *kind == TRACK_FRAGMENT)
    {
        let parts = boxes(data, track)?;
        let contents = |wanted| {
            parts
                .iter()
                .filter(move |(kind, _)| *kind == wanted)
                .filter_map(|(_, content)| Some((content.start, data.get(content.clone())?)))
        };
        // mp4mux of GStreamer counts from the end of `moov`, where nothing but free room may be
        let distance = contents(RUN).find_map(|(_, run)| match *run {
            [_, _, _, flags, _, _, _, _, a, b, c, d, ..] if flags & HAS_PLACE != 0 => {
                Some(i32::from_be_bytes([a, b, c, d]))
            }
            _ => None,
        });
        for (start, header) in contents(FRAGMENT_HEADER) {
            let &[_, _, _, flags] = header.first_chunk()?;
            if flags & HAS_PLACE != 0 {
                let start = start + START_BYTES;
                places.push(Place {
                    field: start..start + size_of::<u64>(),
                    distance: distance.unwrap_or(0).into(),
                });
            }
        }
    }
    Some(places)
}

/// Where the tables at the end of the file tell the places of fragments.
fn places_in_tables(data: &[u8]) -> Option<Vec<Place>> {
    /// Up to the first entry: also the widths of its last three fields and the number of entries.
    const FIXED_BYTES: usize = START_BYTES + 8;
    let mut places = Vec::new();
    for (_, table) in boxes(data, 0..data.len())?
        .into_iter()
        .filter(|(kind, _)| *kind == TRACK_ACCESS)
    {
        let fixed = data.get(table.clone())?.first_chunk::<FIXED_BYTES>()?;
        let &[version, _, _, _, _, _, _, _, _, _, _, widths, n3, n2, n1, n0] = fixed;
        let count = usize::try_from(u32::from_be_bytes([n3, n2, n1, n0])).ok()?;
        let width = if version == 0 {
            size_of::<u32>()
        } else {
            size_of::<u64>()
        };
        let others = [widths >> 4 & 3, widths >> 2 & 3, widths & 3];
        let others: usize = others.iter().map(|&bytes| usize::from(bytes) + 1).sum();
        // A time and a place stand in front of them.
        let entry_bytes = 2 * width + others;
        let entries = table.start + FIXED_BYTES..table.end;
        if count.checked_mul(entry_bytes)? > entries.len() {
            return None;
        }
        places.extend(entries.step_by(entry_bytes).take(count).map(|entry| {
            let start = entry + width;
            Place {
                field: start..start + width,
                distance: 0,
            }
        }));
    }
    Some(places)
}

/// The number at a place, larger by `by` when what is `distance` bytes further lies behind `behind`.
fn moved(field: &[u8], distance: i64, behind: u64, by: i64) -> Option<Data> {
    let new = |old: u64| {
        if old.saturating_add_signed(distance) < behind {
            Some(old)
        } else {
            old.checked_add_signed(by)
        }
    };
    if let Ok(&field) = <&[u8; 8]>::try_from(field) {
        return Some(Data::Field(new(u64::from_be_bytes(field))?.to_be_bytes()));
    }
    let &field = <&[u8; 4]>::try_from(field).ok()?;
    let new = u32::try_from(new(u32::from_be_bytes(field).into())?).ok()?;
    Some(Data::Parts(new.to_be_bytes().to_vec().into()))
}

/// What has to change behind `behind` when everything there moves by `by` bytes.
pub(super) fn moved_places(input: &mut Input<'_>, behind: u64, by: i64) -> Result<Vec<Splice>> {
    let mut splices = Vec::new();
    let mut offset = behind;
    while let Some((kind, header_bytes, len)) = read_header(input, offset)? {
        input.control().cancel.check()?;
        let end = offset.saturating_add(len).min(input.size());
        let find = match kind {
            FRAGMENT => places_in_fragment,
            RANDOM_ACCESS => places_in_tables,
            _ => {
                offset = end;
                continue;
            }
        };
        let body = offset + header_bytes..end;
        let data = read_tag(input, &body, WHAT)?;
        let data = data.bytes();
        let broken = || Error::damaged("a fragment of MP4 is broken", offset);
        for place in find(data).ok_or_else(broken)? {
            let field = data.get(place.field.clone()).ok_or_else(broken)?;
            let new = moved(field, place.distance, behind, by);
            let new = new.ok_or_else(|| Error::unsupported("longer tags in MP4 whose places have no room to grow"))?;
            let start = body.start + place.field.start as u64;
            splices.push(Splice {
                place: start..start + field.len() as u64,
                data: new,
            });
        }
        offset = end;
    }
    Ok(splices)
}

/// What has to change in an index (`sidx`) in front of the tags when everything behind `behind` moves by `by` bytes. It counts the bytes from its own end up to the first fragment.
pub(super) fn moved_index(input: &mut Input<'_>, body: &Range<u64>, behind: u64, by: i64) -> Result<Splice> {
    /// Version, flags, the number of a track and the ticks of a second, in front of a time and the distance.
    const FIXED_BYTES: usize = 12;
    let start = input.up_to(body.start, FIXED_BYTES + 2 * size_of::<u64>())?;
    let width = if start.first() == Some(&0) {
        size_of::<u32>()
    } else {
        size_of::<u64>()
    };
    let place = FIXED_BYTES + width..FIXED_BYTES + 2 * width;
    let field = start
        .get(place.clone())
        .filter(|_| body.start + place.end as u64 <= body.end);
    let field = field.ok_or_else(|| Error::damaged("an index of fragments is broken", body.start))?;
    let new = behind
        .checked_sub(body.end)
        .and_then(|distance| moved(field, 0, distance, by))
        .ok_or_else(|| Error::unsupported("longer tags in MP4 whose places have no room to grow"))?;
    let start = body.start + place.start as u64;
    Ok(Splice {
        place: start..start + width as u64,
        data: new,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::Control;

    fn atom(kind: [u8; 4], body: &[u8]) -> Vec<u8> {
        [&(body.len() as u32 + 8).to_be_bytes()[..], &kind, body].concat()
    }

    #[test]
    fn places_of_fragments_and_tables_move() {
        const BY: i64 = 1000;
        let header = |flags: u8, place: u64| {
            let body = [&[0, 0, 0, flags, 0, 0, 0, 1][..], &place.to_be_bytes()].concat();
            atom(*b"traf", &atom(*b"tfhd", &body))
        };
        let run = |distance: i32| {
            atom(
                *b"trun",
                &[&[0, 0, 0, 1, 0, 0, 0, 1][..], &distance.to_be_bytes()].concat(),
            )
        };
        let with_run = |flags: u8, place: u64, distance: i32| {
            let mut track = header(flags, place);
            track.extend(run(distance));
            let len = track.len() as u32;
            track[..4].copy_from_slice(&len.to_be_bytes());
            track
        };
        let table = |version: u8, entry: &[u8]| {
            let fixed = [version, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0b0110, 0, 0, 0, 2];
            atom(*b"tfra", &[&fixed[..], entry, entry].concat())
        };
        let short = [&[0; 4][..], &300_u32.to_be_bytes(), &[1; 1 + 2 + 3]].concat();
        let long = [&[0; 8][..], &100_u64.to_be_bytes(), &[1; 1 + 2 + 3]].concat();
        let data = [
            vec![0xff; 200],
            atom(
                *b"moof",
                &[
                    header(1, 200),
                    header(0, 200),
                    with_run(1, 190, 10),
                    with_run(1, 190, 9),
                ]
                .concat(),
            ),
            atom(*b"mdat", b"sound"),
            atom(*b"mfra", &[table(0, &short), table(1, &long)].concat()),
        ]
        .concat();
        let find = |data: &[u8]| {
            let mut input = Input::new(Box::new(data), Control::default());
            moved_places(&mut input, 200, BY)
        };
        let found: Vec<_> = find(&data)
            .unwrap()
            .into_iter()
            .map(|splice| {
                let place = splice.place.start as usize..splice.place.end as usize;
                let new = match splice.data {
                    Data::Field(field) => u64::from_be_bytes(field),
                    Data::Parts(parts) => {
                        let parts = parts.joined(&crate::control::Cancel::default()).unwrap();
                        parts.bytes().iter().fold(0, |new, &byte| new << 8 | u64::from(byte))
                    }
                };
                let old = &data[place];
                (old.iter().fold(0, |old, &byte| old << 8 | u64::from(byte)), new)
            })
            .collect();
        assert_eq!(
            found,
            [
                (200, 1200),
                (190, 1190),
                (190, 190),
                (300, 1300),
                (300, 1300),
                (100, 100),
                (100, 100)
            ]
        );
        for (version, times) in [
            (0, &[0_u8, 0, 0, 9, 0, 0, 0, 50][..]),
            (1, &[&[0; 15][..], &[50]].concat()[..]),
        ] {
            let index = [&[version, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1][..], times].concat();
            let mut input = Input::new(Box::new(index.as_slice()), Control::default());
            let end = index.len() as u64;
            let splice = moved_index(&mut input, &(0..end), end + 50, BY).unwrap();
            assert_eq!(splice.place.end, end);
            assert_eq!(splice.place.end - splice.place.start, splice.data.len());
            let new = match splice.data {
                Data::Field(field) => field.to_vec(),
                Data::Parts(parts) => parts
                    .joined(&crate::control::Cancel::default())
                    .unwrap()
                    .bytes()
                    .to_vec(),
            };
            assert!(new.ends_with(&1050_u16.to_be_bytes()), "{new:?}");
        }
        let broken = [vec![0xff; 200], atom(*b"moof", b"\0\0\0\x20traf")].concat();
        find(&broken).unwrap_err();
    }
}
