//! A part of every sample has to sound like the same part of the whole file, and to be a healthy file.

use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    time::Duration,
};

use audia::{
    AudioReader, Control, Decoded, ErrorKind, ReaderOptions,
    check::{CheckOptions, Verdict, check},
    containers,
    cut::{Cut, CutOptions, cut, cut_file, cut_song, songs},
    decode,
    media::Codec,
    samples::SampleFormat,
    tags::{Chapter, TagEdit, TagKey, TagOptions, read, write_file},
};

use crate::samples::{FLV_NEW_OPUS, LOSSLESS, LOSSY, MP4_OPUS, MPEG_TS_OPUS, MUSEPACK, Sample, samples};

/// Of a lossy codec, so that the noise that some of them make up does not count.
const LEAST_SNR: f64 = 30.0;

/// Shorter bare files are not recognized.
const LEAST_GSM_FRAMES: u64 = 20;

fn sound(data: &[u8]) -> Decoded<f32> {
    decode(data, &ReaderOptions::default()).unwrap()
}

fn cut_out(data: &[u8], start: f64, end: Option<f64>) -> audia::Result<(Cut, Vec<u8>)> {
    let options = CutOptions {
        start: Duration::from_secs_f64(start),
        end: end.map(Duration::from_secs_f64),
        ..CutOptions::default()
    };
    let mut out = Cursor::new(Vec::new());
    let done = cut(data, &mut out, &options)?;
    Ok((done, out.into_inner()))
}

fn snr(expected: &[f32], found: &[f32]) -> f64 {
    let power = |values: &mut dyn Iterator<Item = f64>| values.map(|value| value * value).sum::<f64>();
    let signal = power(&mut expected.iter().map(|&value| f64::from(value)));
    let noise = power(&mut expected.iter().zip(found).map(|(&a, &b)| f64::from(a) - f64::from(b)));
    if noise == 0.0 {
        f64::INFINITY
    } else {
        10.0 * (signal / noise).log10()
    }
}

/// Cuts a part out and compares it with the whole.
fn compare(what: &str, data: &[u8], whole: &Decoded<f32>, (start, end): (f64, Option<f64>)) -> Option<Cut> {
    let what = format!("{what} from {start:.4} to {end:.4?}");
    let (done, new) = match cut_out(data, start, end) {
        // One frame does not tell its length.
        Err(error) if what.contains("free_format") && error.kind() == ErrorKind::Unsupported => return None,
        result => result.unwrap_or_else(|error| panic!("{what}: {error}")),
    };
    let channels = usize::from(whole.spec.channels.count());
    let rate = f64::from(done.sample_rate);
    let all = (whole.samples.len() / channels) as u64;
    assert_eq!(done.sample_rate, whole.spec.sample_rate, "{what}");
    let wanted_start = (start * rate).round() as u64;
    let is_silent_before = start == 0.0
        && whole.samples[..done.start as usize * channels]
            .iter()
            .all(|&value| value == 0.0);
    assert!(
        is_silent_before || done.wanted_start.abs_diff(wanted_start) <= 1,
        "{what}: {done:?}"
    );
    let wanted_end = end.map_or(all, |end| ((end * rate).round() as u64).min(all));
    assert!(done.wanted_end.abs_diff(wanted_end) <= 1, "{what}: {done:?} of {all}");
    assert!(
        done.start <= done.wanted_start && done.end >= done.wanted_end,
        "{what}: {done:?}"
    );

    let report = check(&*new, &CheckOptions::default()).unwrap();
    if what.contains(".gsm ") && done.packets < LEAST_GSM_FRAMES {
        assert_eq!(report.verdict, Verdict::Unsupported, "{what}");
        return Some(done);
    }
    assert_eq!(
        report.verdict,
        Verdict::Intact,
        "{what}: {:?}",
        report.problems.listed()
    );
    let reader = AudioReader::new(&*new, &ReaderOptions::default()).unwrap();
    let told = reader.track().samples.unwrap_or(0);
    let is_exact = reader.track().codec != Codec::Opus || told > 0;
    assert!(
        is_exact && told.abs_diff(done.end - done.start) <= u64::from(done.sample_rate) / 500,
        "{what}: {told} {done:?}"
    );
    let part = sound(&new);
    let describes_only_the_core = ["aac/he_v2", "avi_lossy/he_v2", "flv_lossy/he_v2"];
    if describes_only_the_core.iter().any(|name| what.starts_with(name)) && part.spec != whole.spec {
        // Not every frame tells how the second channel is made of the first one.
        assert!(done.unsettled > 0, "{what}");
        return Some(done);
    }
    assert_eq!(part.spec, whole.spec, "{what}");
    assert_eq!(
        part.samples.len() / channels,
        (done.end - done.start) as usize,
        "{what}: {done:?}"
    );
    let place = |sample: u64| sample as usize * channels;
    let skipped = done.unsettled.min(done.end - done.start);
    let last = done.end.min(all);
    let expected = &whole.samples[place(done.start + skipped)..place(last)];
    let found = &part.samples[place(skipped)..place(last - done.start)];
    if matches!(whole.spec.format, SampleFormat::Int { .. })
        || matches!(reader.track().sample_format, SampleFormat::Int { .. })
    {
        assert!(
            expected == found,
            "{what}: {done:?}, other samples, {:.1} dB",
            snr(expected, found)
        );
    } else {
        let snr = snr(expected, found);
        assert!(snr >= LEAST_SNR || expected.is_empty(), "{what}: {snr:.1} dB, {done:?}");
    }
    Some(done)
}

