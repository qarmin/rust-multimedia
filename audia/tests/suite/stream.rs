//! Sources that can only be read forward and do not tell their length.

use std::io::{self, Read};

use audia::{AudioReader, ErrorKind, ReaderOptions, StreamSource, containers::ContainerFormat, decode, probe};

use crate::samples::{Sample, samples};

const DIRECTORIES: [&str; 24] = [
    "wav",
    "au",
    "flac",
    "mpeg",
    "aac",
    "ac3",
    "vorbis",
    "opus",
    "oggflac",
    "speex",
    "chain",
    "matroska",
    "webm",
    "mpegts",
    "m4a",
    "mp4",
    "mp4_opus",
    "flv",
    "flv_lossy",
    "flv_new",
    "flv_new_lossy",
    "flv_new_opus",
    "wav_frames",
    "wav_aac",
];

/// Hands out a few bytes at once, as a network does.
struct Drops<'a>(&'a [u8]);

impl Read for Drops<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        const MOST: usize = 700;
        let len = self.0.len().min(out.len()).min(MOST);
        let (now, later) = self.0.split_at(len);
        out[..len].copy_from_slice(now);
        self.0 = later;
        Ok(len)
    }
}

fn sound(source: impl audia::Source, what: &str) -> Vec<f32> {
    let decoded = decode(source, &ReaderOptions::default());
    decoded.unwrap_or_else(|error| panic!("{what}: {error}")).samples
}

fn sample(directory: &str, name: &str) -> Sample {
    let found = samples(directory).into_iter().find(|sample| sample.name == name);
    found.unwrap_or_else(|| panic!("no {name}"))
}

/// Such MP4 is refused, because its sound cannot be found without the end.
fn has_description_behind(data: &[u8], format: ContainerFormat) -> bool {
    let place = |name: &[u8; 4]| data.windows(name.len()).position(|bytes| bytes == name);
    format == ContainerFormat::Mp4 && place(b"moov") > place(b"mdat")
}

/// The usual kind for the web, and one in fragments that does not tell its length.
#[test]
fn mp4_is_read_from_a_stream() {
    for (directory, name) in [("mp4", "aac_mono_8000.m4a"), ("m4a", "flac_fragments.mp4")] {
        let sample = sample(directory, name);
        assert!(!has_description_behind(&sample.data, ContainerFormat::Mp4), "{name}");
        let whole = sound(sample.data.as_slice(), name);
        let options = ReaderOptions::default();
        let mut reader = AudioReader::new(StreamSource::new(Drops(&sample.data)), &options).unwrap();
        let channels = usize::from(reader.track().channels.count());
        let mut found = Vec::new();
        while let Some(block) = reader.next_block().unwrap() {
            found.extend_from_slice(block.samples);
        }
        assert!(found == whole, "{name}");
        assert!(reader.problems().is_empty(), "{name}");

        // Into a fragment that was not read before.
        let place = whole.len() / channels * 3 / 4;
        let mut reader = AudioReader::new(StreamSource::new(Drops(&sample.data)), &options).unwrap();
        reader.seek(place as u64).unwrap();
        let block = reader.next_block().unwrap().unwrap();
        let start = place * channels;
        assert_eq!(block.samples, &whole[start..start + block.samples.len()], "{name}");
    }
}

/// Missing bytes, a wrong name and a wrong length of a box end nothing, as in a file.
#[test]
fn damaged_fragments_of_a_stream_sound_like_the_file() {
    for (directory, name) in [("mp4", "aac_fragments.m4a"), ("m4a", "flac_fragments.mp4")] {
        let healthy = sample(directory, name).data;
        let compare = |damaged: &[u8], what: &str| {
            let options = ReaderOptions::default();
            let mut reader = AudioReader::new(StreamSource::new(Drops(damaged)), &options).unwrap();
            let mut found = Vec::new();
            while let Ok(Some(block)) = reader.next_block() {
                found.extend_from_slice(block.samples);
            }
            assert!(!reader.problems().is_empty(), "{what}");
            assert!(found == sound(damaged, what), "{what}");
        };
        let places = |kind: &[u8; 4]| -> Vec<usize> {
            let names = healthy.windows(kind.len()).enumerate();
            names.filter(|(_, name)| name == kind).map(|(place, _)| place).collect()
        };
        for media in places(b"mdat") {
            let mut damaged = healthy.clone();
            damaged.drain(media + 40..media + 70);
            compare(&damaged, &format!("{name}, missing behind {media}"));
        }
        for fragment in places(b"moof") {
            let mut damaged = healthy.clone();
            damaged[fragment + 1] ^= 1;
            compare(&damaged, &format!("{name}, wrong name at {fragment}"));
        }
        // The last one has no other behind it.
        for media in places(b"mdat").iter().rev().skip(1) {
            let mut damaged = healthy.clone();
            damaged[media - 4] = 0x40;
            compare(&damaged, &format!("{name}, wrong length at {media}"));
        }
    }
}

