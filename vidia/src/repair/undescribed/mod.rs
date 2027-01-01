//! Matroska and Flash files that lost the description of their tracks. Their packets still have times, and what they are is
//! learned from their content.

mod audio;
#[cfg(all(feature = "avi", feature = "mpeg4"))]
mod avi;
mod video;

use super::{Method, RepairOptions, Repaired, SEARCH_SHARE, salvage};
#[cfg(feature = "flv")]
use crate::containers::FlvDemuxer;
#[cfg(feature = "mkv")]
use crate::containers::MkvDemuxer;
#[cfg(feature = "flv")]
use crate::containers::{
    Demuxer,
    undescribed::{MOST_BYTES, MOST_PACKETS},
};
#[cfg(feature = "flv")]
use crate::media::{MediaInfo, VideoCodec};
use crate::{
    containers::undescribed::{Description, Remains},
    error::Result,
    format::ContainerFormat,
    media::{Packet, Track, TrackKind},
};

/// Fewer packets of a track say too little about it.
const LEAST_PACKETS: usize = 5;

struct Described {
    tracks: Vec<Description>,
    are_guessed: bool,
    /// No track was left out.
    is_complete: bool,
}

/// `None` when nothing tells what the pictures are.
pub(super) fn repair<'a>(data: &'a [u8], options: &RepairOptions) -> Result<Option<Repaired<'a>>> {
    #[cfg(feature = "mkv")]
    if let Some(result) = matroska(data, |_| true, options)? {
        return Ok(Some(result));
    }
    #[cfg(all(feature = "avi", feature = "mpeg4"))]
    if let Some(result) = avi::repair(data, options)? {
        return Ok(Some(result));
    }
    #[cfg(feature = "flv")]
    if let Some(result) = flash(data, Wanted::AllPictures, options)? {
        return Ok(Some(result));
    }
    Ok(None)
}

/// For files whose settings of H.264 or HEVC are damaged, so that good pictures do not decode. `None` when others are no better.
pub(super) fn with_new_settings<'a>(
    data: &'a [u8],
    known: &Repaired<'_>,
    options: &RepairOptions,
) -> Result<Option<Repaired<'a>>> {
    const LEAST_LOST: u64 = 5;
    /// With wrong settings few pictures decode, or only some of each group.
    const SHARE: u64 = 3;
    let is_strange = known.frames_lost >= LEAST_LOST && known.frames_lost * SHARE > known.frames_kept;
    if !is_strange || options.only_known_settings {
        return Ok(None);
    }
    let result = match ContainerFormat::detect(data) {
        #[cfg(feature = "flv")]
        Some(ContainerFormat::Flv) => flash(data, Wanted::AllPictures, options)?,
        #[cfg(feature = "mkv")]
        Some(ContainerFormat::Matroska) => {
            // the others have no settings that could be wrong when some of their pictures decode
            let has_settings = |track: &Description| {
                use crate::media::VideoCodec::{H264, Hevc};
                matches!(&track.kind, TrackKind::Video(video) if matches!(video.codec, H264 | Hevc))
            };
            matroska(data, |tracks| tracks.iter().any(has_settings), options)?
        }
        _ => None,
    };
    let is_better =
        |new: &Repaired<'_>| new.frames_kept > known.frames_kept && new.other_packets >= known.other_packets;
    Ok(result.filter(is_better))
}

#[cfg(feature = "mkv")]
fn matroska<'a>(
    data: &'a [u8],
    is_wanted: impl Fn(&[Description]) -> bool,
    options: &RepairOptions,
) -> Result<Option<Repaired<'a>>> {
    let cancel = options.control.flag();
    let Some(found) = MkvDemuxer::undescribed(data, options.limits, cancel) else {
        return Ok(None);
    };
    let Some(described) = describe(data, &found.remains, options)? else {
        return Ok(None);
    };
    if !is_wanted(&described.tracks) {
        return Ok(None);
    }
    let Some(head) = found.describe(&described.tracks) else {
        return Ok(None);
    };
    drop(found);
    let mut demuxer = MkvDemuxer::with_mended(data, &head, options.limits, cancel)?;
    demuxer.leave_out_others();
    let options = options.for_part(SEARCH_SHARE);
    let result = salvage::salvage(Box::new(demuxer), data, Method::DescriptionRebuilt, None, &options)?;
    Ok(result.map(|result| Repaired {
        output: result.output.with_input(data),
        method: result.method,
        has_guessed_settings: described.are_guessed,
        sound_lost: result.sound_lost.filter(|_| described.is_complete),
        ..result
    }))
}

