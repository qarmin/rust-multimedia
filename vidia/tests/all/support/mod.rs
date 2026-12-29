//! Comparison of decoded samples of `tests/corpus` with what ffmpeg made of them (see `scripts/make_samples.py`), for the tests here and those of the decoders in `src/decoders/`.

#![allow(
    dead_code,
    clippy::allow_attributes,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    reason = "every test uses another part of it, and a panic is how they fail"
)]

use std::{
    fs, iter,
    path::{Path, PathBuf},
};

use md5::{Digest, Md5};
use vidia::{
    Limits,
    codecs::{self, VideoDecoder},
    containers,
    media::{Frame, Plane, TimeBase, VideoCodec},
};

const MICROSECONDS: f64 = 1e6;
/// The sample whose program never wrote the length, although all pictures are there.
pub const UNFINISHED: &str = "mkv/live.mkv";

pub fn corpus() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus")
}

/// Samples with an expectation file of this suffix, by name.
pub fn samples_with(suffix: &str) -> Vec<(PathBuf, Vec<u8>)> {
    let mut samples = Vec::new();
    for directory in fs::read_dir(corpus()).unwrap() {
        for entry in fs::read_dir(directory.unwrap().path()).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|extension| extension == suffix) {
                samples.push((path.with_extension(""), fs::read(&path).unwrap()));
            }
        }
    }
    assert!(!samples.is_empty(), "no samples with .{suffix}");
    samples.sort();
    samples
}

pub fn text(expected: &[u8]) -> &str {
    str::from_utf8(expected).unwrap()
}

pub fn microseconds(ticks: Option<i64>, base: TimeBase) -> String {
    ticks.map_or_else(
        || "-".to_owned(),
        |ticks| format!("{:.0}", (base.seconds(ticks) * MICROSECONDS).round() + 0.0),
    )
}

/// Bytes of the packet that stands in a packed stream for a picture packed with an earlier one.
const MPEG4_PLACEHOLDER_SIZE: &str = "6";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Family {
    Mp4,
    Matroska,
    Avi,
    Ivf,
    Mpeg,
    Flv,
    Ogg,
    Asf,
    Mxf,
    Bare,
}

impl Family {
    pub fn of(path: &Path) -> Self {
        match path.extension().and_then(|extension| extension.to_str()) {
            Some("mkv" | "webm") => Self::Matroska,
            Some("avi") => Self::Avi,
            Some("ivf") => Self::Ivf,
            Some("ts" | "m2ts" | "vob" | "mpg") => Self::Mpeg,
            Some("flv") => Self::Flv,
            Some("ogg" | "ogv") => Self::Ogg,
            Some("asf" | "wmv") => Self::Asf,
            Some("mxf") => Self::Mxf,
            Some("m1v" | "m2v" | "m4v" | "h264" | "hevc" | "obu" | "dv") => Self::Bare,
            _ => Self::Mp4,
        }
    }

    /// Removes what the container does not store and ffprobe makes up or leaves out.
    pub fn normalize(self, line: &str) -> String {
        const BLOCK_HEADER: u64 = 4;
        const IVF_FRAME_HEADER: u64 = 12;
        let mut fields: Vec<_> = line.split('\t').map(str::to_owned).collect();
        match self {
            Self::Mp4 => {}
            // ffprobe points at the header of the PES packet, of the tag or of the page
            Self::Mpeg | Self::Flv | Self::Ogg => fields[3] = "-".to_owned(),
            Self::Asf => {
                fields[0] = "-".to_owned();
                fields[3] = "-".to_owned();
            }
            Self::Bare => fields[..2].fill("-".to_owned()),
            // vidia counts the pictures as they are stored, ffprobe points at the key of the element
            Self::Mxf => {
                fields[..2].fill("-".to_owned());
                fields[3] = "-".to_owned();
            }
            // ffprobe points at the header of the block
            Self::Matroska => {
                fields[1] = "-".to_owned();
                fields[3] = (fields[3].parse::<u64>().unwrap() + BLOCK_HEADER).to_string();
            }
            Self::Ivf => fields[3] = (fields[3].parse::<u64>().unwrap() + IVF_FRAME_HEADER).to_string(),
            Self::Avi => {
                fields[0] = "-".to_owned();
                // the parser of ffmpeg looks at the type of pictures, the index of the file does not name these
                if fields[2] == MPEG4_PLACEHOLDER_SIZE {
                    fields[4] = "-".to_owned();
                }
            }
        }
        fields.join("\t")
    }
}