#[test]
fn a_stream_sounds_like_the_file() {
    for directory in DIRECTORIES {
        for sample in samples(directory) {
            let name = &sample.name;
            // The others are only there to compare another container with.
            let format = probe(sample.data.as_slice(), &audia::Control::default())
                .unwrap()
                .format;
            if format.reads_forward() && !has_description_behind(&sample.data, format) {
                let stream = StreamSource::new(Drops(&sample.data));
                assert!(sound(stream, name) == sound(sample.data.as_slice(), name), "{name}");
            }
        }
    }
}

/// So long that opening does not reach the end.
#[test]
fn long_streams_of_frames_are_read_to_their_end() {
    const COPIES: usize = 20;
    for (directory, name) in [
        ("mpeg", "l2_stereo.mp2"),
        ("aac", "64k_stereo.aac"),
        ("ac3", "stereo.ac3"),
        ("ac3_swapped", "stereo.ac3"),
    ] {
        let mut data = sample(directory, name).data.repeat(COPIES);
        let whole = sound(data.as_slice(), name);
        let options = ReaderOptions::default();
        let mut reader = AudioReader::new(StreamSource::new(Drops(&data)), &options).unwrap();
        assert_eq!(reader.track().samples, None, "{name}");
        let mut found = Vec::new();
        while let Some(block) = reader.next_block().unwrap() {
            found.extend_from_slice(block.samples);
        }
        assert!(found == whole, "{name}");
        assert!(reader.problems().is_empty(), "{name}");
        drop(reader);

        // Damage does not end it, and neither does a last frame that is cut off.
        let middle = data.len() / 2;
        data[middle..middle + 100].fill(0x55);
        data.truncate(data.len() - 50);
        let damaged = sound(StreamSource::new(Drops(&data)), name);
        assert!(damaged == sound(data.as_slice(), name), "damaged {name}");
    }
}

/// As radio stations send it, with a new link for each song. The first one is so long that nothing tells of the others when the stream is opened.
#[test]
fn links_are_found_while_a_stream_is_read() {
    const SONGS: usize = 12;
    for (directory, name) in [("vorbis", "q5_stereo.ogg"), ("opus", "music_stereo.opus")] {
        let one = sample(directory, name).data;
        let song = sound(one.as_slice(), name);
        let data = one.repeat(SONGS);
        let mut reader = AudioReader::new(StreamSource::new(Drops(&data)), &ReaderOptions::default()).unwrap();
        assert_eq!(reader.track().samples, None, "{name}");
        let mut position = 0;
        let mut found = Vec::new();
        while let Some(block) = reader.next_block().unwrap() {
            assert_eq!(block.position, position, "{name}");
            position += (block.samples.len() / usize::from(block.spec.channels.count())) as u64;
            found.extend_from_slice(block.samples);
        }
        assert!(reader.problems().is_empty(), "{name}");
        assert_eq!(found.len(), SONGS * song.len(), "{name}");
        assert!(found.chunks(song.len()).all(|part| part == song), "{name}");
    }
}

/// Makes the size of the first element with this identifier behind a place unknown, and returns where its body begins.
fn forget_size(data: &mut [u8], id: [u8; 4], from: usize) -> Option<usize> {
    let place = from + data[from..].windows(id.len()).position(|bytes| bytes == id)? + id.len();
    let len = data[place].leading_zeros() as usize + 1;
    data[place..place + len].fill(0xff);
    data[place] = 0xff >> (len - 1);
    Some(place + len)
}

/// As browsers record it and servers send it live.
#[test]
fn matroska_without_sizes_is_read_from_a_stream() {
    const SEGMENT: [u8; 4] = [0x18, 0x53, 0x80, 0x67];
    const CLUSTER: [u8; 4] = [0x1f, 0x43, 0xb6, 0x75];
    for (directory, name) in [("webm", "vorbis.webm"), ("webm", "mp3.mka"), ("matroska", "flac.mka")] {
        let sample = sample(directory, name);
        let whole = sound(sample.data.as_slice(), name);
        let mut data = sample.data;
        let body = forget_size(&mut data, SEGMENT, 0).unwrap();
        let mut place = body;
        let mut clusters = 0;
        while let Some(next) = forget_size(&mut data, CLUSTER, place) {
            (place, clusters) = (next, clusters + 1);
        }
        assert!(clusters > 0, "{name}");
        let mut reader = AudioReader::new(StreamSource::new(Drops(&data)), &ReaderOptions::default()).unwrap();
        let mut found = Vec::new();
        while let Some(block) = reader.next_block().unwrap() {
            found.extend_from_slice(block.samples);
        }
        assert!(found == whole, "{name}");
        assert!(reader.problems().is_empty(), "{name}");
    }
}

