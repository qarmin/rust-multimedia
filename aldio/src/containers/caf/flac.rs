//! FLAC in CAF. Its frames tell their form and length, and ffmpeg leaves out the description of the stream and writes senseless lengths.

use alloc::format;

use super::{Description, PacketTable, Packets};
use crate::{
    codecs::flac::{FrameHeader, StreamFormat, StreamInfo, channel_layout},
    error::{Error, Result},
    input::Input,
    media::{Codec, Track},
    samples::SampleFormat,
};

/// Frames that are looked at when the first ones are damaged.
const TRIED_FRAMES: usize = 8;

/// Fills in what the description and the table of packets do not tell. `start` is the place of the first packet.
pub(super) fn complete(
    input: &mut Input<'_>,
    description: &Description,
    track: &mut Track,
    table: &mut Option<PacketTable>,
    start: u64,
) -> Result<()> {
    if track.codec != Codec::Flac {
        return Ok(());
    }
    let Some(PacketTable {
        packets: Some(Packets::Each(starts)),
        valid,
        ..
    }) = table
    else {
        return describe(input, description, track, &[(0, 0)], start);
    };
    let told = starts.len().saturating_sub(1) as u64;
    // ffmpeg ends with an empty packet.
    while let [.., (before, _), (last, _)] = starts.as_slice()
        && before == last
    {
        starts.pop();
    }
    let (_, places) = starts.split_last().unwrap_or((&(0, 0), &[]));
    describe(input, description, track, places, start)?;
    if u16::try_from(description.packet_samples).is_ok() {
        return Ok(());
    }
    let Some(first) = first_header(input, places, start)? else {
        return Ok(());
    };
    if first.counts_samples {
        let what = format!(
            "frames of FLAC with different lengths in a table that takes them for {}",
            description.packet_samples
        );
        return Err(Error::unsupported(what));
    }
    let last = match places.last() {
        Some(&(offset, _)) => header_at(input, start.saturating_add(offset))?,
        None => None,
    };
    let block = u64::from(first.block_size);
    let last_block = last.map_or(block, |last| last.block_size.into());
    // The length of the sound was counted with the same senseless number, and in 32 bits.
    if *valid as u32 == told.wrapping_mul(description.packet_samples.into()) as u32 {
        *valid = 0;
    }
    let cancel = &input.control().cancel;
    let count = starts.len().saturating_sub(1);
    for (index, (_, sample)) in starts.iter_mut().enumerate() {
        cancel.check_step(index)?;
        *sample = index as u64 * block;
        if index > 0 && index == count {
            *sample = (index as u64 - 1) * block + last_block;
        }
    }
    Ok(())
}

/// Takes the description of the stream from the cookie or from a frame.
fn describe(
    input: &mut Input<'_>,
    description: &Description,
    track: &mut Track,
    places: &[(u64, u64)],
    start: u64,
) -> Result<()> {
    let info = StreamInfo::parse(&track.codec_config, 0).ok();
    let info = match info {
        // A part that was cut out keeps the cookie, but has another length and checksum.
        Some(info) => Some(StreamInfo {
            samples: None,
            md5: None,
            ..info
        }),
        None => first_header(input, places, start)?.and_then(|header| {
            let bits = u8::try_from(description.bits)
                .ok()
                .filter(|bits| (4..=32).contains(bits));
            let format = header.format(bits.map(|bits| StreamFormat {
                sample_rate: description.sample_rate,
                channels: header.mode.channels(),
                bits,
            }));
            format.map(|format| StreamInfo::of_frame(&header, format))
        }),
    };
    if let Some(info) = info {
        let format = info.format;
        track.codec_config = info.to_bytes().to_vec();
        track.sample_rate = format.sample_rate;
        track.sample_format = SampleFormat::Int { bits: format.bits };
        if track.channels.count() != u16::from(format.channels) {
            track.channels = channel_layout(format.channels);
        }
    }
    Ok(())
}

fn first_header(input: &mut Input<'_>, places: &[(u64, u64)], start: u64) -> Result<Option<FrameHeader>> {
    for &(offset, _) in places.iter().take(TRIED_FRAMES) {
        if let Some(header) = header_at(input, start.saturating_add(offset))? {
            return Ok(Some(header));
        }
    }
    Ok(None)
}

fn header_at(input: &mut Input<'_>, offset: u64) -> Result<Option<FrameHeader>> {
    Ok(FrameHeader::parse(input.up_to(offset, FrameHeader::MAX_BYTES)?))
}

/// The body of STREAMINFO in a cookie, whatever stands in front of it: nothing, the header of a block, the mark of a file or a box of MP4.
pub(super) fn stream_info(cookie: &[u8]) -> &[u8] {
    const HEADERS: [[u8; 4]; 2] = [
        [0, 0, 0, StreamInfo::BYTES as u8],
        [0x80, 0, 0, StreamInfo::BYTES as u8],
    ];
    const MOST_IN_FRONT: usize = 32;
    if cookie.len() == StreamInfo::BYTES {
        return cookie;
    }
    let mut places = cookie.array_windows::<4>().take(MOST_IN_FRONT);
    let header = places.position(|window| HEADERS.contains(window));
    let info = header.and_then(|header| cookie.get(header + 4..)?.get(..StreamInfo::BYTES));
    info.unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_description_is_found_in_every_cookie() {
        let info = [0x12; StreamInfo::BYTES];
        let block = [&[0x80, 0, 0, 34][..], &info].concat();
        for front in [&b""[..], b"fLaC", b"\0\0\0\x32dfLa\0\0\0\0"] {
            assert_eq!(stream_info(&[front, &block].concat()), info);
        }
        assert_eq!(stream_info(&info), info);
        assert!(stream_info(&block[..20]).is_empty());
        assert!(stream_info(b"").is_empty());
    }
}