/// For FLV files that can be read without the settings of their codecs, because the stream has them as well. Players do not look
/// for them there.
#[cfg(feature = "flv")]
pub(super) fn of_opened<'a>(data: &'a [u8], info: &MediaInfo, options: &RepairOptions) -> Result<Option<Repaired<'a>>> {
    let is_flash = ContainerFormat::detect(data) == Some(ContainerFormat::Flv);
    if is_flash && info.tracks.iter().any(FlvDemuxer::is_undescribed) {
        return flash(data, Wanted::Undescribed, options);
    }
    Ok(None)
}

/// Tracks that are described anew.
#[cfg(feature = "flv")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wanted {
    Undescribed,
    /// Also H.264 and HEVC with settings, which are damaged.
    AllPictures,
}

#[cfg(feature = "flv")]
fn flash<'a>(data: &'a [u8], wanted: Wanted, options: &RepairOptions) -> Result<Option<Repaired<'a>>> {
    let Some(mut demuxer) = FlvDemuxer::recover(data, options.limits, options.control.flag()) else {
        return Ok(None);
    };
    let mut tracks = demuxer.info().tracks.clone();
    let has_units = |track: &Track| {
        let video = track.video();
        video.is_some_and(|video| matches!(video.codec, VideoCodec::H264 | VideoCodec::Hevc))
    };
    tracks.retain(|track| FlvDemuxer::is_undescribed(track) || wanted == Wanted::AllPictures && has_units(track));
    let mut packets: Vec<Packet<'_>> = Vec::new();
    let mut bytes = 0;
    while packets.len() < MOST_PACKETS && bytes < MOST_BYTES {
        options.control.check()?;
        match demuxer.next_packet() {
            Ok(Some(packet)) => {
                bytes += packet.data.len();
                packets.push(packet);
            }
            Ok(None) => break,
            Err(_) => {}
        }
    }
    let Some(described) = describe(data, &Remains { tracks, packets }, options)? else {
        return Ok(None);
    };
    for description in described.tracks {
        demuxer.describe(description);
    }
    let options = options.for_part(SEARCH_SHARE);
    let result = salvage::salvage(Box::new(demuxer), data, Method::DescriptionRebuilt, None, &options)?;
    Ok(result.map(|result| Repaired {
        has_guessed_settings: described.are_guessed,
        sound_lost: result.sound_lost.filter(|_| described.is_complete),
        ..result
    }))
}

/// `None` when no track is understood that a file could be made of.
fn describe(data: &[u8], remains: &Remains<'_>, options: &RepairOptions) -> Result<Option<Described>> {
    let mut described = Described {
        tracks: Vec::new(),
        are_guessed: false,
        is_complete: true,
    };
    for track in &remains.tracks {
        options.control.check()?;
        let packets = remains.packets.iter().filter(|packet| packet.track == track.id);
        let packets: Vec<_> = packets.collect();
        if packets.len() < LEAST_PACKETS {
            described.is_complete = false;
            continue;
        }
        let may_be = |is_video: bool| match track.kind {
            TrackKind::Video(_) => is_video,
            TrackKind::Audio { .. } => !is_video,
            TrackKind::Other => true,
        };
        if may_be(false)
            && let Some(sound) = audio::describe(track, &packets, options)
        {
            described.tracks.push(sound);
        } else if may_be(true)
            && let Some((video, is_guessed)) = video::describe(data, track, &packets, options)?
        {
            described.tracks.push(video);
            described.are_guessed |= is_guessed;
        } else {
            described.is_complete = false;
        }
    }
    let is_useful = |description: &Description| description.kind != TrackKind::Other;
    Ok(described.tracks.iter().any(is_useful).then_some(described))
}

/// Seconds between a packet and the next one, `None` when no time tells it. Pictures count by when they are shown.
fn step(track: &Track, packets: &[&Packet<'_>]) -> Option<f64> {
    const LONGEST_WINDOW: usize = 64;
    let mut times: Vec<i64> = packets.iter().filter_map(|packet| packet.pts).collect();
    times.sort_unstable();
    let window = LONGEST_WINDOW.min(times.len().checked_sub(1)?);
    // most windows have no lost packets in them
    let ends = times.iter().skip(window);
    let mut lengths: Vec<i64> = times.iter().zip(ends).map(|(start, end)| end - start).collect();
    lengths.sort_unstable();
    let usual = *lengths.get(lengths.len() / 2)?;
    (usual > 0).then(|| track.time_base.seconds(usual) / window as f64)
}
