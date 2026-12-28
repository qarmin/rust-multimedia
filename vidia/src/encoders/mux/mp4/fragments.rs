//! MP4 in fragments: a movie box without samples in front, then pictures and sound in pieces that describe themselves.

use std::{
    io::{self, Write},
    mem,
};

use super::{
    BOX_HEADER, Sample, TRACK_ID, delay_of, full_box, movie, put32,
    sound::{SOUND_TRACK_ID, SoundTrack},
    write_box,
};
use crate::encoders::{
    common::{EncodedPacket, VideoStream},
    mux::sound::SoundStream,
};

/// With `iso6` for the time of a fragment in it.
const FTYP: &[u8] = b"iso6\0\0\x02\0iso6iso5mp41";
/// A fragment begins with every key picture, and where it would become larger than this.
const MOST_PICTURES: usize = 250;
const MOST_BYTES: usize = 32 << 20;

/// Offsets count from the start of the `moof`.
const DEFAULT_BASE_IS_MOOF: u32 = 0x2_0000;
const VERSION_1: u32 = 1 << 24;
/// The run tells where its data is, and the size, the flags and the delay of every sample.
const RUN_FLAGS: u32 = 0x1 | 0x200 | 0x400 | 0x800;
/// The same for the length and the size of every packet of sound.
const SOUND_RUN_FLAGS: u32 = 0x1 | 0x100 | 0x200;
/// Depends on no other sample.
const KEY_SAMPLE: u32 = 0x0200_0000;
/// Depends on others and is no place to begin at.
const OTHER_SAMPLE: u32 = 0x0101_0000;

/// A fragment that begins with a key picture, for the index at the end.
struct Entry {
    time: u64,
    offset: u64,
}

struct Sound {
    /// Without samples, for the movie box.
    track: SoundTrack,
    /// Length and size of the packets of the fragment that is not written yet.
    packets: Vec<[u32; 2]>,
    data: Vec<u8>,
    /// Samples of each channel in the fragments before.
    written: u64,
}

/// Samples of one track in a fragment.
struct Run<'r> {
    track: u32,
    start: u64,
    flags: u32,
    /// What it says about each sample.
    entries: &'r [u8],
    count: usize,
    data: &'r [u8],
}

pub(crate) struct FragmentedMuxer<W: Write> {
    writer: W,
    stream: VideoStream,
    /// Pictures of the fragment that is not written yet. Their offsets are not used.
    samples: Vec<Sample>,
    data: Vec<u8>,
    sound: Option<Sound>,
    /// The last box of `moov`.
    user_data: Vec<u8>,
    /// Pictures in the fragments before.
    written: u64,
    fragments: u32,
    entries: Vec<Entry>,
    position: u64,
}

impl Sound {
    /// What waits, and where it begins.
    fn take(&mut self) -> (Vec<[u32; 2]>, Vec<u8>, u64) {
        let packets = mem::take(&mut self.packets);
        let start = self.written;
        self.written += packets.iter().map(|&[length, _]| u64::from(length)).sum::<u64>();
        (packets, mem::take(&mut self.data), start)
    }
}

impl<W: Write> FragmentedMuxer<W> {
    /// Nothing is written before the first picture, whose delay the movie box has to tell.
    pub(crate) fn new(writer: W, stream: &VideoStream, sound: Option<&SoundStream>, user_data: Vec<u8>) -> Self {
        Self {
            writer,
            stream: stream.clone(),
            samples: Vec::new(),
            data: Vec::new(),
            sound: sound.map(|stream| Sound {
                track: SoundTrack::new(stream.clone()),
                packets: Vec::new(),
                data: Vec::new(),
                written: 0,
            }),
            user_data,
            written: 0,
            fragments: 0,
            entries: Vec::new(),
            position: 0,
        }
    }

    pub(crate) fn write(&mut self, packet: &EncodedPacket) -> io::Result<()> {
        let sample = Sample {
            offset: 0,
            size: u32::try_from(packet.data.len()).map_err(|_| io::ErrorKind::InvalidInput)?,
            key: packet.key,
            delay: delay_of(packet)?,
        };
        if self.position == 0 {
            self.begin(sample.delay)?;
        }
        let is_full = self.samples.len() >= MOST_PICTURES || self.data.len() + packet.data.len() > MOST_BYTES;
        if (packet.key || is_full) && !self.samples.is_empty() {
            self.write_fragment()?;
        }
        self.samples.push(sample);
        self.data.extend_from_slice(&packet.data);
        Ok(())
    }