/// Files that can be cut to any sample.
fn is_free(sample: &Sample) -> bool {
    let extension = sample
        .path
        .extension()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let info = audia::probe(&*sample.data, &Control::default()).unwrap();
    match extension {
        "mp3" => info.tracks[0].codec == Codec::Mp3 && !sample.name.contains("free"),
        "m4a" | "mp4" | "mov" | "caf" | "mka" | "mkv" | "webm" | "flac" | "opus" | "ogg" | "oga" => true,
        "ts" => info.tracks[0].codec == Codec::Opus,
        // Two samples of 24 bits stand together.
        "vob" | "aob" if sample.name.starts_with("s24") => false,
        _ => matches!(info.tracks[0].codec, Codec::Pcm(_)),
    }
}

fn cannot_be_cut(directory: &str) -> bool {
    directory == MUSEPACK
}

#[test]
fn parts_sound_like_the_whole() {
    std::thread::scope(|scope| {
        let directories = LOSSLESS
            .into_iter()
            .chain(LOSSY)
            .chain([FLV_NEW_OPUS, MP4_OPUS, MPEG_TS_OPUS]);
        for directory in directories.filter(|name| !cannot_be_cut(name)) {
            scope.spawn(move || {
                for sample in samples(directory) {
                    let what = format!("{directory}/{}", sample.name);
                    let whole = sound(&sample.data);
                    let channels = usize::from(whole.spec.channels.count());
                    let length = (whole.samples.len() / channels) as f64 / f64::from(whole.spec.sample_rate);
                    for (start, end) in [
                        (0.0, None),
                        (0.0, Some(0.4321)),
                        (0.2345, Some(0.7654)),
                        (0.5, Some(0.5321)),
                        (0.6789, None),
                        (0.9, Some(2.0)),
                    ] {
                        let part = (start * length, end.map(|end| end * length));
                        let done = compare(&what, &sample.data, &whole, part);
                        if let Some(done) = done.filter(|_| is_free(&sample)) {
                            assert!(
                                done.is_exact()
                                    || done.start == done.wanted_start && done.unsettled > 0
                                    || done.end - done.start < 2048,
                                "{what} from {start}: {done:?}"
                            );
                        }
                    }
                }
            });
        }
    });
}

#[test]
fn a_part_of_a_part_is_a_part() {
    for (directory, name) in [
        ("mpeg", "l3_128k_joint.mp3"),
        ("vorbis", "q5_stereo.ogg"),
        ("mp4", "aac_stereo.m4a"),
        ("flac", "s16_stereo.flac"),
    ] {
        let Some(sample) = samples(directory).into_iter().find(|sample| sample.name == name) else {
            panic!("no {name}");
        };
        let whole = sound(&sample.data);
        let (first, data) = cut_out(&sample.data, 0.1, None).unwrap();
        let (second, data) = cut_out(&data, 0.05, Some(0.25)).unwrap();
        let part = sound(&data);
        let channels = usize::from(whole.spec.channels.count());
        let start = (first.start + second.start) as usize * channels;
        let expected = &whole.samples[start..start + part.samples.len()];
        assert!(snr(expected, &part.samples) > LEAST_SNR, "{name}: {first:?} {second:?}");
    }
}

