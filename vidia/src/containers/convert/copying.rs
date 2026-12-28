//! The packets of a video on their way into another container.

use std::borrow::Cow;

use super::{
    cropping::Cropping,
    own_names::{with_atom, without_atom},
    records,
};
#[cfg(feature = "av1")]
use crate::codecs::av1_sequence;
use crate::{
    codecs::parameters,
    containers::rewrite::NewPacket,
    decoders::common::nal::{Framing, NalUnits},
    error::{Error, Result},
    media::VideoCodec,
};

/// How a packet becomes one of the new container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Repacking {
    None,
    /// Start codes become lengths, and these parameter sets are left out as the container has them.
    Lengths {
        sets: Vec<Vec<u8>>,
        /// Whether the stream had others since, which these may have to replace again.
        has_others: bool,
    },
    /// Two pictures in one packet get one each.
    Unpack,
    /// Units that begin a packet of AV1 outside of containers.
    #[cfg(feature = "av1")]
    WithoutDelimiters,
    /// Frames of `ProRes` lose their size and name.
    WithoutAtom,
    WithAtom,
}

/// When the picture of a packet is shown, in ticks of the old track that count from the start of the new file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Shown {
    /// `None` for a packet without a picture of its own.
    pub(crate) pts: Option<i64>,
    /// For a second one in the packet.
    pub(crate) packed: Option<i64>,
}

const H264_SETS: [u8; 2] = [7, 8];

const HEVC_SETS: [u8; 3] = [32, 33, 34];

/// The type of a unit of H.264 or HEVC.
pub(super) fn unit_type(codec: VideoCodec, unit: &[u8]) -> u8 {
    let header = unit.first().copied().unwrap_or(0);
    if codec == VideoCodec::H264 {
        header & 0x1F
    } else {
        header >> 1 & 0x3F
    }
}

/// The types of units that the records of the containers hold.
pub(super) const fn set_types(codec: VideoCodec) -> &'static [u8] {
    match codec {
        VideoCodec::H264 => &H264_SETS,
        _ => &HEVC_SETS,
    }
}

/// The packet with the parameter sets of a record in front of its first picture.
fn with_sets<'a>(codec: VideoCodec, record: &[u8], data: Cow<'a, [u8]>) -> Cow<'a, [u8]> {
    let delimiter = if codec == VideoCodec::H264 { 9 } else { 35 };
    let Some((length_bytes, sets)) = records::sets(codec, record) else {
        return data;
    };
    let framing = Framing::Length(length_bytes);
    let mut units = NalUnits::new(&data, framing, 0)
        .flatten()
        .map(|(_, unit)| unit)
        .peekable();
    let mut new = Vec::with_capacity(data.len() + record.len());
    // it has to stay the first unit
    if let Some(unit) = units.next_if(|unit| unit_type(codec, unit) == delimiter) {
        framing.append(unit, &mut new);
    }
    for unit in sets.into_iter().chain(units) {
        framing.append(unit, &mut new);
    }
    Cow::Owned(new)
}

/// Changes the packets one after another.
pub(crate) struct Copying {
    pub(super) repacking: Repacking,
    pub(super) codec: VideoCodec,
    pub(super) shown: std::vec::IntoIter<Shown>,
    pub(super) decoded: std::vec::IntoIter<i64>,
    pub(super) has_decoding_times: bool,
    pub(super) old_config: Vec<u8>,
    /// Of the new file.
    pub(super) config: Vec<u8>,
    pub(super) cropping: Option<Cropping>,
    /// A record of the old file that is not the one of the new file, or was not at some time.
    pub(super) other_settings: Option<Vec<u8>>,
}

