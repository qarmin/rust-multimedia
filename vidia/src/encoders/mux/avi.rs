//! AVI: one `movi` list that grows while packets arrive, and the `idx1` index behind it. A file that gets
//! longer than a gigabyte goes on in more RIFF lists with an index each, as version 1.02 of the `OpenDML` AVI extensions
//! describes it.

mod head;

use std::io::{self, Seek, SeekFrom, Write};

use head::{Head, Places, TrackPlaces, head};
pub(super) use head::{holds, texts};

use super::{avc, sound::SoundStream};
use crate::encoders::common::{Codec, EncodedPacket, VideoStream};

const FLAG_KEY: u32 = 0x10;
const CHUNK_HEADER: u64 = 8;
/// Programs that know nothing of `OpenDML` read the first list, and some of them no more than that of it.
const MOST_PART_BYTES: u64 = 1 << 30;
/// Room for the index of the indexes is kept for so many lists.
const MOST_PARTS: usize = 256;
const INDEXES_BYTES: usize = 24 + 16 * MOST_PARTS;
/// In a `WAVEFORMATEX`.
const BYTES_A_SECOND_AT: u64 = 8;
/// Set in the size of an entry of `OpenDML`.
const NOT_KEY: u32 = 1 << 31;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Video,
    Sound,
}