/// Makes the times in this column relative to the smallest one, as vidia does for streams that begin anywhere.
pub fn start_at_zero(lines: &mut [String], columns: usize) {
    let time = |line: &String| line.split('\t').next().unwrap().parse::<i64>().ok();
    let start = lines.iter().filter_map(time).min().unwrap_or(0);
    for line in lines {
        let mut fields: Vec<_> = line.split('\t').map(str::to_owned).collect();
        for field in &mut fields[..columns] {
            if let Ok(time) = field.parse::<i64>() {
                *field = (time - start).to_string();
            }
        }
        *line = fields.join("\t");
    }
}

/// First difference of two lists, `None` when they are equal.
pub fn first_difference(expected: &[String], actual: &[String]) -> Option<String> {
    let count = expected.len().max(actual.len());
    (0..count)
        .find(|&index| expected.get(index) != actual.get(index))
        .map(|index| {
            format!(
                "line {index}: expected {:?}, got {:?}",
                expected.get(index),
                actual.get(index)
            )
        })
}

/// Every frame of the first video track in display order, with the time base of the track.
fn decode_all(path: &Path, threads: usize) -> Result<(Vec<Frame>, TimeBase), String> {
    let data = fs::read(path).unwrap();
    let mut demuxer =
        containers::open(&data, Limits::default(), &vidia::Cancel::default()).map_err(|error| error.to_string())?;
    let track = demuxer
        .info()
        .tracks
        .iter()
        .find(|track| track.video().is_some())
        .cloned();
    let track = track.ok_or("no video track")?;
    let mut decoder =
        codecs::open(&track, Limits::default(), &vidia::Cancel::default()).map_err(|error| error.to_string())?;
    decoder.set_threads(threads);
    let mut frames = Vec::new();
    loop {
        let packet = demuxer.next_packet().map_err(|error| error.to_string())?;
        match &packet {
            Some(packet) if packet.track != track.id => continue,
            Some(packet) => decoder.send(packet),
            None => decoder.flush(),
        }
        .map_err(|error| error.to_string())?;
        while let Some(frame) = decoder.receive() {
            frames.push(frame);
        }
        if packet.is_none() {
            return Ok((frames, track.time_base));
        }
    }
}

pub fn check_frames(path: &Path, expected: &[u8]) -> Result<(), String> {
    let (frames, time_base) = decode_all(path, 1)?;
    let mut actual: Vec<_> = frames
        .iter()
        .map(|frame| {
            let digest = u128::from_be_bytes(Md5::digest(frame.to_bytes()).into());
            format!("{}\t{digest:032x}", microseconds(frame.pts, time_base))
        })
        .collect();
    let mut wanted: Vec<_> = text(expected).lines().map(str::to_owned).collect();
    if Family::of(path) == Family::Mpeg {
        start_at_zero(&mut wanted, 1);
    }
    if Family::of(path) == Family::Mpeg {
        // only the first picture that begins in a PES packet has a time
        for (line, _) in wanted.iter_mut().zip(&actual).filter(|(_, own)| own.starts_with('-')) {
            *line = format!("-\t{}", line.split_once('\t').unwrap().1);
        }
    }
    if matches!(Family::of(path), Family::Avi | Family::Asf | Family::Flv | Family::Bare) {
        // there are no presentation times and ffmpeg guesses them, or it rounds them to its frame rate
        for line in wanted.iter_mut().chain(&mut actual) {
            *line = line.split_once('\t').unwrap().1.to_owned();
        }
    }
    first_difference(&wanted, &actual).map_or(Ok(()), Err)
}

/// Compares the mean of every 8x8 block for codecs whose inverse DCT is not exact.
pub fn check_blocks(path: &Path, expected: &[u8]) -> Result<(), String> {
    const BLOCK: usize = 8;
    const TOLERANCE: u8 = 1;
    let (header, mut wanted) = expected.split_first_chunk::<8>().unwrap();
    let sizes: Vec<_> = header
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&size| usize::from(u16::from_le_bytes(size)))
        .collect();
    let planes = [(sizes[0], sizes[1]), (sizes[2], sizes[3]), (sizes[2], sizes[3])];
    let (frames, _) = decode_all(path, 1)?;
    for (number, frame) in frames.iter().enumerate() {
        for (samples, (width, height)) in frame.planes.iter().zip(planes) {
            let samples: Vec<_> = match samples {
                Plane::U8(samples) => samples.iter().map(|&sample| u16::from(sample)).collect(),
                Plane::U16(samples) => samples.clone(),
            };
            if samples.len() != width * height {
                return Err(format!("frame {number}: a plane of {} samples", samples.len()));
            }
            for y in (0..height).step_by(BLOCK) {
                for x in (0..width).step_by(BLOCK) {
                    let rows = samples.chunks(width).skip(y).take(BLOCK);
                    let block: Vec<_> = rows.flat_map(|row| row.iter().skip(x).take(BLOCK)).collect();
                    let sum: usize = block.iter().map(|&&sample| usize::from(sample)).sum();
                    let mean = (((sum + block.len() / 2) / block.len()) >> (frame.bit_depth - 8)) as u8;
                    let (&reference, rest) = wanted.split_first().ok_or("more frames than ffmpeg decodes")?;
                    wanted = rest;
                    if mean.abs_diff(reference) > TOLERANCE {
                        return Err(format!("frame {number} at {x}x{y}: mean {mean} instead of {reference}"));
                    }
                }
            }
        }
    }
    if wanted.is_empty() {
        Ok(())
    } else {
        Err(format!("only {} frames", frames.len()))
    }
}

