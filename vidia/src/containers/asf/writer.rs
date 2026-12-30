//! Writes an ASF file again: the header is copied but for sizes and times, and the media objects go into new packets.

use std::{borrow::Cow, collections::BTreeMap};

use super::{
    AsfDemuxer,
    header::{
        DATA_BODY, DATA_COUNT_AT, FILE_COUNT_AT, FILE_FLAGS_AT, FILE_ID_AT, FILE_PLAY_TIME_AT, FILE_SEND_TIME_AT,
        FILE_SIZE_AT, Guid, MILLISECONDS, OBJECT_SIZE_AT, TICKS_PER_SECOND, find_file_properties,
    },
    index::KeyPlaces,
};
use crate::{
    containers::{
        Output,
        rewrite::{BoxedWriter, Changes, Details, NewPacket, Rewrite, Writer},
    },
    error::{Error, Result},
};

/// No error correction, several payloads whose lengths take 16 bits, and 16 bits for the length of the padding.
const PACKET_START: [u8; 5] = [0x82, 0, 0, 0x11, 0x5D];
const LONG_PAYLOADS: u8 = 0x80;
/// The start, the length of the padding, two times and the number of payloads.
const PACKET_HEADER: usize = PACKET_START.len() + 2 + 6 + 1;
/// In front of the data of a piece, without the extension.
const PAYLOAD_HEADER: usize = 17;
/// Largest number of payloads that the six bits for it can tell.
const MOST_PAYLOADS: u8 = 63;
/// A smaller piece costs more than it brings.
const SMALLEST_PIECE: usize = 32;
const KEY: u8 = 0x80;

struct AsfWriter<'a> {
    source: AsfDemuxer<'a>,
    duration: Option<f64>,
    packets: Output<'a>,
    count: u64,
    /// The packet under way, how many payloads and bytes it has, and the times of its first and last object.
    packet: Output<'a>,
    payloads: u8,
    times: (u32, u32),
    /// Number of the next object of each stream.
    objects: BTreeMap<u32, u8>,
    /// Of each video.
    keys: BTreeMap<u32, KeyPlaces>,
}

impl AsfDemuxer<'_> {
    fn file_id(&self) -> Guid {
        let header = self.header.rebuilt.as_deref().unwrap_or(self.data);
        find_file_properties(header)
            .and_then(|start| header.get(start + FILE_ID_AT..)?.first_chunk().copied())
            .unwrap_or_default()
    }

    /// The beginning of the new file, whose packets have so many bytes and are followed by that index.
    fn new_header(&self, count: u64, bytes: u64, index: usize, duration: Option<f64>) -> Vec<u8> {
        let stored = || self.data.get(..self.header.data_start + DATA_BODY).map(<[u8]>::to_vec);
        let mut header = self.header.rebuilt.clone().or_else(stored).unwrap_or_default();
        let data_start = header.len().saturating_sub(DATA_BODY);
        let properties = find_file_properties(&header);
        let mut put = |at: usize, value: u64| {
            if let Some(field) = header.get_mut(at..at + size_of::<u64>()) {
                field.copy_from_slice(&value.to_le_bytes());
            }
        };
        put(data_start + DATA_COUNT_AT, count);
        put(data_start + OBJECT_SIZE_AT, DATA_BODY as u64 + bytes);
        let Some(properties) = properties else { return header };
        put(properties + FILE_COUNT_AT, count);
        put(
            properties + FILE_SIZE_AT,
            (data_start + DATA_BODY + index) as u64 + bytes,
        );
        if let Some(seconds) = duration {
            let preroll = self.header.preroll as f64 / f64::from(MILLISECONDS);
            put(
                properties + FILE_PLAY_TIME_AT,
                ((seconds + preroll) * TICKS_PER_SECOND) as u64,
            );
            put(properties + FILE_SEND_TIME_AT, (seconds * TICKS_PER_SECOND) as u64);
        }
        if let Some(flags) = header.get_mut(properties + FILE_FLAGS_AT) {
            const BROADCAST: u8 = 1;
            const SEEKABLE: u8 = 1 << 1;
            *flags &= !BROADCAST;
            if index > 0 {
                *flags |= SEEKABLE;
            }
        }
        header
    }
}

impl AsfWriter<'_> {
    const fn free(&self) -> usize {
        (self.source.header.packet_size - PACKET_HEADER).saturating_sub(self.packet.len() as usize)
    }

    fn finish_packet(&mut self) {
        if self.payloads == 0 {
            return;
        }
        let free = self.free();
        let (first, last) = self.times;
        let duration = u16::try_from(last.saturating_sub(first)).unwrap_or(u16::MAX);
        self.packets.push(&PACKET_START);
        self.packets.push(&(free as u16).to_le_bytes());
        self.packets.push(&first.to_le_bytes());
        self.packets.push(&duration.to_le_bytes());
        self.packets.push(&[LONG_PAYLOADS | self.payloads]);
        let packet = std::mem::replace(&mut self.packet, Output::new(self.source.data));
        self.packets.append(packet);
        self.packets.push(&vec![0; free]);
        self.payloads = 0;
        self.count += 1;
    }
}

