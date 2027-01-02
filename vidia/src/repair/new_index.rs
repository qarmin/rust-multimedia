//! Files whose index is lost: their pictures and their sound are found by what they look like.

#[cfg(any(feature = "h264", feature = "hevc"))]
use super::bare;
#[cfg(any(feature = "dnxhd", feature = "mjpeg", feature = "prores"))]
use super::intra;
#[cfg(feature = "sound")]
use super::sound;
#[cfg(feature = "h263")]
use super::start_codes;
#[cfg(feature = "av1")]
use super::temporal_units;
use super::{Method, RepairOptions, Repaired, SEARCH_SHARE, reference::dressed, salvage};
use crate::{containers::mp4::bare::BareDemuxer, error::Result, media::TimeBase};

/// Pictures that were found, with a new index for them.
pub(super) struct Rebuilt<'a> {
    pub(super) demuxer: BareDemuxer<'a>,
    /// The stream tells the rate of the pictures.
    pub(super) is_rate_known: bool,
    pub(super) has_guessed_settings: bool,
    /// Places of the references that may describe the pictures, all equally well.
    pub(super) fitting: Vec<usize>,
}

pub(super) fn repair<'a>(data: &'a [u8], options: &RepairOptions) -> Result<Option<Repaired<'a>>> {
    #[cfg(any(feature = "h264", feature = "hevc"))]
    let of_units = || {
        let found = bare::open(data, &options.for_part(SEARCH_SHARE))?;
        found.map_or(Ok(None), |found| salvaged(data, found, options))
    };
    // the search for other codecs takes long in large pictures and may find some by chance
    #[cfg(any(feature = "h264", feature = "hevc"))]
    let is_of_units = bare::is_stream(data, options)?;
    #[cfg(any(feature = "h264", feature = "hevc"))]
    if is_of_units && let Some(result) = of_units()? {
        return Ok(Some(result));
    }
    #[cfg(any(feature = "dnxhd", feature = "mjpeg", feature = "prores"))]
    if let Some(found) = intra::open(data, options)?
        && let Some(result) = salvaged(data, found, options)?
    {
        return Ok(Some(result));
    }
    #[cfg(feature = "h263")]
    if let Some(found) = start_codes::open(data, options)?
        && let Some(result) = salvaged(data, found, options)?
    {
        return Ok(Some(result));
    }
    #[cfg(feature = "av1")]
    if let Some(found) = temporal_units::open(data, options)?
        && let Some(result) = salvaged(data, found, options)?
    {
        return Ok(Some(result));
    }
    #[cfg(any(feature = "h264", feature = "hevc"))]
    if !is_of_units && let Some(result) = of_units()? {
        return Ok(Some(result));
    }
    Ok(None)
}

fn salvaged<'a>(data: &'a [u8], mut found: Rebuilt<'a>, options: &RepairOptions) -> Result<Option<Repaired<'a>>> {
    let options = &options.for_part(SEARCH_SHARE);
    let place = likeliest(data, &found, options)?;
    let reference = place.and_then(|place| options.references.get(place));
    let demuxer = &mut found.demuxer;
    if let Some(reference) = reference.filter(|_| !found.is_rate_known) {
        demuxer.set_frame_time(reference.frame_time);
        found.is_rate_known = true;
    }
    let look = reference.and_then(|reference| dressed(demuxer.video(), reference));
    if let Some(look) = look {
        demuxer.set_video(look);
    }
    #[cfg(feature = "sound")]
    sound::add(data, demuxer, found.is_rate_known, place, options)?;
    let result = salvage::salvage(Box::new(found.demuxer), data, Method::IndexRebuilt, None, options)?;
    Ok(result.map(|result| Repaired {
        has_guessed_settings: found.has_guessed_settings,
        reference: place.filter(|_| look.is_some()),
        ..result
    }))
}

/// The reference whose rate is nearest to that of the pictures, where the stream or the sound tells it, else the first.
#[cfg_attr(
    not(feature = "sound"),
    expect(clippy::unnecessary_wraps, reason = "only the search for sound can fail")
)]
fn likeliest(data: &[u8], found: &Rebuilt<'_>, options: &RepairOptions) -> Result<Option<usize>> {
    let time_of = |&place: &usize| options.references.get(place).map(|reference| reference.frame_time);
    let first = found.fitting.first();
    let is_same = found
        .fitting
        .iter()
        .all(|place| time_of(place) == first.and_then(time_of));
    let measured = if is_same {
        None
    } else if found.is_rate_known {
        Some(found.demuxer.frame_time())
    } else {
        #[cfg(feature = "sound")]
        let measured = sound::picture_time(data, &found.demuxer, options)?;
        #[cfg(not(feature = "sound"))]
        let measured = None;
        measured
    };
    let _ = data;
    let Some(measured) = measured else {
        return Ok(first.copied());
    };
    let distance = |place: &usize| time_of(place).map_or(f64::INFINITY, |time| ratio(time, measured));
    let nearest = found.fitting.iter().min_by(|a, b| distance(a).total_cmp(&distance(b)));
    Ok(nearest.copied())
}

/// How far one is from the other, no matter which is longer.
fn ratio(a: TimeBase, b: TimeBase) -> f64 {
    (a.seconds(1) / b.seconds(1)).ln().abs()
}
