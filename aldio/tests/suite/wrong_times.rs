//! Single wrong times of packets next to real gaps.

use std::ops::Range;

use aldio::{
    AudioReader, Control, Problems, ReaderOptions, Result,
    containers::{self, ContainerFormat, Demuxer},
    media::{Packet, Track},
};

use crate::{
    mpeg_damage::{decoded, frames},
    samples::samples,
};

fn file(directory: &str, name: &str) -> Vec<u8> {
    let found = samples(directory).into_iter().find(|sample| sample.name == name);
    found.unwrap_or_else(|| panic!("no sample {name}")).data
}

/// Adds ticks to the times of some packets.
struct Late<'a> {
    inner: Box<dyn Demuxer + 'a>,
    packets: Range<usize>,
    ticks: i64,
    count: usize,
}

impl Demuxer for Late<'_> {
    fn format(&self) -> ContainerFormat {
        self.inner.format()
    }

    fn source_size(&self) -> u64 {
        self.inner.source_size()
    }

    fn tracks(&self) -> &[Track] {
        self.inner.tracks()
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'_>>> {
        let is_late = self.packets.contains(&self.count);
        self.count += 1;
        let ticks = if is_late { self.ticks } else { 0 };
        let packet = self.inner.next_packet()?;
        Ok(packet.map(|packet| Packet {
            time: packet.time.map(|time| time + ticks),
            ..packet
        }))
    }

    fn seek(&mut self, track: u32, time: i64) -> Result<()> {
        self.inner.seek(track, time)
    }

    fn take_problems(&mut self) -> Problems {
        self.inner.take_problems()
    }
}

fn read_late(file: &[u8], packets: Range<usize>, ticks: i64) -> Vec<f32> {
    let demuxer = Late {
        inner: containers::open(file, &Control::default()).unwrap(),
        packets,
        ticks,
        count: 0,
    };
    let mut reader = AudioReader::with_demuxer(Box::new(demuxer), &ReaderOptions::default()).unwrap();
    let mut sound = Vec::new();
    while let Some(block) = reader.next_block().unwrap() {
        sound.extend_from_slice(block.samples);
    }
    sound
}

#[test]
fn only_a_gap_that_the_next_packet_confirms_becomes_silence() {
    const TICKS: i64 = 300;
    let file = file("matroska", "flac.mka");
    let (healthy, _) = decoded(&file);
    let count = frames(&file).len();
    let middle = count / 2;
    let sound = read_late(&file, middle..middle + 1, TICKS);
    assert!(
        sound == healthy,
        "{} of {}, {count} packets",
        sound.len(),
        healthy.len()
    );
    let silence = TICKS as usize * 2;
    for packets in [middle..count, count - 1..count] {
        let sound = read_late(&file, packets, TICKS);
        assert_eq!(sound.len(), healthy.len() + silence);
    }
}

#[test]
fn a_single_late_block_of_matroska_is_no_gap() {
    const MILLISECONDS: i16 = 70;
    /// Time and flags between the number of the track and the sound.
    const HEADER: usize = 3;
    let samples = [
        ("matroska", "flac.mka"),
        ("matroska", "alac.mka"),
        ("webm", "vorbis.webm"),
    ];
    for (directory, name) in samples {
        let file = file(directory, name);
        let (healthy, _) = decoded(&file);
        let places = frames(&file);
        let late = |packets: &[Range<usize>]| {
            let mut file = file.clone();
            for packet in packets {
                let time: &mut [u8; 2] = file[packet.start - HEADER..].first_chunk_mut().unwrap();
                *time = (i16::from_be_bytes(*time) + MILLISECONDS).to_be_bytes();
            }
            decoded(&file)
        };
        let middle = places.len() / 2;
        let (sound, _) = late(&places[middle..=middle]);
        assert!(sound == healthy, "{name}: {} of {}", sound.len(), healthy.len());
        let (sound, _) = late(&places[middle..]);
        assert!(sound.len() > healthy.len(), "{name}");
    }
}

/// Old programs of Apple tell the usual length for the last packet as well, and the end of the sound a little too late.
#[test]
fn a_last_packet_that_is_shorter_than_its_table_tells_is_played() {
    for name in ["alac_s16_stereo.m4a", "flac.mp4"] {
        let file = file("m4a", name);
        let table = file.windows(4).position(|bytes| bytes == b"stts").unwrap();
        let field = |place: usize| u32::from_be_bytes(file[place..place + 4].try_into().unwrap());
        assert_eq!((field(table + 8), field(table + 20)), (2, 1), "{name}");
        let usual = field(table + 16);
        let last = field(table + 24);
        assert!(last < usual / 2);
        let mut longer = file.clone();
        longer[table + 24..table + 28].copy_from_slice(&usual.to_be_bytes());
        // Without a list of edits the table alone tells the end.
        for list in ["elst", "free"] {
            let mut longer = longer.clone();
            if let Some(place) = longer.windows(4).position(|bytes| bytes == b"elst") {
                longer[place..place + 4].copy_from_slice(list.as_bytes());
            }
            assert!(decoded(&longer) == decoded(&file), "{name}, {list}");
        }
    }
}
