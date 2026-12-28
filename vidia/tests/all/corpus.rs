//! Every sample of `tests/corpus` against what ffmpeg read from it (see `scripts/make_samples.py`).
#![cfg(all(feature = "containers", feature = "codecs"))]

use std::{collections::BTreeMap, fs, path::Path};

use vidia::{
    Cancel, ContainerFormat, Control, Error, Limits, codecs, containers,
    media::{AudioCodec, TrackKind, VideoCodec},
    probe::Probe,
};

use crate::support::{
    Family, check_blocks, check_frames, corpus, first_difference, microseconds, run, samples_with, start_at_zero, text,
};

const PCM_SAMPLE: &str = "mp4/quicktime_pcm.mov";

/// Uncompressed sound may be cut into packets of any length, so only its beginning and its size count.
fn merge_sound(packets: &[String]) -> Vec<String> {
    let size: usize = packets
        .iter()
        .map(|line| line.split('\t').nth(2).unwrap().parse::<usize>().unwrap())
        .sum();
    let start = packets
        .first()
        .and_then(|line| line.split('\t').nth(3))
        .unwrap_or_default();
    vec![format!("{size} bytes from {start}")]
}

fn check_packets(path: &Path, expected: &[u8]) -> Result<(), String> {
    /// ffprobe leaves it out, but sound cannot be written back without it.
    const DVD_HEADER: usize = 4;
    let data = fs::read(path).unwrap();
    let mut demuxer =
        containers::open(&data, Limits::default(), &vidia::Cancel::default()).map_err(|error| error.to_string())?;
    let tracks = demuxer.info().tracks.clone();
    let mut actual: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    while let Some(packet) = demuxer.next_packet().map_err(|error| error.to_string())? {
        // stands for a repeated picture, ffprobe leaves it out
        if packet.data.is_empty() && Family::of(path) == Family::Avi {
            continue;
        }
        let index = tracks.iter().position(|track| track.id == packet.track).unwrap();
        let base = tracks[index].time_base;
        let is_dvd = matches!(
            tracks[index].kind,
            TrackKind::Audio {
                codec: AudioCodec::Ac3Dvd,
                ..
            }
        );
        actual.entry(index).or_default().push(format!(
            "{}\t{}\t{}\t{}\t{}",
            microseconds(
                packet
                    .pts
                    .filter(|_| !matches!(Family::of(path), Family::Avi | Family::Asf | Family::Bare | Family::Mxf)),
                base
            ),
            microseconds(
                packet
                    .dts
                    .filter(|_| !matches!(Family::of(path), Family::Bare | Family::Mxf)),
                base
            ),
            packet.data.len() - if is_dvd { DVD_HEADER } else { 0 },
            if matches!(
                Family::of(path),
                Family::Mpeg | Family::Flv | Family::Ogg | Family::Asf | Family::Mxf
            ) {
                "-".to_owned()
            } else {
                packet.offset.to_string()
            },
            if packet.key { "K" } else { "-" }
        ));
    }
    if let Some(error) = demuxer.structure_errors().first() {
        return Err(format!("structure: {error}"));
    }
    let mut wanted: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for line in text(expected).lines() {
        let (stream, rest) = line.split_once('\t').unwrap();
        let line = Family::of(path).normalize(rest);
        wanted.entry(stream.parse().unwrap()).or_default().push(line);
    }
    if actual.len() != wanted.len() {
        return Err(format!("{} tracks instead of {}", actual.len(), wanted.len()));
    }
    for (stream, mut wanted) in wanted {
        let mut actual = actual.remove(&stream).unwrap_or_default();
        // sound in PES packets is not cut into its frames, in Ogg only pages have times
        let is_joined = path.ends_with(PCM_SAMPLE) || matches!(Family::of(path), Family::Mpeg | Family::Ogg);
        if Family::of(path) == Family::Mpeg && stream == 0 {
            start_at_zero(&mut wanted, 2);
        }
        if is_joined && stream > 0 {
            for line in wanted.iter_mut().chain(&mut actual) {
                *line = line.split_once('\t').map(|(_, rest)| format!("-\t{rest}")).unwrap();
            }
            wanted = merge_sound(&wanted);
            actual = merge_sound(&actual);
        }
        if let Some(difference) = first_difference(&wanted, &actual) {
            return Err(format!("stream {stream}, {difference}"));
        }
    }
    Ok(())
}

