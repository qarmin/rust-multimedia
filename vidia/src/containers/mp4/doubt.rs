//! Tables that can be read but cannot be true, so that damage in the index of sound does not go unnoticed: most sound has no form that a
//! wrong place or size would break.

use super::{
    Mp4Track,
    boxes::{Boxes, Mp4Box, kind},
    tables::{SampleSizes, SampleTable},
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
    // any number of them can be told without a list
    if let SampleSizes::Fixed { size, count } = table.sizes {
        return if size == 0 {
            u64::from(count.saturating_sub(1))
        } else {
            0
        };
    }
    let sizes = || (0..table.sizes.count()).filter_map(|sample| table.sizes.get(sample));
    let pairs = sizes().zip(sizes().skip(1));
    pairs.filter(|&pair| pair == (0, 0)).count() as u64
}

/// Samples that the chunks hold, `None` when the list of runs is out of order.
fn held(table: &SampleTable<'_>) -> Option<u64> {
    const FIRST_CHUNK: usize = 0;
    const SAMPLES: usize = 4;
    let runs = table.sample_to_chunk;
    let behind_all = u64::from(table.chunks.count()) + 1;
    let first_of = |run: usize| runs.field(run, FIRST_CHUNK).map_or(behind_all, u64::from);
    if first_of(0) != 1 {
        return None;
    }
    (0..runs.len()).try_fold(0_u64, |sum, run| {
        let chunks = first_of(run + 1)
            .checked_sub(first_of(run))
            .filter(|&chunks| chunks > 0)?;
        sum.checked_add(chunks * u64::from(runs.field(run, SAMPLES)?))
    })
}

/// Corrects the number of samples of uncompressed sound that is not in the chunks: some programs of `QuickTime` count every channel on its own,
/// against their own table of times, others one sample too many.
pub(super) fn correct_count(table: &mut SampleTable<'_>) {
    let (Some(packing), Some(held)) = (table.packing, held(table)) else {
        return;
    };
    let SampleSizes::Fixed { count, .. } = &mut table.sizes else {
        return;
    };
    let Some(surplus) = u64::from(*count).checked_sub(held).filter(|&surplus| surplus > 0) else {
        return;
    };
    let timed: u64 = table.time_to_sample.iter().map(|(count, _)| u64::from(count)).sum();
    if surplus <= u64::from(packing.samples_per_packet) || timed == held {
        *count = held as u32;
    }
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

#[cfg(test)]
mod tests {
    use super::{
        super::tables::{ChunkOffsets, Records, SoundPacking},
        *,
    };
    use crate::reader::ByteReader;

    fn words(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|value| value.to_be_bytes()).collect()
    }

    fn records<const N: usize>(data: &[u8]) -> Records<'_, N> {
        Records::parse(&mut ByteReader::new(data, 0, "test")).unwrap()
    }

    #[test]
    fn uncompressed_sound_has_the_samples_of_its_chunks() {
        // two chunks of 100 samples and one of 50
        let chunks = words(&[3, 1000, 2000, 3000]);
        let sample_to_chunk = words(&[2, 1, 100, 1, 3, 50, 1]);
        let corrected = |timed: u32, count: u32| {
            let times = words(&[1, timed, 1]);
            let mut table = SampleTable {
                time_to_sample: records(&times).into(),
                composition: None,
                sync: None,
                partial_sync: None,
                sample_to_chunk: records(&sample_to_chunk),
                sizes: SampleSizes::Fixed { size: 1, count },
                chunks: ChunkOffsets::Bits32(records(&chunks)),
                packing: Some(SoundPacking {
                    samples_per_packet: 1,
                    bytes_per_packet: 4,
                }),
                has_steps_back: false,
                #[cfg(feature = "repair")]
                keeps_homeless: false,
            };
            correct_count(&mut table);
            table.sizes.count()
        };
        assert_eq!(corrected(250, 250), 250);
        assert_eq!(corrected(250, 500), 250, "every channel counted");
        assert_eq!(corrected(251, 251), 250, "one too many");
        assert_eq!(corrected(500, 500), 500, "chunks are missing");
        assert_eq!(corrected(200, 200), 200, "the rest is not used");
    }
}