impl Kind {
    const fn chunk(self) -> &'static [u8; 4] {
        match self {
            Self::Video => b"00dc",
            Self::Sound => b"01wb",
        }
    }

    const fn index_chunk(self) -> [u8; 4] {
        match self {
            Self::Video => *b"ix00",
            Self::Sound => *b"ix01",
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    kind: Kind,
    offset: u32,
    size: u32,
    key: bool,
}

/// The RIFF list that is written.
#[derive(Debug, Clone, Copy)]
struct Part {
    riff_at: u64,
    /// Position of the type of the `movi` list, which offsets count from.
    movi_start: u64,
}

/// Where the index of a finished list is.
#[derive(Debug, Clone, Copy)]
struct PartIndex {
    offset: u64,
    size: u32,
    packets: u32,
}

/// A stream of the file and what is written of it.
#[derive(Debug)]
struct Track {
    kind: Kind,
    places: TrackPlaces,
    indexes: Vec<PartIndex>,
    packets: u32,
    bytes: u64,
    largest: u32,
}

impl Track {
    const fn new(kind: Kind, places: TrackPlaces) -> Self {
        Self {
            kind,
            places,
            indexes: Vec::new(),
            packets: 0,
            bytes: 0,
            largest: 0,
        }
    }
}

/// Samples of each channel in a second and in every packet, which the first one tells.
#[derive(Debug, Clone, Copy)]
struct SoundRate {
    second: u32,
    packet: Option<u32>,
}

pub(super) struct AviMuxer<W: Write + Seek> {
    writer: W,
    stream: VideoStream,
    sound: Option<SoundRate>,
    tracks: Vec<Track>,
    /// Of the packets in this part.
    entries: Vec<Entry>,
    part: Part,
    most_part_bytes: u64,
    first_frames: u32,
    places: Places,
    position: u64,
}

fn small(size: u64) -> io::Result<u32> {
    u32::try_from(size).map_err(|_| io::ErrorKind::InvalidInput.into())
}

fn chunk(out: &mut Vec<u8>, id: [u8; 4], body: &[u8]) {
    out.extend_from_slice(&id);
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(body);
    if !body.len().is_multiple_of(2) {
        out.push(0);
    }
}

fn list(out: &mut Vec<u8>, kind: [u8; 4], fill: impl FnOnce(&mut Vec<u8>)) {
    let start = out.len();
    out.extend_from_slice(b"LIST\0\0\0\0");
    out.extend_from_slice(&kind);
    fill(out);
    let size = (out.len() - start - 8) as u32;
    out[start + 4..start + 8].copy_from_slice(&size.to_le_bytes());
}

fn put32(out: &mut Vec<u8>, values: &[u32]) {
    for value in values {
        out.extend_from_slice(&value.to_le_bytes());
    }
}

impl<W: Write + Seek> AviMuxer<W> {
    /// `texts` is the list that [`texts`] makes.
    pub(super) fn new(
        mut writer: W,
        stream: &VideoStream,
        sound: Option<&SoundStream>,
        texts: &[u8],
    ) -> io::Result<Self> {
        let Head {
            bytes,
            places,
            video,
            sound: sound_places,
        } = head(stream, sound, texts);
        writer.write_all(&bytes)?;
        let mut tracks = vec![Track::new(Kind::Video, video)];
        tracks.extend(sound_places.map(|places| Track::new(Kind::Sound, places)));
        Ok(Self {
            writer,
            stream: stream.clone(),
            sound: sound.map(|sound| SoundRate {
                second: sound.sample_rate,
                packet: None,
            }),
            tracks,
            entries: Vec::new(),
            part: Part {
                riff_at: 0,
                movi_start: bytes.len() as u64 - 4,
            },
            most_part_bytes: MOST_PART_BYTES,
            first_frames: 0,
            places,
            position: bytes.len() as u64,
        })
    }

    pub(super) fn write(&mut self, packet: &EncodedPacket) -> io::Result<()> {
        let converted;
        let data = if self.stream.codec == Codec::H264 {
            converted = avc::to_annex_b(&self.stream.codec_config, &packet.data, packet.key);
            &converted
        } else {
            &packet.data
        };
        self.write_chunk(Kind::Video, data, packet.key)
    }

    /// A packet of sound with so many samples of each channel, as many as in all others.
    pub(super) fn write_sound(&mut self, data: &[u8], samples: u32) -> io::Result<()> {
        let rate = self.sound.as_mut().ok_or(io::ErrorKind::InvalidInput)?;
        if samples == 0 || *rate.packet.get_or_insert(samples) != samples {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "AVI needs packets of sound that are equally long",
            ));
        }
        self.write_chunk(Kind::Sound, data, true)
    }

    fn write_chunk(&mut self, kind: Kind, data: &[u8], key: bool) -> io::Result<()> {
        let size = small(data.len() as u64)?;
        if !self.entries.is_empty() && self.position + data.len() as u64 - self.part.riff_at > self.most_part_bytes {
            self.end_part()?;
            self.begin_part()?;
        }
        let offset = small(self.position - self.part.movi_start)?;
        self.writer.write_all(kind.chunk())?;
        self.writer.write_all(&size.to_le_bytes())?;
        self.writer.write_all(data)?;
        let padding = size & 1;
        if padding == 1 {
            self.writer.write_all(&[0])?;
        }
        self.entries.push(Entry {
            kind,
            offset,
            size,
            key,
        });
        if let Some(track) = self.tracks.iter_mut().find(|track| track.kind == kind) {
            track.packets += 1;
            track.bytes += u64::from(size);
            track.largest = track.largest.max(size);
        }
        self.position += CHUNK_HEADER + u64::from(size) + u64::from(padding);
        Ok(())
    }

    /// Starts another RIFF list behind the others.
    fn begin_part(&mut self) -> io::Result<()> {
        const HEAD: &[u8; 24] = b"RIFF\0\0\0\0AVIXLIST\0\0\0\0movi";
        self.writer.write_all(HEAD)?;
        self.part = Part {
            riff_at: self.position,
            movi_start: self.position + HEAD.len() as u64 - 4,
        };
        self.position += HEAD.len() as u64;
        Ok(())
    }

    /// The indexes of this part at the end of its `movi` list, as `OpenDML` has them.
    fn write_part_indexes(&mut self) -> io::Result<()> {
        const KINDS: [u8; 4] = [2, 0, 0, 1];
        for track in &mut self.tracks {
            let entries = self.entries.iter().filter(|entry| entry.kind == track.kind);
            let packets = entries.clone().count() as u32;
            if packets == 0 {
                continue;
            }
            if track.indexes.len() == MOST_PARTS {
                return Err(io::ErrorKind::FileTooLarge.into());
            }
            let mut index = KINDS.to_vec();
            put32(&mut index, &[packets]);
            index.extend_from_slice(track.kind.chunk());
            index.extend_from_slice(&self.part.movi_start.to_le_bytes());
            put32(&mut index, &[0]);
            for entry in entries {
                let flag = if entry.key { 0 } else { NOT_KEY };
                put32(&mut index, &[entry.offset + CHUNK_HEADER as u32, entry.size | flag]);
            }
            let mut whole = Vec::with_capacity(index.len() + CHUNK_HEADER as usize);
            chunk(&mut whole, track.kind.index_chunk(), &index);
            self.writer.write_all(&whole)?;
            track.indexes.push(PartIndex {
                offset: self.position,
                size: whole.len() as u32,
                packets,
            });
            self.position += whole.len() as u64;
        }
        Ok(())
    }

    /// Closes the lists of a part that is not the only one.
    fn end_part(&mut self) -> io::Result<()> {
        self.write_part_indexes()?;
        self.close_lists()
    }

    fn close_lists(&mut self) -> io::Result<()> {
        let movi_size_at = self.part.movi_start - 4;
        let movi_size = small(self.position - self.part.movi_start)?;
        // the old index covers the first part only
        if self.part.riff_at == 0 {
            let mut index = Vec::with_capacity(self.entries.len() * 16);
            for entry in &self.entries {
                index.extend_from_slice(entry.kind.chunk());
                put32(
                    &mut index,
                    &[if entry.key { FLAG_KEY } else { 0 }, entry.offset, entry.size],
                );
            }
            let mut tail = Vec::new();
            chunk(&mut tail, *b"idx1", &index);
            self.writer.write_all(&tail)?;
            self.position += tail.len() as u64;
            let pictures = self.entries.iter().filter(|entry| entry.kind == Kind::Video);
            self.first_frames = pictures.count() as u32;
        }
        self.entries.clear();
        let riff_size = small(self.position - self.part.riff_at - CHUNK_HEADER)?;
        self.patch(self.part.riff_at + 4, &riff_size.to_le_bytes())?;
        self.patch(movi_size_at, &movi_size.to_le_bytes())?;
        self.writer.seek(SeekFrom::Start(self.position))?;
        Ok(())
    }

    fn patch(&mut self, at: u64, bytes: &[u8]) -> io::Result<()> {
        self.writer.seek(SeekFrom::Start(at))?;
        self.writer.write_all(bytes)
    }

    pub(super) fn finish(mut self) -> io::Result<W> {
        if self.tracks.iter().all(|track| track.indexes.is_empty()) {
            self.close_lists()?;
        } else {
            self.end_part()?;
            let tracks = self.tracks.iter().filter(|track| !track.indexes.is_empty());
            let indexes: Vec<_> = tracks.map(index_of_indexes).collect();
            for (place, index) in indexes {
                self.patch(place, &index)?;
            }
        }
        let mut fields = vec![(self.places.first_frames, self.first_frames)];
        for track in &self.tracks {
            fields.push((track.places.length, track.packets));
            fields.push((track.places.buffer, track.largest));
            match (track.kind, self.sound) {
                (Kind::Video, _) => fields.push((self.places.all_frames, track.packets)),
                (
                    Kind::Sound,
                    Some(SoundRate {
                        second,
                        packet: Some(packet),
                    }),
                ) => {
                    let samples = u64::from(track.packets) * u64::from(packet);
                    let bytes = u128::from(track.bytes) * u128::from(second) / u128::from(samples.max(1));
                    fields.push((track.places.scale, packet));
                    fields.push((track.places.format + BYTES_A_SECOND_AT, bytes as u32));
                }
                (Kind::Sound, _) => {}
            }
        }
        let largest = self.tracks.iter().map(|track| track.largest).max().unwrap_or(0);
        fields.push((self.places.buffer, largest));
        for (at, value) in fields {
            self.patch(at, &value.to_le_bytes())?;
        }
        self.writer.seek(SeekFrom::End(0))?;
        self.writer.flush()?;
        Ok(self.writer)
    }
}

