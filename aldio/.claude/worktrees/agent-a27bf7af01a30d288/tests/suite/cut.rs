//! A part of every sample has to sound like the same part of the whole file, and to be a healthy file.

use std::{
    fs,
    io::Cursor,
    path::{Path, PathBuf},
    time::Duration,
};

use aldio::{
    AudioReader, Decoded, ErrorKind, ReaderOptions,
    check::{CheckOptions, Verdict, check},
    cut::{Cut, CutOptions, cut, cut_file},
    decode,
    media::Codec,
    samples::SampleFormat,
};

use crate::samples::{LOSSLESS, LOSSY, MUSEPACK, NELLYMOSER, Sample, samples};

/// Of a lossy codec, so that the noise that some of them make up does not count.
const LEAST_SNR: f64 = 30.0;

fn sound(data: &[u8]) -> Decoded<f32> {
    decode(data, &ReaderOptions::default()).unwrap()
}

fn cut_out(data: &[u8], start: f64, end: Option<f64>) -> aldio::Result<(Cut, Vec<u8>)> {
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
    if what.starts_with("aac/he_v2") && part.spec != whole.spec {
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
    let info = aldio::probe(&*sample.data, &aldio::Control::default()).unwrap();
    match extension {
        "mp3" => info.tracks[0].codec == Codec::Mp3 && !sample.name.contains("free"),
        "m4a" | "mp4" | "mov" | "caf" | "mka" | "mkv" | "webm" => true,
        "opus" | "ogg" => info.tracks[0].codec != Codec::Flac,
        _ => matches!(info.tracks[0].codec, Codec::Pcm(_)),
    }
}

fn cannot_be_cut(directory: &str) -> bool {
    matches!(
        directory,
        "flv" | "flv_lossy" | NELLYMOSER | MUSEPACK | "mpegts" | "wav_frames"
    )
}

#[test]
fn parts_sound_like_the_whole() {
    std::thread::scope(|scope| {
        for directory in LOSSLESS.into_iter().chain(LOSSY).filter(|name| !cannot_be_cut(name)) {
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
    for sample in samples("flv") {
        let error = cut_out(&sample.data, 0.0, None).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unsupported);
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