    /// A packet of sound with so many samples of each channel. It waits for the next key picture.
    pub(crate) fn write_sound(&mut self, data: &[u8], samples: u32) -> io::Result<()> {
        let has_begun = self.position > 0;
        let sound = self.sound.as_mut().ok_or(io::ErrorKind::InvalidInput)?;
        let size = u32::try_from(data.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
        sound.packets.push([samples, size]);
        sound.data.extend_from_slice(data);
        if has_begun && sound.data.len() > MOST_BYTES {
            self.write_fragment()?;
        }
        Ok(())
    }

    fn put(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.writer.write_all(bytes)?;
        self.position += bytes.len() as u64;
        Ok(())
    }

    fn begin(&mut self, first_delay: u32) -> io::Result<()> {
        let mut head = Vec::new();
        write_box(&mut head, *b"ftyp", |out| out.extend_from_slice(FTYP));
        let sound = self.sound.as_ref().map(|sound| &sound.track);
        movie(&mut head, &self.stream, &[], first_delay, false, sound, |moov| {
            write_box(moov, *b"mvex", |out| {
                full_box(out, *b"trex", 0, |out| {
                    put32(out, &[TRACK_ID, 1, self.stream.frame_duration.numerator, 0, 0]);
                });
                if sound.is_some() {
                    full_box(out, *b"trex", 0, |out| {
                        put32(out, &[SOUND_TRACK_ID, 1, 0, 0, KEY_SAMPLE]);
                    });
                }
            });
            moov.extend_from_slice(&self.user_data);
        });
        self.put(&head)
    }

    fn write_fragment(&mut self) -> io::Result<()> {
        let samples = mem::take(&mut self.samples);
        let delta = self.stream.frame_duration.numerator;
        let ticks = u64::from(delta);
        if let Some(first) = samples.first().filter(|first| first.key) {
            self.entries.push(Entry {
                time: (self.written + u64::from(first.delay)) * ticks,
                offset: self.position,
            });
        }
        let mut entries = Vec::new();
        for sample in &samples {
            let flags = if sample.key { KEY_SAMPLE } else { OTHER_SAMPLE };
            put32(&mut entries, &[sample.size, flags, sample.delay * delta]);
        }
        let data = mem::take(&mut self.data);
        let mut runs = Vec::new();
        if !samples.is_empty() {
            runs.push(Run {
                track: TRACK_ID,
                start: self.written * ticks,
                flags: RUN_FLAGS,
                entries: &entries,
                count: samples.len(),
                data: &data,
            });
        }
        let (packets, sound_data, start) = self.sound.as_mut().map_or_else(Default::default, Sound::take);
        let mut entries_of_sound = Vec::new();
        for packet in &packets {
            put32(&mut entries_of_sound, packet);
        }
        if !packets.is_empty() {
            runs.push(Run {
                track: SOUND_TRACK_ID,
                start,
                flags: SOUND_RUN_FLAGS,
                entries: &entries_of_sound,
                count: packets.len(),
                data: &sound_data,
            });
        }
        if runs.is_empty() {
            return Ok(());
        }
        self.fragments += 1;
        let mut head = description(self.fragments, &runs);
        let length = data.len() + sound_data.len() + BOX_HEADER;
        put32(
            &mut head,
            &[u32::try_from(length).map_err(|_| io::ErrorKind::InvalidInput)?],
        );
        head.extend_from_slice(b"mdat");
        self.put(&head)?;
        for run in &runs {
            self.put(run.data)?;
        }
        self.written += samples.len() as u64;
        // what is written so far can be played even when nothing follows
        self.writer.flush()
    }

    pub(crate) fn finish(mut self) -> io::Result<W> {
        if self.position == 0 {
            self.begin(0)?;
        }
        self.write_fragment()?;
        let index = index(&self.entries);
        self.put(&index)?;
        self.writer.flush()?;
        Ok(self.writer)
    }
}

/// `moof` for samples that follow in the next box, those of one track behind those of the other.
fn description(number: u32, runs: &[Run<'_>]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut places_of_offsets = Vec::new();
    write_box(&mut out, *b"moof", |moof| {
        full_box(moof, *b"mfhd", 0, |out| put32(out, &[number]));
        for run in runs {
            write_box(moof, *b"traf", |traf| {
                full_box(traf, *b"tfhd", DEFAULT_BASE_IS_MOOF, |out| put32(out, &[run.track]));
                full_box(traf, *b"tfdt", VERSION_1, |out| {
                    out.extend_from_slice(&run.start.to_be_bytes());
                });
                full_box(traf, *b"trun", run.flags, |out| {
                    put32(out, &[run.count as u32]);
                    places_of_offsets.push(out.len());
                    put32(out, &[0]);
                    out.extend_from_slice(run.entries);
                });
            });
        }
    });
    let mut data = out.len() + BOX_HEADER;
    for (place, run) in places_of_offsets.into_iter().zip(runs) {
        out[place..place + 4].copy_from_slice(&(data as u32).to_be_bytes());
        data += run.data.len();
    }
    out
}

/// `mfra`: where the fragments with key pictures are, for players that jump.
fn index(entries: &[Entry]) -> Vec<u8> {
    const NUMBERS_OF_ONE_BYTE: u32 = 0;
    const SIZE_OF_LAST_BOX: usize = 16;
    let mut out = Vec::new();
    write_box(&mut out, *b"mfra", |mfra| {
        full_box(mfra, *b"tfra", VERSION_1, |out| {
            put32(out, &[TRACK_ID, NUMBERS_OF_ONE_BYTE, entries.len() as u32]);
            for entry in entries {
                out.extend_from_slice(&entry.time.to_be_bytes());
                out.extend_from_slice(&entry.offset.to_be_bytes());
                // the first run in the first part, and the first sample in it
                out.extend_from_slice(&[1, 1, 1]);
            }
        });
        // it tells the size of the box around it, so that it is found from the end
        let whole = (mfra.len() + SIZE_OF_LAST_BOX) as u32;
        full_box(mfra, *b"mfro", 0, |out| put32(out, &[whole]));
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoders::{
        common::{Codec, FrameDuration},
        mux::sound::SoundCodec,
    };

    fn number(data: &[u8], at: usize) -> usize {
        u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize
    }

    /// Kind, start and size of the boxes at the top.
    fn boxes(data: &[u8]) -> Vec<([u8; 4], usize, usize)> {
        let mut found = Vec::new();
        let mut at = 0;
        while at < data.len() {
            let size = number(data, at);
            found.push((data[at + 4..at + 8].try_into().unwrap(), at, size));
            at += size;
        }
        assert_eq!(at, data.len());
        found
    }

    fn file(pictures: usize, key_interval: usize) -> Vec<u8> {
        let stream = VideoStream {
            codec: Codec::Mjpeg,
            width: 64,
            height: 48,
            frame_duration: FrameDuration::new(1, 25),
            codec_config: Vec::new(),
        };
        let mut muxer = FragmentedMuxer::new(Vec::new(), &stream, None, Vec::new());
        for index in 0..pictures {
            let packet = EncodedPacket {
                pts: index as i64,
                dts: index as i64,
                key: index % key_interval == 0,
                data: vec![index as u8; 3],
            };
            muxer.write(&packet).unwrap();
        }
        muxer.finish().unwrap()
    }

    #[test]
    fn every_key_picture_begins_a_fragment() {
        let data = file(5, 2);
        let boxes = boxes(&data);
        let kinds: Vec<_> = boxes.iter().map(|&(kind, ..)| kind).collect();
        let wanted = [
            b"ftyp", b"moov", b"moof", b"mdat", b"moof", b"mdat", b"moof", b"mdat", b"mfra",
        ];
        assert!(kinds.iter().eq(wanted));
        for &[(_, moof, _), (_, mdat, _)] in boxes[2..8].as_chunks().0 {
            let run = data[moof..mdat].windows(4).position(|kind| kind == b"trun").unwrap() + moof;
            // behind the kind, the flags and the number of samples
            assert_eq!(moof + number(&data, run + 12), mdat + BOX_HEADER);
        }
        let last = number(&data, data.len() - 4);
        assert_eq!(last, boxes[8].2);
        // the third entry of the index, in front of the numbers and the last box
        let entry = data.len() - 16 - 19;
        assert_eq!(number(&data, entry + 12), boxes[6].1);
    }

    #[test]
    fn long_groups_are_divided() {
        let data = file(MOST_PICTURES + 1, usize::MAX);
        let fragments = boxes(&data).iter().filter(|(kind, ..)| kind == b"moof").count();
        assert_eq!(fragments, 2);
    }

    #[test]
    fn sound_lies_behind_the_pictures_of_its_fragment() {
        let stream = VideoStream {
            codec: Codec::Mjpeg,
            width: 64,
            height: 48,
            frame_duration: FrameDuration::new(1, 25),
            codec_config: Vec::new(),
        };
        let sound = SoundStream {
            codec: SoundCodec::Mp3,
            sample_rate: 48_000,
            channels: 2,
            lead: 0,
            codec_config: Vec::new(),
        };
        let mut muxer = FragmentedMuxer::new(Vec::new(), &stream, Some(&sound), Vec::new());
        // sound may come first
        for index in 0..3 {
            muxer.write_sound(&[100 + index; 5], 1152).unwrap();
            let packet = EncodedPacket {
                pts: index.into(),
                dts: index.into(),
                key: true,
                data: vec![index; 3],
            };
            muxer.write(&packet).unwrap();
        }
        muxer.write_sound(&[103; 5], 1152).unwrap();
        let data = muxer.finish().unwrap();
        let boxes = boxes(&data);
        let fragments: Vec<_> = boxes.iter().filter(|(kind, ..)| kind == b"moof").collect();
        assert_eq!(fragments.len(), 3);
        let mut first = 100;
        for &&(_, start, size) in &fragments {
            let head = &data[start..start + size];
            let runs = (0..size - 4).filter(|&at| head[at..].starts_with(b"trun"));
            for run in runs {
                let is_sound = number(head, run + 4) == SOUND_RUN_FLAGS as usize;
                let place = start + number(head, run + 12);
                if is_sound {
                    assert_eq!(data[place..place + 5], [first; 5]);
                    first += number(head, run + 8) as u8;
                } else {
                    assert!(data[place] < 3);
                }
            }
        }
        assert_eq!(first, 104);
    }
}