impl Copying {
    /// The packets of the new file for one of the old file.
    pub(crate) fn next<'a>(&mut self, packet: NewPacket<'a>) -> Result<Vec<NewPacket<'a>>> {
        let shown = self.shown.next().unwrap_or(Shown {
            pts: packet.pts,
            packed: None,
        });
        let changes = packet.config.map_or(Ok(false), |config| self.change_settings(config))?;
        let Some(pts) = shown.pts else {
            return Ok(Vec::new());
        };
        let (first, second) = self.repacked(packet.data);
        let first = match &self.cropping {
            Some(cropping) => cropping.packet(first, &self.config)?,
            None => first,
        };
        let first = match &self.other_settings {
            // whoever seeks may have seen other ones before
            Some(record) if changes || packet.key => with_sets(self.codec, record, first),
            _ => first,
        };
        let mut packets = vec![self.placed(packet.track, pts, packet.key, first)];
        if let Some((pts, data)) = shown.packed.zip(second) {
            packets.push(self.placed(packet.track, pts, false, Cow::Owned(data)));
        }
        Ok(packets)
    }

    /// Whether the settings in force become others. The new file describes the video once, so H.264 and HEVC get them in
    /// the stream.
    fn change_settings(&mut self, config: Vec<u8>) -> Result<bool> {
        let current = self.other_settings.as_ref().unwrap_or(&self.old_config);
        if config == *current {
            return Ok(false);
        }
        let [old, new] = [current, &config].map(|record| records::sets(self.codec, record));
        let is_possible = self.cropping.is_none()
            && self.repacking == Repacking::None
            && old
                .zip(new)
                .is_some_and(|((old_length, _), (new_length, _))| old_length == new_length);
        if !is_possible {
            return Err(Error::Unsupported(
                "copying a video that changes its settings".to_owned(),
            ));
        }
        self.other_settings = Some(config);
        Ok(true)
    }

    /// A packet that is not from the old file, in the place of the next one.
    #[cfg(feature = "smart-cut")]
    pub(crate) fn insert(&mut self, track: u32, key: bool, data: Vec<u8>) -> Option<NewPacket<'static>> {
        let pts = self.shown.next()?.pts?;
        Some(self.placed(track, pts, key, Cow::Owned(data)))
    }

    /// When the next picture is shown.
    #[cfg(feature = "smart-cut")]
    pub(crate) fn next_time(&self) -> Option<i64> {
        self.shown.as_slice().first()?.pts
    }

    fn placed<'a>(&mut self, track: u32, pts: i64, key: bool, data: Cow<'a, [u8]>) -> NewPacket<'a> {
        let decoded = self.decoded.next().unwrap_or(pts);
        let shown = if self.has_decoding_times { decoded } else { pts };
        let mut new = super::plain_packet(track, shown, data);
        new.key = key;
        new.dts = Some(decoded.min(shown));
        new
    }

    fn repacked<'a>(&mut self, data: Cow<'a, [u8]>) -> (Cow<'a, [u8]>, Option<Vec<u8>>) {
        match &mut self.repacking {
            Repacking::None => (data, None),
            Repacking::WithoutAtom => (without_atom(data), None),
            Repacking::WithAtom => (with_atom(data), None),
            Repacking::Lengths { sets, has_others } => {
                let types = set_types(self.codec);
                let mut new = Vec::with_capacity(data.len() + records::LENGTH_BYTES);
                let units = NalUnits::new(&data, Framing::StartCodes, 0).flatten();
                for (_, unit) in units {
                    if types.contains(&unit_type(self.codec, unit)) {
                        let is_known = sets.iter().any(|set| set == unit);
                        *has_others |= !is_known;
                        if is_known && !*has_others {
                            continue;
                        }
                    }
                    Framing::Length(records::LENGTH_BYTES).append(unit, &mut new);
                }
                (Cow::Owned(new), None)
            }
            #[cfg(feature = "av1")]
            Repacking::WithoutDelimiters => {
                let kept = av1_sequence::without_delimiter(&data).len();
                let start = data.len() - kept;
                let data = match data {
                    Cow::Borrowed(data) => Cow::Borrowed(data.get(start..).unwrap_or(data)),
                    Cow::Owned(mut data) => {
                        data.drain(..start);
                        Cow::Owned(data)
                    }
                };
                (data, None)
            }
            Repacking::Unpack => {
                let first = parameters::packed_picture_test(self.codec).and_then(|test| test(&data));
                let length = first.map(<[u8]>::len);
                let second = length.and_then(|length| data.get(length..)).map(<[u8]>::to_vec);
                let first = match (length, data) {
                    (None, data) => data,
                    (Some(length), Cow::Borrowed(data)) => Cow::Borrowed(data.get(..length).unwrap_or(data)),
                    (Some(length), Cow::Owned(mut data)) => {
                        data.truncate(length);
                        Cow::Owned(data)
                    }
                };
                let first = parameters::without_packing_note(&first).map_or(first, Cow::Owned);
                (first, second)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copying(repacking: Repacking) -> Copying {
        Copying {
            repacking,
            codec: VideoCodec::H264,
            shown: Vec::new().into_iter(),
            decoded: Vec::new().into_iter(),
            has_decoding_times: false,
            old_config: Vec::new(),
            config: Vec::new(),
            cropping: None,
            other_settings: None,
        }
    }

    #[test]
    fn other_settings_go_into_the_stream() {
        const DELIMITER: &[u8] = &[9, 0xF0];
        const SLICE: &[u8] = &[0x41, 0x9A];
        const SEQUENCE: &[u8] = &[0x67, 0x42, 0xC0, 0x0A];
        const PICTURES: [&[u8]; 2] = [&[0x68, 1], &[0x68, 2]];
        let framing = Framing::Length(records::LENGTH_BYTES);
        let [old, new] = PICTURES.map(|picture| records::avc_record(&[SEQUENCE], &[picture]).unwrap());
        let mut copying = copying(Repacking::None);
        copying.old_config.clone_from(&old);
        let mut units = |config: Option<&Vec<u8>>, key: bool| {
            let mut data = Vec::new();
            for unit in [DELIMITER, SLICE] {
                framing.append(unit, &mut data);
            }
            let packet = NewPacket {
                key,
                config: config.cloned(),
                ..super::super::plain_packet(1, 0, Cow::Owned(data))
            };
            let packet = copying.next(packet).unwrap().remove(0);
            let units = NalUnits::new(&packet.data, framing, 0).flatten();
            units.map(|(_, unit)| unit.to_vec()).collect::<Vec<_>>()
        };
        assert_eq!(units(Some(&old), true), [DELIMITER, SLICE]);
        assert_eq!(units(Some(&new), true), [DELIMITER, SEQUENCE, PICTURES[1], SLICE]);
        assert_eq!(units(None, false), [DELIMITER, SLICE]);
        assert_eq!(units(None, true), [DELIMITER, SEQUENCE, PICTURES[1], SLICE]);
        assert_eq!(units(Some(&old), false), [DELIMITER, SEQUENCE, PICTURES[0], SLICE]);
    }

    #[test]
    fn parameter_sets_stay_once_others_replaced_them() {
        const FIRST: &[u8] = &[0x68, 1];
        const SECOND: &[u8] = &[0x68, 2];
        const SLICE: &[u8] = &[0x41, 0x9A];
        let mut copying = copying(Repacking::Lengths {
            sets: vec![FIRST.to_vec()],
            has_others: false,
        });
        let mut kept = |set: &[u8]| {
            let packet = [&[0, 0, 1], set, &[0, 0, 1], SLICE].concat();
            let (new, _) = copying.repacked(Cow::Owned(packet));
            let units = NalUnits::new(&new, Framing::Length(records::LENGTH_BYTES), 0).flatten();
            units.map(|(_, unit)| unit.to_vec()).collect::<Vec<_>>()
        };
        assert_eq!(kept(FIRST), [SLICE]);
        assert_eq!(kept(SECOND), [SECOND, SLICE]);
        assert_eq!(kept(FIRST), [FIRST, SLICE]);
    }
}
