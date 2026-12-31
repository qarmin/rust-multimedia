//! What `mvex` says about the samples of fragments.

use super::{super::boxes::kind, Damage, Node, tables::differs_in_a_byte};

const TRACK_AT: usize = 4;
const DESCRIPTION_AT: usize = 8;

/// Every track has a box of its own there, with the number of a description that the track has.
pub(super) fn mend(movie: &mut Node<'_>, damage: &mut Damage) {
    const DESCRIPTIONS: [[u8; 4]; 4] = [kind::MDIA, kind::MINF, kind::STBL, kind::STSD];
    const FIRST_DESCRIPTION: u32 = 1;
    let tracks: Vec<(u32, u32)> = movie
        .children()
        .iter()
        .filter(|node| node.kind == kind::TRAK)
        .filter_map(|track| {
            let header = track.child(kind::TKHD)?;
            let id_at = if header.bytes().first() == Some(&0) { 12 } else { 20 };
            let descriptions = track.at(&DESCRIPTIONS).and_then(|table| table.field(4));
            Some((header.field(id_at)?, descriptions.unwrap_or(FIRST_DESCRIPTION)))
        })
        .collect();
    let Some(all) = movie.child_mut(kind::MVEX) else { return };
    let told: Vec<u32> = all.children().iter().filter_map(|node| node.field(TRACK_AT)).collect();
    let defaults = all.children_mut().iter_mut().filter(|node| node.kind == kind::TREX);
    for own in defaults {
        let Some(id) = own.field(TRACK_AT) else { continue };
        let mut lacking = tracks.iter().filter(|(track, _)| !told.contains(track));
        if !tracks.iter().any(|(track, _)| *track == id)
            && let (Some(&(track, _)), None) = (lacking.next(), lacking.next())
            && differs_in_a_byte(track, id)
        {
            own.set(TRACK_AT, &track.to_be_bytes());
            damage.note("trex box: the number of a track that is not there");
        }
        let (Some(id), Some(description)) = (own.field(TRACK_AT), own.field(DESCRIPTION_AT)) else {
            continue;
        };
        let count = tracks.iter().find(|(track, _)| *track == id).map(|&(_, count)| count);
        if count.is_some_and(|count| !(FIRST_DESCRIPTION..=count).contains(&description))
            && differs_in_a_byte(description, FIRST_DESCRIPTION)
        {
            own.set(DESCRIPTION_AT, &FIRST_DESCRIPTION.to_be_bytes());
            damage.note("trex box: the number of a description that is not there");
        }
    }
}