/// The file is so long that opening does not reach its end, and packets that are lost on the way are noticed.
#[test]
fn broadcasts_are_read_from_a_stream() {
    const COPIES: usize = 100;
    const PACKET_BYTES: usize = 188;
    for name in ["aac.ts", "mp3.ts"] {
        let mut data = sample("mpegts", name).data.repeat(COPIES);
        let whole = sound(data.as_slice(), name);
        let mut reader = AudioReader::new(StreamSource::new(Drops(&data)), &ReaderOptions::default()).unwrap();
        assert_eq!(reader.track().samples, None, "{name}");
        let mut samples = 0;
        while let Some(block) = reader.next_block().unwrap() {
            samples += block.samples.len();
        }
        // Times that begin anew may count as a gap in the file.
        assert!(samples > 0 && samples <= whole.len(), "{name}");
        drop(reader);

        // A recording that began in front of its first tables.
        let (tables, packets) = data[..data.len() / COPIES].split_at(3 * PACKET_BYTES);
        let recording = [packets, tables].concat();
        let from_stream = sound(StreamSource::new(Drops(&recording)), name);
        assert_eq!(from_stream, sound(recording.as_slice(), name), "{name}");
        let without_history = sound(StreamSource::with_history(Drops(&recording), 0), name);
        assert!(without_history.len() <= from_stream.len(), "{name}");

        // Behind three packets with tables and one with sound.
        let middle = data.len() / 2 + 4 * PACKET_BYTES;
        data.drain(middle..middle + 2 * PACKET_BYTES);
        let mut reader = AudioReader::new(StreamSource::new(Drops(&data)), &ReaderOptions::default()).unwrap();
        while reader.next_block().unwrap().is_some() {}
        assert!(!reader.problems().is_empty(), "{name}");
    }
}

/// The segment tells how much is missing.
#[test]
fn matroska_from_a_stream_that_ends_too_early_is_damaged() {
    let mut data = sample("matroska", "flac.mka").data;
    data.truncate(data.len() / 2);
    let mut reader = AudioReader::new(StreamSource::new(Drops(&data)), &ReaderOptions::default()).unwrap();
    while reader.next_block().unwrap().is_some() {}
    assert!(!reader.problems().is_empty());
}

#[test]
fn a_seek_goes_forward_and_a_little_back() {
    let sample = sample("wav", "s24_stereo_96000.wav");
    let whole = sound(sample.data.as_slice(), &sample.name);
    let options = ReaderOptions::default();
    let mut reader = AudioReader::new(StreamSource::new(Drops(&sample.data)), &options).unwrap();
    for place in [5000, 100] {
        reader.seek(place).unwrap();
        let block = reader.next_block().unwrap().unwrap();
        let start = place as usize * 2;
        assert_eq!(block.samples, &whole[start..start + block.samples.len()], "{place}");
    }
}

#[test]
fn a_seek_in_flac_that_ends_in_its_headers_does_no_harm() {
    const HEADERS: usize = 42;
    const LAST_BLOCK: u8 = 0x80;
    const PADDING: [u8; 4] = [LAST_BLOCK | 1, 0xff, 0xff, 0xff];
    let mut data = sample("flac", "s16_between_tags.flac").data;
    let start = data.windows(4).position(|bytes| bytes == b"fLaC").unwrap();
    data.drain(..start);
    data.truncate(HEADERS);
    data[4] &= !LAST_BLOCK;
    data.extend(PADDING);
    data.resize(data.len() + 30_000, 0);
    let mut reader = AudioReader::new(StreamSource::new(Drops(&data)), &ReaderOptions::default()).unwrap();
    // The end is only known behind the first one.
    for sample in [1000, 0] {
        let _ = reader.seek(sample);
        assert!(!matches!(reader.next_block(), Ok(Some(_))));
    }
}

#[test]
fn formats_that_need_their_end_are_refused() {
    for (directory, name) in [("ac3", "stereo.m4a"), ("m4a", "alac_s16_stereo.m4a")] {
        let sample = sample(directory, name);
        let error = decode::<f32>(StreamSource::new(Drops(&sample.data)), &ReaderOptions::default());
        assert_eq!(error.unwrap_err().kind(), ErrorKind::Unsupported, "{name}");
    }
    assert!(!ContainerFormat::Aiff.reads_forward());
    let error = decode::<f32>(StreamSource::new(io::repeat(0x20)), &ReaderOptions::default());
    assert_eq!(error.unwrap_err().kind(), ErrorKind::UnknownFormat);
}