/// The same file twice, one behind the other.
#[test]
fn parts_go_over_the_links_of_a_chain() {
    for (directory, name) in [
        ("vorbis", "q3_mono.ogg"),
        ("vorbis", "q5_stereo.ogg"),
        ("oggflac", "s16_stereo.oga"),
        ("opus", "music_stereo.opus"),
        ("speex", "wide_q5.spx"),
    ] {
        let sample = samples(directory).into_iter().find(|sample| sample.name == name);
        let one = sample.unwrap_or_else(|| panic!("no {name}")).data;
        let chain = [&one[..], &one[..]].concat();
        let whole = sound(&chain);
        let channels = usize::from(whole.spec.channels.count());
        let samples = whole.samples.len() / channels;
        assert_eq!(samples, 2 * sound(&one).samples.len() / channels, "{name}");
        let length = samples as f64 / f64::from(whole.spec.sample_rate);
        for (start, end) in [
            (0.0, None),
            (0.2, Some(0.8)),
            (0.49, Some(0.51)),
            (0.1, Some(0.4)),
            (0.5, Some(0.9)),
            (0.7, None),
        ] {
            let part = (start * length, end.map(|end| end * length));
            compare(&format!("chain of {name}"), &chain, &whole, part);
        }
    }
}

/// MP3 in WAV has no description that could hide anything, so frames that borrow bytes from missing ones are silent.
#[test]
fn mp3_in_wav_is_cut_between_frames() {
    let mp3 = samples("mpeg")
        .into_iter()
        .find(|sample| sample.name == "l3_128k_joint.mp3");
    let mut demuxer = containers::open(mp3.unwrap().data, &Control::default()).unwrap();
    let sample_rate = demuxer.tracks()[0].sample_rate;
    let mut frames = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        frames.extend_from_slice(&packet.data);
    }
    let chunk = |id: &[u8; 4], body: &[u8]| {
        let size = (body.len() as u32).to_le_bytes();
        let padding = vec![0; body.len() % 2];
        [id, &size[..], body, &padding].concat()
    };
    let format = [
        &[0x55, 0, 2, 0][..],
        &sample_rate.to_le_bytes(),
        &16000_u32.to_le_bytes(),
        &[1, 0, 0, 0, 0, 0],
    ]
    .concat();
    let samples = 1_000_000_u32.to_le_bytes();
    let body = [
        &b"WAVE"[..],
        &chunk(b"fmt ", &format),
        &chunk(b"fact", &samples),
        &chunk(b"data", &frames),
        &chunk(b"note", b"tail"),
    ]
    .concat();
    let data = chunk(b"RIFF", &body);

    let whole = sound(&data);
    for (start, end) in [(0.0, None), (0.0, Some(0.1)), (0.1, Some(0.3)), (0.2, None)] {
        let done = compare("mp3 in wav", &data, &whole, (start, end)).unwrap();
        let (_, new) = cut_out(&data, start, end).unwrap();
        let fact = new.windows(4).position(|name| name == b"fact").unwrap();
        assert_eq!(new[fact + 8..fact + 12], (done.samples() as u32).to_le_bytes());
        assert!(new.ends_with(&chunk(b"note", b"tail")));
        assert_eq!(new[4..8], (new.len() as u32 - 8).to_le_bytes());
    }
}

#[test]
fn senseless_parts_are_refused() {
    let sample = samples("wav").remove(0);
    for (start, end) in [(0.2, Some(0.2)), (0.2, Some(0.1)), (1e6, None)] {
        let error = cut_out(&sample.data, start, end).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidRequest, "{start} {end:?}");
    }
    for directory in LOSSY.into_iter().filter(|name| !cannot_be_cut(name)) {
        let sample = samples(directory).remove(0);
        let error = cut_out(&sample.data, 1e6, None).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidRequest, "{}", sample.name);
    }
}

fn target(name: &str) -> PathBuf {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tmp/test_out");
    fs::create_dir_all(&directory).unwrap();
    let path = directory.join(format!("cut_{}_{name}", std::process::id()));
    drop(fs::remove_file(&path));
    path
}