/// The number of threads must not change anything.
fn check_threads(path: &Path) -> Result<(), String> {
    const THREADS: usize = 3;
    let [one, several] = [1, THREADS].map(|threads| decode_all(path, threads));
    if one?.0 == several?.0 {
        Ok(())
    } else {
        Err(format!("other frames on {THREADS} threads"))
    }
}

/// Decodes the packets of the first video track after inverting a byte in many of them. Tells how many errors that gives.
fn decode_damaged(path: &Path, threads: usize) -> (Vec<Frame>, usize) {
    const DAMAGED_PACKETS: usize = 7;
    let data = fs::read(path).unwrap();
    let mut demuxer = containers::open(&data, Limits::default(), &vidia::Cancel::default()).unwrap();
    let mut decoder = codecs::open(&demuxer.info().tracks[0], Limits::default(), &vidia::Cancel::default()).unwrap();
    decoder.set_threads(threads);
    let mut frames = Vec::new();
    let mut errors = 0;
    let mut number = 0;
    while let Some(mut packet) = demuxer.next_packet().unwrap() {
        number += 1;
        if number % DAMAGED_PACKETS == 0 {
            let bytes = packet.data.to_mut();
            let middle = bytes.len() / 2;
            bytes[middle] ^= 0xFF;
        }
        let sent = decoder.send(&packet);
        errors += count_errors(&sent, &mut *decoder);
        frames.extend(iter::from_fn(|| decoder.receive()));
    }
    let ended = decoder.flush();
    errors += count_errors(&ended, &mut *decoder);
    frames.extend(iter::from_fn(|| decoder.receive()));
    (frames, errors)
}

fn count_errors(result: &vidia::Result<()>, decoder: &mut dyn VideoDecoder) -> usize {
    usize::from(result.is_err()) + iter::from_fn(|| decoder.next_error()).count()
}

/// The number of threads must not change what is made of damaged pictures either.
pub fn check_damage_on_threads(wanted: VideoCodec) {
    const THREADS: usize = 4;
    let samples = samples_with("frames").into_iter().map(|(path, _)| path);
    for path in samples.filter(|path| codec_of(path) == Some(wanted)) {
        let same = decode_damaged(&path, 1) == decode_damaged(&path, THREADS);
        assert!(same, "{}: other frames or errors on {THREADS} threads", path.display());
    }
}

pub fn run(suffix: &str, check: impl Fn(&Path, &[u8]) -> Result<(), String>) {
    let failures: Vec<_> = samples_with(suffix)
        .iter()
        .filter_map(|(path, expected)| {
            let error = check(path, expected).err()?;
            Some(format!("{}: {error}", path.display()))
        })
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

pub fn codec_of(path: &Path) -> Option<VideoCodec> {
    let data = fs::read(path).unwrap();
    let demuxer = containers::open(&data, Limits::default(), &vidia::Cancel::default()).ok()?;
    let tracks = &demuxer.info().tracks;
    tracks.iter().find_map(|track| Some(track.video()?.codec))
}

/// Decodes every sample of these codecs, each of which has to have at least one, and compares it with ffmpeg.
pub fn check_codecs(wanted: &[VideoCodec]) {
    let mut found = Vec::new();
    let mut failures = Vec::new();
    type Check = fn(&Path, &[u8]) -> Result<(), String>;
    for (suffix, check) in [("frames", check_frames as Check), ("blocks", check_blocks)] {
        for (path, expected) in samples_with(suffix) {
            let Some(codec) = codec_of(&path).filter(|codec| wanted.contains(codec)) else {
                continue;
            };
            found.push(codec);
            if let Err(error) = check(&path, &expected).and_then(|()| check_threads(&path)) {
                failures.push(format!("{}: {error}", path.display()));
            }
        }
    }
    for codec in wanted {
        assert!(found.contains(codec), "no samples of {codec}");
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