#[test]
fn packets_match_ffprobe() {
    run("packets", check_packets);
}

#[test]
fn frames_match_ffmpeg() {
    run("frames", check_frames);
}

#[test]
fn frames_match_ffmpeg_as_closely_as_the_codec_allows() {
    run("blocks", check_blocks);
}

#[test]
fn unsupported_features_are_not_damage() {
    for entry in fs::read_dir(corpus().join("unsupported")).unwrap() {
        let path = entry.unwrap().path();
        let data = fs::read(&path).unwrap();
        let mut demuxer = containers::open(&data, Limits::default(), &vidia::Cancel::default()).unwrap();
        let track = demuxer.info().tracks[0].clone();
        let mut decoder = match codecs::open(&track, Limits::default(), &vidia::Cancel::default()) {
            Ok(decoder) => decoder,
            Err(error) => {
                assert!(matches!(error, Error::Unsupported(_)), "{}: {error}", path.display());
                continue;
            }
        };
        while let Some(packet) = demuxer.next_packet().unwrap() {
            let error = decoder.send(&packet).unwrap_err();
            assert!(matches!(error, Error::Unsupported(_)), "{}: {error}", path.display());
        }
    }
}

#[test]
fn seeking_lands_on_the_last_key_packet_before_the_time() {
    for (path, _) in samples_with("packets") {
        let data = fs::read(&path).unwrap();
        let mut demuxer = containers::open(&data, Limits::default(), &vidia::Cancel::default()).unwrap();
        let video = demuxer
            .info()
            .tracks
            .iter()
            .position(|track| track.video().is_some())
            .unwrap();
        let track = demuxer.info().tracks[video].id;
        let mut packets = Vec::new();
        while let Some(packet) = demuxer.next_packet().unwrap() {
            if packet.track == track {
                packets.extend(packet.pts.map(|pts| (pts, packet.key)));
            }
        }
        for &(target, _) in &packets {
            demuxer.seek(track, target).unwrap();
            let found = demuxer.next_packet().unwrap().unwrap();
            let expected = packets
                .iter()
                .filter(|(pts, key)| *key && *pts <= target)
                .map(|(pts, _)| *pts)
                .max()
                // pictures in front of the first key picture need it as well
                .or(packets.first().map(|&(pts, _)| pts));
            assert_eq!((found.track, found.pts), (track, expected), "{path:?} at {target}");
        }
    }
}

/// A file with other streams behind its end, as radio stations write them: the tracks go on with other settings.
#[test]
fn chained_ogg() {
    let read = |name: &str| fs::read(corpus().join("ogg").join(name)).unwrap();
    let parts = [read("theora.ogv"), read("theora_422.ogv")];
    let count_frames = |data: &[u8], start: Option<i64>| {
        let mut demuxer = containers::open(data, Limits::default(), &vidia::Cancel::default()).unwrap();
        let track = demuxer.info().tracks.iter().find(|track| track.video().is_some());
        let track = track.cloned().unwrap();
        if let Some(start) = start {
            demuxer.seek(track.id, start).unwrap();
        }
        let mut decoder = codecs::open(&track, Limits::default(), &vidia::Cancel::default()).unwrap();
        let (mut frames, mut times) = (Vec::new(), Vec::new());
        while let Some(packet) = demuxer.next_packet().unwrap() {
            if packet.track == track.id {
                times.extend(packet.pts);
                decoder.send(&packet).unwrap();
                frames.extend(decoder.receive().map(|frame| frame.to_bytes()));
            }
        }
        (frames, times, demuxer.info().duration.unwrap().as_secs_f64())
    };
    let [first, second] = parts.each_ref().map(|part| count_frames(part, None));
    let whole = count_frames(&parts.concat(), None);
    assert_eq!(whole.0, [first.0.clone(), second.0.clone()].concat());
    assert!(whole.1.is_sorted_by(|before, after| before < after));
    assert!((whole.2 - first.2 - second.2).abs() < 0.05, "{} seconds", whole.2);
    let (frames, times, _) = count_frames(&parts.concat(), whole.1.last().copied());
    assert_eq!((&frames.last(), times.last()), (&second.0.last(), whole.1.last()));
    assert!(frames.len() <= second.0.len());
}