#[test]
fn files_are_never_overwritten() {
    let sample = samples("flac").remove(0);
    let target = target("part.flac");
    let options = CutOptions::default();
    cut_file(&sample.path, &target, &options).unwrap();
    let written = fs::read(&target).unwrap();
    assert!(!written.is_empty());
    let error = cut_file(&sample.path, &target, &options).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Io);
    assert_eq!(fs::read(&target).unwrap(), written);
    cut_file(&sample.path, &sample.path, &options).unwrap_err();
    assert_eq!(fs::read(&sample.path).unwrap(), sample.data);
    fs::remove_file(&target).unwrap();
    let too_late = CutOptions {
        start: Duration::from_secs(1000),
        ..CutOptions::default()
    };
    cut_file(&sample.path, &target, &too_late).unwrap_err();
    assert!(!target.exists());
}

/// The songs follow each other without a gap, and what the tags say fits each of them.
#[test]
fn an_album_becomes_its_songs() {
    let control = Control::default();
    let chapter = |milliseconds, title: &str| Chapter {
        start: Duration::from_millis(milliseconds),
        end: None,
        title: title.to_owned(),
    };
    let sheet = TagKey::Custom("CUESHEET".to_owned());
    for (directory, name) in [("flac", "s16_stereo.flac"), ("m4a", "alac_s16_stereo.m4a")] {
        let sample = samples(directory).into_iter().find(|sample| sample.name == name);
        let sample = sample.unwrap_or_else(|| panic!("no {name}"));
        let album = target(&format!("album_{name}"));
        fs::write(&album, &sample.data).unwrap();
        let edit = TagEdit {
            chapters: Some(vec![chapter(10, "one/1"), chapter(80, "two"), chapter(130, "three")]),
            ..TagEdit::default()
        };
        let edit = edit
            .set(TagKey::Title, "Everything")
            .set(TagKey::Artist, "Somebody")
            .set(sheet.clone(), "FILE");
        write_file(&album, &edit, &control).unwrap();
        let read = |path: &Path| read(audia::FileSource::open(path).unwrap(), &TagOptions::default()).unwrap();

        let mut found = songs(read(&album).chapters());
        assert_eq!(found.len(), 3, "{name}");
        found[1].artist = Some("Guest".to_owned());
        let mut joined = Vec::new();
        for song in &found {
            let path = target(&song.file_name(name));
            let done = cut_song(&album, &path, song, None, &control).unwrap();
            assert!(done.is_tagged && done.cut.is_exact(), "{name}: {done:?}");
            let tags = read(&path);
            let number = song.number.to_string();
            assert_eq!(tags.get(&TagKey::Title), Some(song.title.as_str()), "{name}");
            assert_eq!(tags.get(&TagKey::Album), Some("Everything"), "{name}");
            let artists = if song.artist.is_some() {
                ("Guest", Some("Somebody"))
            } else {
                ("Somebody", None)
            };
            assert_eq!(
                (tags.get(&TagKey::Artist).unwrap(), tags.get(&TagKey::AlbumArtist)),
                artists,
                "{name}"
            );
            assert_eq!(tags.get(&TagKey::TrackNumber), Some(number.as_str()), "{name}");
            assert_eq!(tags.get(&TagKey::TrackTotal), Some("3"), "{name}");
            assert!(tags.get(&sheet).is_none() && tags.chapters().is_empty(), "{name}");
            joined.extend(sound(&fs::read(&path).unwrap()).samples);
            fs::remove_file(&path).unwrap();
        }
        fs::remove_file(&album).unwrap();
        assert_eq!(joined, sound(&sample.data).samples, "{name}");
    }
}