impl<'a> Writer<'a> for AsfWriter<'a> {
    fn add(&mut self, packet: NewPacket<'a>) -> Result<()> {
        let extension = &packet.details.extras;
        let header = PAYLOAD_HEADER + extension.len();
        let time = packet.pts.or(packet.dts).unwrap_or(0).max(0);
        let shown = u32::try_from(time + self.source.header.preroll).unwrap_or(u32::MAX);
        let sent = u32::try_from(time).unwrap_or(u32::MAX).max(self.times.1);
        let object = self.objects.entry(packet.track).or_default();
        let number = std::mem::replace(object, object.wrapping_add(1));
        let size = packet.data.len();
        let mut done = 0;
        if let Some(keys) = self.keys.get_mut(&packet.track) {
            keys.reach(shown);
        }
        while done < size {
            let is_full = self.free() < header + SMALLEST_PIECE.min(size - done);
            if self.payloads == MOST_PAYLOADS || is_full {
                self.finish_packet();
            }
            let length = self.free().saturating_sub(header).min(size - done);
            if length == 0 {
                return Err(Error::Unsupported("ASF with such small packets".to_owned()));
            }
            if self.payloads == 0 {
                self.times.0 = sent;
            }
            self.times.1 = sent;
            self.payloads += 1;
            if packet.key
                && let Some(keys) = self.keys.get_mut(&packet.track)
            {
                keys.add(done == 0, shown, self.count);
            }
            let mark = if packet.key { KEY } else { 0 };
            self.packet.push(&[packet.track as u8 & !KEY | mark, number]);
            self.packet.push(&(done as u32).to_le_bytes());
            self.packet.push(&[(2 * size_of::<u32>() + extension.len()) as u8]);
            self.packet.push(&(size as u32).to_le_bytes());
            self.packet.push(&shown.to_le_bytes());
            self.packet.push(extension);
            self.packet.push(&(length as u16).to_le_bytes());
            let piece = done..done + length;
            self.packet.add(match &packet.data {
                Cow::Borrowed(data) => Cow::Borrowed(data.get(piece).unwrap_or_default()),
                Cow::Owned(data) => Cow::Owned(data.get(piece).unwrap_or_default().to_vec()),
            });
            done += length;
        }
        Ok(())
    }

    fn finish(mut self: Box<Self>) -> Result<Output<'a>> {
        self.finish_packet();
        let file_id = self.source.file_id();
        let indexes: Option<Vec<_>> = self.keys.values().map(|keys| keys.index(file_id)).collect();
        // which index belongs to which video is told by their order alone
        let index = indexes.unwrap_or_default().concat();
        let mut output = Output::new(self.source.data);
        let bytes = self.packets.len();
        output.push(&self.source.new_header(self.count, bytes, index.len(), self.duration));
        output.append(self.packets);
        output.push(&index);
        Ok(output)
    }
}

impl<'a> Rewrite<'a> for AsfDemuxer<'a> {
    #[cfg(feature = "repair")]
    fn has_padding(&self) -> bool {
        true
    }

    #[cfg(feature = "edit")]
    fn begin_at(&mut self, begin: crate::containers::rewrite::Begin) -> Result<bool> {
        crate::containers::Demuxer::seek(self, begin.track, begin.pts)?;
        self.selected = None;
        Ok(true)
    }

    fn writer(&self, changes: &Changes) -> Result<BoxedWriter<'a>> {
        if self.header.packet_size <= PACKET_HEADER || u16::try_from(self.header.packet_size).is_err() {
            return Err(Error::Unsupported("ASF with packets of this size".to_owned()));
        }
        let videos = self.info.tracks.iter().filter(|track| track.video().is_some());
        Ok(Box::new(AsfWriter {
            source: self.clone(),
            duration: changes.duration(),
            packets: Output::new(self.data),
            count: 0,
            packet: Output::new(self.data),
            payloads: 0,
            times: (0, 0),
            objects: BTreeMap::new(),
            keys: videos.map(|track| (track.id, KeyPlaces::default())).collect(),
        }))
    }

    #[cfg(feature = "convert")]
    fn stream_format(&self, track: u32) -> Option<Vec<u8>> {
        let mut formats = self.header.formats.iter();
        formats.find(|(id, _)| *id == track).map(|(_, format)| format.clone())
    }

    #[cfg(feature = "convert")]
    fn label(&self, track: u32) -> crate::containers::convert::Label {
        self.header.labels.of(track)
    }

    #[cfg(feature = "convert")]
    fn story(&self) -> crate::containers::convert::Story {
        self.header.story.clone()
    }

    /// The part of the repeated data that only the header explains.
    fn last_details(&self) -> Details {
        Details {
            end: None,
            extras: self.last_extension.to_vec(),
        }
    }
}
