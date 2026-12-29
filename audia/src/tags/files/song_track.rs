//! Tags of MP4 in the only track, where the muxers of GStreamer put them, and programs that use these.

use super::{
    boxes::{LIST, META, USER_DATA, child, parse_meta, push_all, put},
    text_track::{HANDLER, TRACK},
    user_data::{forget_old_items, read_old_items},
};
use crate::{
    control::Cancel,
    error::Result,
    tags::{
        data::Parts,
        mp4::{Atom, ItemList, parse_atoms},
    },
};

/// `None` in a file with several tracks, whose tags do not have to be about the sound.
fn only_track(movie: &[Atom]) -> Option<usize> {
    let mut tracks = movie.iter().enumerate().filter(|(_, atom)| atom.kind == TRACK);
    let (place, _) = tracks.next()?;
    tracks.next().is_none().then_some(place)
}

/// Boxes that cannot be read hold no tags of this kind.
fn boxes_in(atoms: &[Atom], kind: [u8; 4], cancel: &Cancel) -> Result<Option<Vec<Atom>>> {
    let Some(atom) = child(atoms, kind) else {
        return Ok(None);
    };
    Ok(parse_atoms(&atom.body.joined(cancel)?))
}

pub(super) fn read_song_items(movie: &[Atom], cancel: &Cancel) -> Result<Option<ItemList>> {
    let Some(track) = only_track(movie).and_then(|place| movie.get(place)) else {
        return Ok(None);
    };
    let track = parse_atoms(&track.body.joined(cancel)?).unwrap_or_default();
    let user_data = boxes_in(&track, USER_DATA, cancel)?.unwrap_or_default();
    let old = read_old_items(&user_data, cancel)?;
    let Some(meta) = child(&user_data, META) else {
        return Ok(old);
    };
    let meta = parse_meta(&meta.body.joined(cancel)?).map_or_else(Vec::new, |(_, meta)| meta);
    let list = match child(&meta, LIST) {
        Some(list) => ItemList::parse(&list.body.joined(cancel)?),
        None => None,
    };
    Ok(match (list, old) {
        (Some(mut list), Some(old)) => {
            list.add_missing(old);
            Some(list)
        }
        (list, old) => list.or(old),
    })
}

/// Once they are in the list of the whole file, a change of that must not leave the old ones behind.
pub(super) fn forget_song_items(movie: &mut [Atom], cancel: &Cancel) -> Result<()> {
    if read_song_items(movie, cancel)?.is_none() {
        return Ok(());
    }
    let Some(atom) = only_track(movie).and_then(|place| movie.get_mut(place)) else {
        return Ok(());
    };
    let mut track = parse_atoms(&atom.body.joined(cancel)?).unwrap_or_default();
    let mut user_data = boxes_in(&track, USER_DATA, cancel)?.unwrap_or_default();
    forget_old_items(&mut user_data, cancel)?;
    if let Some(old) = child(&user_data, META)
        && let Some((version, mut meta)) = parse_meta(&old.body.joined(cancel)?)
    {
        meta.retain(|atom| atom.kind != LIST);
        if meta.iter().all(|atom| atom.kind == HANDLER) {
            user_data.retain(|atom| atom.kind != META);
        } else {
            let mut body = Parts::from(version);
            push_all(&mut body, &meta);
            put(&mut user_data, META, body);
        }
    }
    if user_data.is_empty() {
        track.retain(|atom| atom.kind != USER_DATA);
    } else {
        let mut body = Parts::default();
        push_all(&mut body, &user_data);
        put(&mut track, USER_DATA, body);
    }
    let mut body = Parts::default();
    push_all(&mut body, &track);
    atom.body = body;
    Ok(())
}