/// Their times are those of the whole file.
#[test]
fn chapters_do_not_come_into_a_part() {
    let control = Control::default();
    for (directory, name) in [
        ("flac", "s16_stereo.flac"),
        ("vorbis", "q5_stereo.ogg"),
        ("mpeg", "l3_vbr_stereo.mp3"),
    ] {
        let sample = samples(directory).into_iter().find(|sample| sample.name == name);
        let sample = sample.unwrap_or_else(|| panic!("no {name}"));
        let (whole, part) = (target(&format!("whole_{name}")), target(&format!("part_{name}")));
        fs::write(&whole, &sample.data).unwrap();
        let edit = TagEdit {
            chapters: Some(vec![Chapter {
                start: Duration::from_millis(20),
                end: Some(Duration::from_millis(60)),
                title: "one".to_owned(),
            }]),
            ..TagEdit::default()
        };
        write_file(&whole, &edit.set(TagKey::Title, "Everything"), &control).unwrap();
        cut_file(&whole, &part, &CutOptions::default()).unwrap();
        let tags = read(audia::FileSource::open(&part).unwrap(), &TagOptions::default()).unwrap();
        assert!(tags.chapters().is_empty(), "{name}");
        assert_eq!(tags.get(&TagKey::Title), Some("Everything"), "{name}");
        fs::remove_file(&whole).unwrap();
        fs::remove_file(&part).unwrap();
    }
}

/// Frames at the ends are written anew, also when only a few samples are left of them.
#[test]
fn flac_is_cut_at_any_sample() {
    for sample in samples("flac").into_iter().chain(samples("oggflac")) {
        let whole = sound(&sample.data);
        let channels = usize::from(whole.spec.channels.count());
        let rate = f64::from(whole.spec.sample_rate);
        let all = whole.samples.len() / channels;
        for (start, end) in [(1, all), (100, 101), (all / 2, all / 2 + 5000), (17, all - 1), (0, 1)] {
            let end = end.min(all);
            let (done, new) = cut_out(&sample.data, start as f64 / rate, Some(end as f64 / rate)).unwrap();
            let what = format!("{} from {start} to {end}: {done:?}", sample.name);
            assert_eq!(done.end, end as u64, "{what}");
            assert!((0..16).contains(&(start as u64 - done.start)), "{what}");
            let report = check(&*new, &CheckOptions::default()).unwrap();
            assert_eq!(
                report.verdict,
                Verdict::Intact,
                "{what}: {:?}",
                report.problems.listed()
            );
            let expected = &whole.samples[done.start as usize * channels..end * channels];
            assert!(sound(&new).samples == expected, "{what}");
        }
    }
}

/// The new file has tables of its own, so it can be cut again.
#[test]
fn a_part_of_mpeg_ts_stands_alone() {
    for sample in samples("mpegts") {
        let whole = sound(&sample.data);
        let (first, data) = cut_out(&sample.data, 0.1, None).unwrap();
        let (second, data) = cut_out(&data, 0.1, None).unwrap();
        let part = sound(&data);
        assert_eq!(part.spec, whole.spec, "{}", sample.name);
        let channels = usize::from(whole.spec.channels.count());
        let start = (first.start + second.start) as usize * channels;
        let skipped = second.unsettled.max(first.unsettled) as usize * channels;
        let expected = &whole.samples[start + skipped..start + part.samples.len()];
        let found = &part.samples[skipped..];
        assert!(
            snr(expected, found) > LEAST_SNR,
            "{}: {first:?} {second:?}",
            sample.name
        );
    }
}

#[test]
fn any_track_of_a_stream_can_be_cut() {
    let packets = |data: &[u8], track: u32| {
        let mut demuxer = containers::open(data, &Control::default()).unwrap();
        let mut found = Vec::new();
        while let Some(packet) = demuxer.next_packet().unwrap() {
            if packet.track == track {
                found.push(packet.data.into_owned());
            }
        }
        (demuxer.tracks().len(), found)
    };
    for sample in samples("labels") {
        if !matches!(&*sample.name, "two.ts" | "two.vob" | "two.avi") {
            continue;
        }
        let part = |track: u32| {
            let options = CutOptions {
                track: Some(track),
                ..CutOptions::default()
            };
            let mut out = Cursor::new(Vec::new());
            cut(&*sample.data, &mut out, &options).map(|_| out.into_inner())
        };
        for track in 0..2 {
            let new = part(track).unwrap();
            let (count, found) = packets(&new, 0);
            assert_eq!(count, 1, "{}", sample.name);
            assert!(found == packets(&sample.data, track).1, "{}: {track}", sample.name);
            let report = check(&*new, &CheckOptions::default()).unwrap();
            assert_eq!(report.verdict, Verdict::Intact, "{}: {track}", sample.name);
        }
        assert_eq!(
            part(2).unwrap_err().kind(),
            ErrorKind::InvalidRequest,
            "{}",
            sample.name
        );
    }
}