/// The list of the indexes of all parts, which takes the room that was kept for it, and that place.
fn index_of_indexes(track: &Track) -> (u64, Vec<u8>) {
    const KINDS: [u8; 4] = [4, 0, 0, 0];
    let mut index = b"indx".to_vec();
    put32(&mut index, &[INDEXES_BYTES as u32]);
    index.extend_from_slice(&KINDS);
    put32(&mut index, &[track.indexes.len() as u32]);
    index.extend_from_slice(track.kind.chunk());
    put32(&mut index, &[0; 3]);
    for part in &track.indexes {
        index.extend_from_slice(&part.offset.to_le_bytes());
        put32(&mut index, &[part.size, part.packets]);
    }
    (track.places.indexes, index)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;
    use crate::encoders::common::FrameDuration;

    fn u32_at(data: &[u8], at: usize) -> usize {
        u32::from_le_bytes(*data[at..].first_chunk().unwrap()) as usize
    }

    fn stream() -> VideoStream {
        VideoStream {
            codec: Codec::Mjpeg,
            width: 32,
            height: 16,
            frame_duration: FrameDuration::new(1, 25),
            codec_config: Vec::new(),
        }
    }

    fn written(most_part_bytes: u64, pictures: u8) -> Vec<u8> {
        let mut muxer = AviMuxer::new(Cursor::new(Vec::new()), &stream(), None, &[]).unwrap();
        muxer.most_part_bytes = most_part_bytes;
        for number in 0..pictures {
            let packet = EncodedPacket {
                data: vec![number + 1; 101],
                key: number % 2 == 0,
                pts: number.into(),
                dts: number.into(),
            };
            muxer.write(&packet).unwrap();
        }
        muxer.finish().unwrap().into_inner()
    }

    #[test]
    fn sound_has_indexes_of_its_own() {
        const SAMPLES: u32 = 1152;
        let sound = SoundStream {
            codec: crate::encoders::mux::SoundCodec::Mp3,
            sample_rate: 48_000,
            channels: 2,
            lead: 0,
            codec_config: Vec::new(),
        };
        let mut muxer = AviMuxer::new(Cursor::new(Vec::new()), &stream(), Some(&sound), &[]).unwrap();
        muxer.most_part_bytes = 100;
        for number in 0..3 {
            let packet = EncodedPacket {
                data: vec![1; 20],
                key: true,
                pts: number,
                dts: number,
            };
            muxer.write(&packet).unwrap();
            muxer.write_sound(&[2; 240], SAMPLES).unwrap();
        }
        muxer.write_sound(&[2; 240], SAMPLES + 1).unwrap_err();
        let file = muxer.finish().unwrap().into_inner();
        let places = |name: &[u8; 4]| -> Vec<usize> {
            let found = file.windows(4).enumerate().filter(|(_, bytes)| bytes == name);
            found.map(|(at, _)| at + 8).collect()
        };
        let indexes = places(b"indx");
        assert_eq!(indexes.len(), 2);
        for (&index, chunk) in indexes.iter().zip([b"ix00", b"ix01"]) {
            // every packet has a list of its own
            assert_eq!(u32_at(&file, index + 4), 3);
            let parts: Vec<usize> = (0..3).map(|part| u32_at(&file, index + 24 + 16 * part) + 8).collect();
            assert_eq!(parts, places(chunk));
        }
        let header = places(b"strh")[1];
        assert_eq!(file[header..header + 4], *b"auds");
        assert_eq!(u32_at(&file, header + 20), SAMPLES as usize);
        assert_eq!(u32_at(&file, header + 32), 3);
        let format = places(b"strf")[1];
        assert_eq!(u32_at(&file, format + 8), 10_000);
    }

    #[test]
    fn a_small_file_is_one_list() {
        let file = written(MOST_PART_BYTES, 3);
        assert_eq!(u32_at(&file, 4) + 8, file.len());
        assert!(!file.windows(4).any(|name| name == b"indx" || name == b"ix00"));
        let index = file.windows(4).rposition(|name| name == b"idx1").unwrap();
        assert_eq!(u32_at(&file, index + 4), 3 * 16);
    }

    #[test]
    fn a_large_file_has_an_index_of_all_parts() {
        const PICTURES: u8 = 5;
        // the head alone is larger than this, so that every picture gets a list of its own
        let file = written(100, PICTURES);
        let (mut at, mut lists) = (0, 0);
        while at < file.len() {
            assert_eq!(file[at..at + 4], *b"RIFF");
            assert_eq!(file[at + 8..at + 12], if lists == 0 { *b"AVI " } else { *b"AVIX" });
            at += 8 + u32_at(&file, at + 4);
            lists += 1;
        }
        assert_eq!((at, lists), (file.len(), usize::from(PICTURES)));
        let index = file.windows(4).position(|name| name == b"indx").unwrap() + 8;
        assert_eq!(u32_at(&file, index + 4), usize::from(PICTURES));
        for number in 0..PICTURES {
            let entry = index + 24 + 16 * usize::from(number);
            let part = u32_at(&file, entry);
            assert_eq!(file[part..part + 4], *b"ix00");
            assert_eq!(u32_at(&file, part + 4) + 8, u32_at(&file, entry + 8));
            let data = u32_at(&file, part + 8 + 12) + u32_at(&file, part + 8 + 24);
            assert_eq!(file[data..data + 101], [number + 1; 101]);
            let size = u32_at(&file, part + 8 + 28);
            assert_eq!(size, if number % 2 == 0 { 0x65 } else { 0x65 | NOT_KEY as usize });
        }
    }
}
