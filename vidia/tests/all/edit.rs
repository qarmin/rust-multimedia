//! Cuts of every sample at places that nobody chose.
#![cfg(all(feature = "edit", feature = "check", feature = "containers", feature = "codecs"))]

use std::{
    collections::hash_map::DefaultHasher,
    fs,
    hash::{Hash, Hasher},
    ops::Range,
    path::Path,
    time::Duration,
};

use vidia::{
    Cancel, Control, Error, Limits, VideoReader,
    check::{CheckOptions, Verdict, check},
    containers,
    edit::{JoinOptions, Precision, TrimOptions, Trimmed, join, split, trim},
    media::{AudioCodec, TrackKind},
    probe::Probe,
};

use crate::support::{corpus, samples_with};

const CUTS: u64 = 4;
/// Containers round times, and pictures of raw streams are counted.
const TOLERANCE: f64 = 0.021;

/// Deterministic numbers from 0 to 1.
struct Dice(u64);

impl Dice {
    fn roll(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % 10_000) as f64 / 10_000.0
    }

    fn range(&mut self, length: f64) -> Range<Duration> {
        let (one, other) = (self.roll() * length, self.roll() * length);
        Duration::from_secs_f64(one.min(other))..Duration::from_secs_f64(one.max(other) + 0.001)
    }
}

