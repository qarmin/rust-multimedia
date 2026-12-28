//! Tables that can be read but cannot be true, so that damage in the index of sound does not go unnoticed: most sound has no form that a
//! wrong place or size would break.

use super::{
    Mp4Track,
    boxes::{Boxes, Mp4Box, kind},
    tables::SampleTable,
};
use crate::{error::Error, media::TrackKind};

/// Whether media data is said to lie at the very start of the file, though not in the first chunk alone, or inside of the index.
fn has_impossible_places(table: &SampleTable<'_>, index: &Mp4Box<'_>) -> bool {
    let inside = index.payload_offset..index.payload_offset + index.payload.len() as u64;
    let mut places = (0..).map_while(|chunk| table.chunks.get(chunk)).enumerate();
    places.any(|(chunk, place)| (place == 0 && chunk > 0) || inside.contains(&place))
}

/// Samples without a byte that follow each other, which no codec of sound has.
fn lost_sizes(table: &SampleTable<'_>) -> u64 {
    let sizes = || (0..table.sizes.count()).filter_map(|sample| table.sizes.get(sample));
    let pairs = sizes().zip(sizes().skip(1));
    pairs.filter(|&pair| pair == (0, 0)).count() as u64
}

fn bytes(track: &Mp4Track<'_>) -> Option<u64> {
    let table = track.table.as_ref()?;
    Some(match table.packing {
        Some(packing) => {
            let packets = table.sizes.count().div_ceil(packing.samples_per_packet.max(1));
            u64::from(packets) * u64::from(packing.bytes_per_packet)
        }
        None => table.sizes.total(),
    })
}

/// Only for a file without fragments, whose index has to tell of all data.
pub(super) fn find_impossible(data: &[u8], index: &Mp4Box<'_>, tracks: &[Mp4Track<'_>]) -> Vec<Error> {
    let mut errors = Vec::new();
    let mut lost = 0;
    for track in tracks {
        let Some(table) = track.table.as_ref() else { continue };
        if has_impossible_places(table, index) {
            errors.push(Error::Malformed {
                what: "sample table: chunks that are not in the media data",
                offset: index.offset,
            });
        }
        if table.packing.is_none() && matches!(track.info.kind, TrackKind::Audio { .. }) {
            lost += lost_sizes(table);
        }
    }
    if lost > 0 {
        let media = Boxes::new(data, 0)
            .map_while(Result::ok)
            .filter(|found| found.kind == kind::MDAT);
        let available: u64 = media.map(|found| found.payload.len() as u64).sum();
        let listed = tracks
            .iter()
            .map(bytes)
            .try_fold(0_u64, |sum, bytes| Some(sum.saturating_add(bytes?)));
        if listed.is_some_and(|listed| listed.saturating_add(lost) <= available) {
            errors.push(Error::Malformed {
                what: "sample table: samples of sound without a size",
                offset: index.offset,
            });
        }
    }
    errors
}