#[test]
fn a_probe_tells_what_the_demuxers_know() {
    let limits = Limits::default();
    for (name, format, codec) in [
        ("mp4/audio_faststart.mp4", ContainerFormat::Mp4, VideoCodec::H264),
        ("mpegts/hevc.ts", ContainerFormat::MpegTs, VideoCodec::Hevc),
        ("mkv/live.mkv", ContainerFormat::Matroska, VideoCodec::H264),
    ] {
        let data = fs::read(corpus().join(name)).unwrap();
        let probe = Probe::measure(&data, limits, &Control::default()).unwrap();
        let (track, video) = probe.video().unwrap();
        assert_eq!((probe.format, video.codec), (format, codec), "{name}");
        let seconds = probe.duration.unwrap().as_secs_f64();
        assert!((0.5..5.0).contains(&seconds), "{name}: {seconds}");
        let bits = seconds * probe.bitrate().unwrap() as f64;
        assert!((bits / 8.0 - data.len() as f64).abs() < 8.0, "{name}: {bits}");
        assert_eq!(track.id, probe.tracks[0].id, "{name}");
        let of_video = track
            .bitrate()
            .map(|_| probe.video_properties().unwrap().bitrate < probe.bitrate());
        assert_eq!(of_video, (format == ContainerFormat::Mp4).then_some(true), "{name}");
    }
}

#[test]
#[cfg(feature = "rewrite")]
fn the_last_packet_of_sound_counts_its_own_frames() {
    for (name, expected) in [
        ("mpegts/h264_open_gop.ts", 1.2),
        ("mpegts/mpeg2.m2ts", 1.0),
        ("mpegps/ac3.vob", 1.0),
    ] {
        let data = fs::read(corpus().join(name)).unwrap();
        let demuxer = containers::open(&data, Limits::default(), &Cancel::default()).unwrap();
        let mut tracks = demuxer.info().tracks.iter();
        let sound = tracks.find(|track| matches!(track.kind, TrackKind::Audio { .. }));
        let seconds = sound.unwrap().duration.unwrap().as_secs_f64();
        assert!((seconds - expected).abs() < 0.05, "{name}: {seconds}");
    }
}

#[test]
fn a_recording_may_begin_in_front_of_its_tables() {
    const PACKET: usize = 188;
    let times = |data: &[u8]| {
        let mut demuxer = containers::open(data, Limits::default(), &Cancel::default()).unwrap();
        let duration = demuxer.info().duration.unwrap().as_secs_f64();
        let mut times = Vec::new();
        while let Some(packet) = demuxer.next_packet().unwrap() {
            times.push((packet.track, packet.pts));
        }
        (duration, times)
    };
    let data = fs::read(corpus().join("mpegts/hevc.ts")).unwrap();
    let is_table =
        |packet: &&[u8; PACKET]| matches!(u16::from_be_bytes([packet[1] & 0x1F, packet[2]]), 0 | 0x11 | 0x1000);
    let tables = data.as_chunks::<PACKET>().0.iter().take_while(is_table).count();
    assert!(tables > 0);
    assert_eq!(times(&data[tables * PACKET..]), times(&data));
}

#[test]
fn a_damaged_count_of_samples_does_not_go_on_for_ever() {
    let mut data = fs::read(corpus().join("mp4/rotated.mp4")).unwrap();
    let mut fields = |kind: &[u8; 4], from: usize, values: &[u32]| {
        let start = data.windows(4).position(|name| name == kind).unwrap() + from;
        for (to, value) in data[start..].as_chunks_mut::<4>().0.iter_mut().zip(values) {
            *to = value.to_be_bytes();
        }
    };
    // behind version and flags: the size of all samples and their count, then the first run of chunks with its number of samples
    fields(b"stsz", 8, &[1, u32::MAX]);
    fields(b"stsc", 12, &[1, u32::MAX]);
    let length = data.len();
    let mut demuxer = containers::open(&data, Limits::default(), &Cancel::default()).unwrap();
    let results = std::iter::from_fn(|| demuxer.next_packet().transpose());
    assert!(results.take(3 * length).count() <= 2 * length);
}
