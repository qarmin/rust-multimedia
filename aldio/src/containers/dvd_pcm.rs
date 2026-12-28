//! PCM of DVDs with 20 or 24 bits: groups of two samples of every channel, first the upper 16 bits of all of them, then the bits below. Packets get whole samples again.

use alloc::{borrow::Cow, vec::Vec};

use super::{ContainerFormat, Demuxer};
use crate::{
    error::Result,
    input::Input,
    media::{Codec, Endian, Packet, PcmEncoding, PcmLayout, TimeBase, Track, TrackLabel, Trim},
    problem::Problems,
    samples::{Channels, SampleFormat},
};

/// Samples of one channel in a group.
const GROUP_SAMPLES: u64 = 2;
const GROUPS_PER_PACKET: u64 = 2048;
/// Bytes with the upper bits of a sample.
const UPPER_BYTES: usize = 2;
/// Of a sample in the packets that are handed out.
const SAMPLE_BYTES: usize = UPPER_BYTES + 1;
pub(super) const LONG_BITS: u8 = 24;
/// Two samples share the byte with their lowest bits.
pub(super) const SHORT_BITS: u8 = 20;

pub(super) struct DvdPcmDemuxer<'a> {
    input: Input<'a>,
    tracks: [Track; 1],
    bits: u8,
    /// Samples of all channels in a group.
    group_samples: usize,
    group_bytes: usize,
    groups: u64,
    next: u64,
}

impl<'a> DvdPcmDemuxer<'a> {
    /// The input is nothing but the sound. With more than two channels the order is another one, about which programs disagree.
    pub(super) fn new(input: Input<'a>, bits: u8, sample_rate: u32, channels: Channels) -> Self {
        let group_samples = GROUP_SAMPLES as usize * usize::from(channels.count().max(1));
        let group_bytes = group_samples * usize::from(bits) / 8;
        let groups = input.size() / group_bytes as u64;
        let track = Track {
            id: 0,
            codec: Codec::Pcm(PcmLayout {
                encoding: PcmEncoding::Signed,
                endian: Endian::Big,
                bytes: SAMPLE_BYTES as u8,
                bits,
            }),
            sample_rate,
            channels,
            sample_format: SampleFormat::Int { bits },
            time_base: TimeBase::of_samples(sample_rate),
            samples: Some(groups * GROUP_SAMPLES),
            label: TrackLabel::NONE,
            coded_bytes: Some(input.size()),
            codec_config: Vec::new(),
        };
        Self {
            input,
            tracks: [track],
            bits,
            group_samples,
            group_bytes,
            groups,
            next: 0,
        }
    }
}

/// Puts the bits of every sample next to each other.
fn joined(data: &[u8], bits: u8, group_samples: usize) -> Vec<u8> {
    let upper_bytes = group_samples * UPPER_BYTES;
    let group_bytes = group_samples * usize::from(bits) / 8;
    let mut out = Vec::with_capacity(data.len() / group_bytes * group_samples * SAMPLE_BYTES);
    for group in data.chunks_exact(group_bytes) {
        let (upper, lower) = group.split_at(upper_bytes);
        for (index, upper) in upper.as_chunks::<UPPER_BYTES>().0.iter().enumerate() {
            let lowest = if bits == LONG_BITS {
                lower.get(index).copied()
            } else {
                let shift = if index % 2 == 0 { 0 } else { 4 };
                lower.get(index / 2).map(|&pair| (pair << shift) & 0xf0)
            };
            out.extend_from_slice(upper);
            out.push(lowest.unwrap_or(0));
        }
    }
    out
}

impl Demuxer for DvdPcmDemuxer<'_> {
    fn format(&self) -> ContainerFormat {
        ContainerFormat::MpegPs
    }

    fn source_size(&self) -> u64 {
        self.input.size()
    }

    fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'_>>> {
        let groups = GROUPS_PER_PACKET.min(self.groups - self.next);
        if groups == 0 {
            return Ok(None);
        }
        let first = self.next;
        self.next += groups;
        let offset = first * self.group_bytes as u64;
        let data = self
            .input
            .exactly(offset, groups as usize * self.group_bytes, "the sound")?;
        Ok(Some(Packet {
            track: self.tracks[0].id,
            offset,
            time: Some((first * GROUP_SAMPLES).cast_signed()),
            duration: Some(groups * GROUP_SAMPLES),
            trim: Trim::default(),
            new_track: None,
            data: Cow::Owned(joined(data, self.bits, self.group_samples)),
        }))
    }

    fn seek(&mut self, _track: u32, time: i64) -> Result<()> {
        self.next = (u64::try_from(time).unwrap_or(0) / GROUP_SAMPLES).min(self.groups);
        Ok(())
    }

    fn take_problems(&mut self) -> Problems {
        Problems::default()
    }
}

#[cfg(test)]
mod tests {
    use alloc::boxed::Box;

    use super::*;
    use crate::control::Control;

    #[test]
    fn bits_of_a_sample_are_joined() {
        let long = [0x11, 0x12, 0x21, 0x22, 0x31, 0x32, 0x41, 0x42, 0x13, 0x23, 0x33, 0x43];
        let expected = [0x11, 0x12, 0x13, 0x21, 0x22, 0x23, 0x31, 0x32, 0x33, 0x41, 0x42, 0x43];
        assert_eq!(joined(&long, LONG_BITS, 4), expected);
        let short = [0x11, 0x12, 0x21, 0x22, 0x37];
        assert_eq!(joined(&short, SHORT_BITS, 2), [0x11, 0x12, 0x30, 0x21, 0x22, 0x70]);
    }

    #[test]
    fn packets_have_whole_groups() {
        let data = [1; 5 * 3000 + 4];
        let input = Input::new(Box::new(&data[..]), Control::default());
        let mut demuxer = DvdPcmDemuxer::new(input, SHORT_BITS, 48_000, Channels::new(1));
        assert_eq!(demuxer.tracks()[0].samples, Some(6000));
        let first = demuxer.next_packet().unwrap().unwrap();
        assert_eq!((first.duration, first.data.len()), (Some(4096), 4096 * 3));
        let second = demuxer.next_packet().unwrap().unwrap();
        assert_eq!((second.time, second.offset), (Some(4096), 2048 * 5));
        assert!(demuxer.next_packet().unwrap().is_none());
        demuxer.seek(0, 5001).unwrap();
        assert_eq!(demuxer.next_packet().unwrap().unwrap().time, Some(5000));
    }
}