fn digest(value: &impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// Times and digests of all pictures.
fn pictures(data: &[u8]) -> Result<Vec<(f64, u64)>, Error> {
    let mut reader = VideoReader::open(data, Limits::default(), &Cancel::default())?;
    let mut pictures = Vec::new();
    while let Some((time, frame)) = reader.next_frame()? {
        pictures.push((time, digest(&frame.to_bytes())));
    }
    Ok(pictures)
}

/// All packets that are not video.
fn others(data: &[u8]) -> Result<Vec<Vec<u8>>, Error> {
    const DVD_HEADER: usize = 4;
    let mut demuxer = containers::open(data, Limits::default(), &Cancel::default())?;
    let tracks = demuxer.info().tracks.clone();
    let mut packets = Vec::new();
    while let Some(packet) = demuxer.next_packet()? {
        let track = tracks.iter().find(|track| track.id == packet.track).unwrap();
        if !matches!(track.kind, TrackKind::Video(_)) {
            // the header of a packet counts its frames
            let header = match track.kind {
                TrackKind::Audio {
                    codec: AudioCodec::Ac3Dvd,
                    ..
                } => DVD_HEADER,
                _ => 0,
            };
            packets.push(packet.data.get(header..).unwrap_or_default().to_vec());
        }
    }
    Ok(packets)
}

fn written(cut: &Trimmed<'_>) -> Vec<u8> {
    let mut file = Vec::new();
    cut.write_to(&mut file, &Control::default()).unwrap();
    file
}

/// The new file is intact and shows every picture of the parts at its time, and nothing else.
fn compare(old: &[(f64, u64)], cut: &Trimmed<'_>, file: &[u8]) -> Result<(), String> {
    let report = check(file, &CheckOptions::default()).map_err(|error| error.to_string())?;
    if report.verdict != Verdict::Intact {
        return Err(format!("{:?} {:?}", report.verdict, report.problems));
    }
    let mut new = pictures(file).map_err(|error| error.to_string())?;
    // what others refer to may lie outside of what is shown
    let duration = cut.duration().as_secs_f64();
    new.retain(|&(time, _)| time > -0.001 && time < duration - 0.001);
    // files without times for each picture start wherever their clock did
    let mut wanted = Vec::new();
    let mut start = 0.0;
    for part in cut.parts() {
        let (from, to) = (part.start.as_secs_f64(), part.end.as_secs_f64());
        let inside = old
            .iter()
            .filter(|(time, _)| *time > from - 0.001 && *time < to - 0.001);
        wanted.extend(inside.map(|&(time, digest)| (time - from + start, digest)));
        start += to - from;
    }
    if new.len() != wanted.len() {
        return Err(format!("{} pictures instead of {}", new.len(), wanted.len()));
    }
    for (index, (new, wanted)) in new.iter().zip(&wanted).enumerate() {
        if new.1 != wanted.1 {
            return Err(format!("picture {index} is another one"));
        }
        if (new.0 - wanted.0).abs() > TOLERANCE {
            return Err(format!("picture {index} at {} instead of {}", new.0, wanted.0));
        }
    }
    Ok(())
}

fn cut_samples(name: &str, options: impl Fn(&Path, &mut Dice, f64) -> Option<TrimOptions>) {
    let mut failures = Vec::new();
    let mut cuts = 0;
    for (path, _) in samples_with("packets") {
        let data = fs::read(&path).unwrap();
        let Ok(old) = pictures(&data) else { continue };
        let Some(&(last, _)) = old.last() else { continue };
        let is_intact = check(&data, &CheckOptions::default()).unwrap().verdict == Verdict::Intact;
        let sound = others(&data).unwrap();
        let mut dice = Dice(digest(&path.file_name()) | 1);
        for _ in 0..CUTS {
            let Some(options) = options(&path, &mut dice, last) else {
                continue;
            };
            let cut = match trim(&data, &options) {
                Ok(cut) => cut,
                Err(Error::Unsupported(_)) => continue,
                Err(error) => panic!("{}: {error}", path.display()),
            };
            let file = written(&cut);
            let mut result = if is_intact { compare(&old, &cut, &file) } else { Ok(()) };
            let kept = others(&file).unwrap();
            let is_plain = path.ends_with("quicktime_pcm.mov") || path.ends_with("audio_pcm.avi");
            // there packets are cut between frames
            let is_stream = path
                .components()
                .any(|part| ["mpegts", "mpegps"].iter().any(|name| part.as_os_str() == *name));
            let is_old = |packet: &Vec<u8>| {
                let mut old = sound.iter();
                old.any(|old| old == packet || is_stream && old.windows(packet.len().max(1)).any(|part| part == packet))
            };
            if !is_plain && !kept.iter().all(is_old) {
                result = result.and(Err("sound that was not there".to_owned()));
            }
            if let Err(error) = result {
                failures.push(format!(
                    "{} {:?}: {error}",
                    path.strip_prefix(corpus()).unwrap_or(&path).display(),
                    cut.parts()
                ));
            }
            cuts += 1;
        }
    }
    assert!(
        failures.is_empty(),
        "{name}: {} of {cuts}\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(cuts > 100, "{cuts}");
}

#[test]
fn parts_start_with_key_pictures() {
    cut_samples("one part", |_, dice, length| {
        Some(TrimOptions::keep([dice.range(length)]))
    });
}

#[test]
fn several_parts_follow_each_other() {
    cut_samples("two parts", |_, dice, length| {
        Some(TrimOptions::keep([dice.range(length), dice.range(length)]))
    });
}

#[test]
fn removed_parts_are_gone() {
    cut_samples("removed", |_, dice, length| {
        Some(TrimOptions::remove([dice.range(length)]))
    });
}

#[test]
fn mp4_starts_with_any_picture() {
    cut_samples("exact", |path, dice, length| {
        let is_mp4 = path
            .extension()
            .is_some_and(|extension| extension == "mp4" || extension == "mov");
        is_mp4.then(|| {
            let mut options = TrimOptions::keep([dice.range(length)]);
            options.precision = Precision::Exact;
            options
        })
    });
}

#[test]
fn dropped_tracks_are_gone() {
    let data = fs::read(corpus().join("mp4/audio_faststart.mp4")).unwrap();
    let demuxer = containers::open(&data, Limits::default(), &Cancel::default()).unwrap();
    let is_video = |track: &&vidia::media::Track| track.video().is_some();
    let tracks = &demuxer.info().tracks;
    let others = tracks.iter().filter(|track| !is_video(track));
    let options = TrimOptions {
        dropped_tracks: others.map(|track| track.id).collect(),
        ..TrimOptions::default()
    };
    let file = written(&trim(&data, &options).unwrap());
    let new = containers::open(&file, Limits::default(), &Cancel::default()).unwrap();
    assert!(new.info().tracks.iter().all(|track| is_video(&track)));
    assert_eq!(pictures(&file).unwrap(), pictures(&data).unwrap());
}

#[test]
fn parts_begin_at_key_pictures_without_a_time() {
    let data = fs::read(corpus().join("remux/shared_packets.mpg")).unwrap();
    let old = pictures(&data).unwrap();
    for (group, start) in [(1, 410), (2, 900), (3, 1590)] {
        let options = TrimOptions::keep([Duration::from_millis(start)..Duration::MAX]);
        let cut = trim(&data, &options).unwrap();
        let file = written(&cut);
        compare(&old, &cut, &file).unwrap();
        assert_eq!(pictures(&file).unwrap().len(), old.len() - group * 10);
    }
}

/// Long files are read from a key picture near the first part on, which must not change what is in it.
#[test]
fn late_parts_have_their_sound() {
    const COPIES: usize = 75;
    const PART: Range<f64> = 68.3..69.9;
    /// Program streams have half a second in a packet.
    const LONGEST_PACKET: f64 = 0.6;
    let samples = [
        "asf/mpeg4.asf",
        "avi/audio_mp3.avi",
        "mkv/audio.mkv",
        "mp4/audio_faststart.mp4",
        "mpegps/mpeg2.vob",
        "mpegts/hevc.ts",
    ];
    for name in samples {
        let data = fs::read(corpus().join(name)).unwrap();
        let mut long = Vec::new();
        let joined = join(&[&*data; COPIES], &JoinOptions::default()).unwrap();
        joined.write_to(&mut long, &Control::default()).unwrap();
        let part = Duration::from_secs_f64(PART.start)..Duration::from_secs_f64(PART.end);
        let cut = trim(&long, &TrimOptions::keep([part])).unwrap();
        let file = written(&cut);
        if let Err(error) = compare(&pictures(&long).unwrap(), &cut, &file) {
            panic!("{name}: {error}");
        }
        let times = sound_times(&file);
        let (first, last) = (times.first().unwrap(), times.last().unwrap());
        let length = cut.duration().as_secs_f64();
        assert!(first.abs() < LONGEST_PACKET, "{name}: sound from {first} s on");
        assert!(
            (last - length).abs() < LONGEST_PACKET,
            "{name}: sound until {last} of {length} s"
        );
        let is_whole = times
            .windows(2)
            .all(|pair| matches!(pair, [a, b] if b - a < LONGEST_PACKET));
        assert!(is_whole, "{name}: {times:?}");
    }
}

fn sound_times(data: &[u8]) -> Vec<f64> {
    let mut demuxer = containers::open(data, Limits::default(), &Cancel::default()).unwrap();
    let tracks = demuxer.info().tracks.clone();
    let mut times = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        let track = tracks.iter().find(|track| track.id == packet.track).unwrap();
        if let (TrackKind::Audio { .. }, Some(pts)) = (&track.kind, packet.pts) {
            times.push(track.time_base.seconds(pts));
        }
    }
    times
}

/// The pieces of a file have all of its pictures, and so has the file that they become when they are joined again.
fn roundtrip(data: &[u8], old: &[(f64, u64)], at: &[Duration]) -> Result<Result<(), String>, Error> {
    let pieces = split(data, at, &TrimOptions::default())?;
    let files: Vec<_> = pieces.iter().map(written).collect();
    let files: Vec<&[u8]> = files.iter().map(Vec::as_slice).collect();
    let mut file = Vec::new();
    join(&files, &JoinOptions::default())?.write_to(&mut file, &Control::default())?;
    let report = check(&file, &CheckOptions::default())?;
    if report.verdict != Verdict::Intact {
        return Ok(Err(format!("{:?} {:?}", report.verdict, report.problems)));
    }
    let new = pictures(&file)?;
    let in_order = |pictures: &[(f64, u64)]| pictures.is_sorted_by(|a, b| a.0 < b.0);
    if in_order(old) && !in_order(&new) {
        let times: Vec<_> = new.iter().map(|(time, _)| time).collect();
        return Ok(Err(format!("times {times:?}")));
    }
    let mut apart = Vec::new();
    for file in files {
        apart.extend(pictures(file)?.iter().map(|(_, digest)| *digest));
    }
    // where a group is open, its key picture is in both pieces, but only once in the new file
    let is_as_before = new
        .iter()
        .map(|(_, digest)| digest)
        .eq(old.iter().map(|(_, digest)| digest));
    if !is_as_before && !new.iter().map(|(_, digest)| digest).eq(&apart) {
        return Ok(Err(format!("{} pictures instead of {}", new.len(), apart.len())));
    }
    // a frame that begins in one packet and ends in the next is lost where they are separated
    const LOST_SOUND: f64 = 0.15;
    let bytes = |data: &[u8]| Ok::<_, Error>(others(data)?.iter().map(Vec::len).sum::<usize>() as f64);
    let (old_sound, new_sound) = (bytes(data)?, bytes(&file)?);
    if new_sound < old_sound * (1.0 - LOST_SOUND) {
        return Ok(Err(format!("{new_sound} bytes of sound instead of {old_sound}")));
    }
    // a key picture may be in two pieces
    let mut rest = apart.iter();
    let missing = old.iter().position(|(_, digest)| !rest.any(|new| new == digest));
    Ok(missing.map_or(Ok(()), |index| Err(format!("picture {index} is missing"))))
}

#[test]
fn pieces_become_whole_again() {
    let mut count = 0;
    let mut refused = Vec::new();
    let mut failures = Vec::new();
    for (path, _) in samples_with("packets") {
        let data = fs::read(&path).unwrap();
        let Ok(old) = pictures(&data) else { continue };
        let Some(&(last, _)) = old.last() else { continue };
        if check(&data, &CheckOptions::default()).unwrap().verdict != Verdict::Intact {
            continue;
        }
        let mut dice = Dice(digest(&path.file_name()) | 1);
        let at = [dice.roll() * last, dice.roll() * last].map(Duration::from_secs_f64);
        let name = path.strip_prefix(corpus()).unwrap_or(&path).display();
        match roundtrip(&data, &old, &at) {
            Ok(Ok(())) => count += 1,
            Ok(Err(error)) => failures.push(format!("{name} {at:?}: {error}")),
            Err(Error::Unsupported(reason)) => refused.push(format!("{name}: {reason}")),
            Err(error) => panic!("{name}: {error}"),
        }
    }
    assert!(
        failures.is_empty(),
        "{} failed\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert!(count > 100, "{count}\n{}", refused.join("\n"));
}

/// Recordings of a screen show some pictures much shorter than most, also the last one in front of a cut.
#[cfg(feature = "convert")]
#[test]
fn short_pictures_in_front_of_a_cut_stay() {
    const FILE_HEADER: usize = 32;
    const FRAME_HEADER: usize = 12;
    const TICKS: u64 = 8;
    /// Of a frame of VP9, set in all but key pictures.
    const NOT_KEY: u8 = 4;
    let mut data = fs::read(corpus().join("vp9/realtime.ivf")).unwrap();
    let mut place = FILE_HEADER;
    let mut number = 0;
    let mut cut = 0;
    while let Some(&[a, b, c, d]) = data[place..].first_chunk() {
        let size = u32::from_le_bytes([a, b, c, d]) as usize;
        let is_key = data[place + FRAME_HEADER] & NOT_KEY == 0;
        let next = data.get(place + size + 2 * FRAME_HEADER);
        let next_is_key = next.is_some_and(|first| first & NOT_KEY == 0);
        let time = number * TICKS + if next_is_key { TICKS - 1 } else { 0 };
        data[place + 4..place + FRAME_HEADER].copy_from_slice(&time.to_le_bytes());
        if is_key {
            cut = time;
        }
        number += 1;
        place += FRAME_HEADER + size;
    }
    assert!(cut > 0);
    // the header of the old file tells a rate, which MP4 has only as a mean
    let options = TrimOptions {
        container: Some(vidia::ContainerFormat::Mp4),
        ..TrimOptions::default()
    };
    let data = written(&trim(&data, &options).unwrap());
    let old = pictures(&data).unwrap();
    let cut = Duration::from_secs_f64(old[(cut / TICKS) as usize].0);
    roundtrip(&data, &old, &[cut]).unwrap().unwrap();
}

#[test]
fn joined_files_of_ogg_are_a_chain() {
    const FIRST_PAGE: u8 = 2;
    let data = fs::read(corpus().join("ogg/theora.ogv")).unwrap();
    let old = pictures(&data).unwrap();
    let joined = join(&[&data, &data, &data], &JoinOptions::default()).unwrap();
    let mut file = Vec::new();
    joined.write_to(&mut file, &Control::default()).unwrap();
    assert_eq!(check(&file, &CheckOptions::default()).unwrap().verdict, Verdict::Intact);
    let new = pictures(&file).unwrap();
    assert_eq!(new.len(), 3 * old.len());
    assert!(new.is_sorted_by(|a, b| a.0 < b.0));
    for part in new.chunks(old.len()) {
        assert!(
            part.iter()
                .map(|picture| picture.1)
                .eq(old.iter().map(|picture| picture.1))
        );
    }
    // flags are behind the version, the number of the stream behind the position
    let mut serials: Vec<_> = file
        .windows(18)
        .filter(|page| page.starts_with(b"OggS\0") && page[5] == FIRST_PAGE)
        .map(|page| page[14..].to_vec())
        .collect();
    let count = serials.len();
    serials.sort_unstable();
    serials.dedup();
    assert!(count >= 3);
    assert_eq!(serials.len(), count);
}

/// Adds edits to the first track: milliseconds and the first tick of the media that is shown.
fn with_edits(data: &[u8], edits: &[(u32, i32)]) -> Vec<u8> {
    const RATE: [u8; 4] = [0, 1, 0, 0];
    let entries: Vec<_> = edits
        .iter()
        .flat_map(|(length, start)| [length.to_be_bytes(), start.to_be_bytes(), RATE].concat())
        .collect();
    let size = entries.len() as u32;
    let mut boxes = (size + 24).to_be_bytes().to_vec();
    boxes.extend(b"edts");
    boxes.extend((size + 16).to_be_bytes());
    boxes.extend(b"elst\0\0\0\0");
    boxes.extend((edits.len() as u32).to_be_bytes());
    boxes.extend(entries);
    let mut data = data.to_vec();
    let find = |data: &[u8], name: &[u8; 4]| data.windows(4).position(|window| window == name).unwrap() - 4;
    let (movie, track, media) = (find(&data, b"moov"), find(&data, b"trak"), find(&data, b"mdia"));
    for start in [movie, track] {
        let size = u32::from_be_bytes(data[start..start + 4].try_into().unwrap()) + boxes.len() as u32;
        data[start..start + 4].copy_from_slice(&size.to_be_bytes());
    }
    data.splice(media..media, boxes);
    data
}

#[test]
fn an_edit_does_not_end_fragments() {
    // recorders write it before they know the length
    let data = with_edits(&fs::read(corpus().join("mp4/fragmented.mp4")).unwrap(), &[(100, 0)]);
    let old = pictures(&data).unwrap();
    assert!(old.last().unwrap().0 > 0.2);
    let mut new = Vec::new();
    let everything = trim(&data, &TrimOptions::default()).unwrap();
    everything.write_to(&mut new, &Control::default()).unwrap();
    assert_eq!(pictures(&new).unwrap(), old);
}

#[test]
fn a_pause_between_edits_stays() {
    let data = fs::read(corpus().join("mp4/fragmented.mp4")).unwrap();
    let header = data.windows(4).position(|window| window == b"mdhd").unwrap();
    // behind the name, the version with flags and two dates
    let scale = i32::from_be_bytes(data[header + 16..header + 20].try_into().unwrap());
    let paused = with_edits(&data, &[(100, 0), (500, -1), (100, scale / 10)]);
    let times = |data: &[u8]| pictures(data).unwrap().into_iter().map(|picture| picture.0);
    let expected: Vec<_> = times(&data)
        .map(|time| if time < 0.0999 { time } else { time + 0.5 })
        .collect();
    let check = |data: &[u8]| {
        let found: Vec<_> = times(data).collect();
        assert_eq!(found.len(), expected.len());
        for (found, expected) in found.iter().zip(&expected) {
            assert!((found - expected).abs() < 0.002, "{found} for {expected}");
        }
    };
    check(&paused);
    check(&written(&trim(&paused, &TrimOptions::default()).unwrap()));
}

#[test]
fn what_edits_leave_out_in_the_middle_is_not_seen() {
    let data = fs::read(corpus().join("mp4/fragmented.mp4")).unwrap();
    let old = pictures(&data).unwrap();
    // 12800 ticks a second
    let cut = with_edits(&data, &[(100, 0), (1000, 5120)]);
    let new = pictures(&cut).unwrap();
    assert_eq!(new.len(), old.len());
    for ((new, _), (old, _)) in new.iter().zip(&old) {
        let expected = if *old < 0.1 { *old } else { (old - 0.3).max(0.1) };
        assert!((new - expected).abs() < 0.0001, "{new} for {expected}");
    }
    let mut reader = VideoReader::open(&cut, Limits::default(), &Cancel::default()).unwrap();
    for (time, shown) in [(0.09, 0.08), (0.11, 0.4), (0.15, 0.44)] {
        let frame = reader.frame_at(time).unwrap().unwrap();
        let expected = old.iter().find(|(old, _)| (old - shown).abs() < 0.0001).unwrap();
        assert_eq!(digest(&frame.to_bytes()), expected.1, "at {time}");
    }
    let refused = trim(&cut, &TrimOptions::default());
    assert!(matches!(refused, Err(Error::Unsupported(_))));
}

#[cfg(all(feature = "transcode", feature = "encode"))]
#[test]
fn encoding_leaves_out_what_edits_hide() {
    use vidia::{
        media::VideoCodec,
        transcode::{TranscodeOptions, transcode},
    };

    let data = fs::read(corpus().join("mp4/fragmented.mp4")).unwrap();
    let old = pictures(&data).unwrap();
    // 12800 ticks a second
    let cut = with_edits(&data, &[(100, 0), (1000, 5120)]);
    let mut new = Vec::new();
    let job = transcode(&cut, &TranscodeOptions::new(VideoCodec::H264)).unwrap();
    let _ = job.write_to(&mut new, &Control::default()).unwrap();
    let seen = old.iter().map(|picture| picture.0);
    let seen = seen.filter(|time| *time < 0.1 || *time > 0.3999);
    let expected: Vec<_> = seen.map(|time| if time < 0.1 { time } else { time - 0.3 }).collect();
    let found: Vec<_> = pictures(&new).unwrap().into_iter().map(|picture| picture.0).collect();
    assert_eq!(found.len(), expected.len());
    let first = expected[0] - found[0];
    for (found, expected) in found.iter().zip(&expected) {
        let expected = expected - first;
        assert!((found - expected).abs() < 0.002, "{found} for {expected}");
    }
}

#[test]
fn what_an_edit_hides_does_not_count_as_length() {
    let length = |data: &[u8]| {
        let probe = Probe::new(data, Limits::default(), &Control::default()).unwrap();
        let mut reader = VideoReader::open(data, Limits::default(), &Cancel::default()).unwrap();
        (probe.duration.unwrap().as_secs_f64(), reader.duration().unwrap())
    };
    let data = fs::read(corpus().join("h264/main_cabac_b.mp4")).unwrap();
    let (old, _) = length(&data);
    let mut options = TrimOptions::keep([Duration::ZERO..Duration::from_secs_f64(old / 2.0)]);
    options.precision = Precision::Exact;
    let cut = trim(&data, &options).unwrap();
    let (new, seen) = length(&written(&cut));
    let wanted = cut.duration().as_secs_f64();
    assert!(wanted < old * 0.6);
    assert!((new - wanted).abs() < 0.002, "{new} for {wanted}");
    assert!((seen - wanted).abs() < 0.002, "{seen} for {wanted}");
}

#[test]
fn pictures_in_front_of_the_first_key_picture_stay() {
    let data = fs::read(corpus().join("hevc/leading.ts")).unwrap();
    let digests = |data: &[u8]| {
        let pictures = pictures(data).unwrap();
        pictures.into_iter().map(|(_, digest)| digest).collect::<Vec<_>>()
    };
    let whole = |data: &[u8]| written(&trim(data, &TrimOptions::default()).unwrap());
    assert_eq!(digests(&whole(&data)), digests(&data));

    // the header of the first group in MPEG-2 promises that its pictures need none from before
    const GROUP: &[u8] = &[0, 0, 1, 0xB8];
    const LAST_OF_HEADER: usize = 7;
    const IS_CLOSED: u8 = 0x40;
    let open = fs::read(corpus().join("mpeg2/leading.mkv")).unwrap();
    let mut closed = open.clone();
    let group = closed.windows(GROUP.len()).position(|bytes| bytes == GROUP).unwrap();
    closed[group + LAST_OF_HEADER] |= IS_CLOSED;
    assert_eq!(digests(&closed).len(), digests(&open).len() + 2);
    assert_eq!(digests(&whole(&closed)), digests(&closed));
    assert_eq!(digests(&whole(&open)), digests(&open));
}
