//! Compares the library with what ffmpeg reads from the samples of `tests/corpus`.

use audia::{
    AudioReader, Control, Error, ErrorKind, ProblemKind, ReaderOptions, Source,
    codecs::{self, Decoder},
    containers::{self, ContainerFormat},
    decode,
    media::{Packet, TrackLabel},
    probe,
    samples::AudioBuffer,
};
use md5::{Digest, Md5};

use crate::samples::{
    FLV_NEW, FLV_NEW_OPUS, LOSSY, MP4_OPUS, MPEG_BOXES, MPEG_TS_OPUS, NELLYMOSER, OPUS, SPEEX, Sample, samples,
};

fn native_bytes(source: impl Source) -> (Vec<u8>, u64) {
    let mut reader = AudioReader::new(source, &ReaderOptions::default()).unwrap();
    let mut bytes = Vec::new();
    let mut position = 0;
    while let Some(block) = reader.next_native().unwrap() {
        assert_eq!(block.position, position);
        position += block.samples.len() as u64;
        block.samples.write_bytes(&mut bytes);
    }
    assert!(reader.next_native().unwrap().is_none());
    (bytes, reader.problems().count())
}

fn md5(bytes: &[u8]) -> String {
    format!("{:032x}", u128::from_be_bytes(Md5::digest(bytes).into()))
}

fn check_description(sample: &Sample) {
    let info = probe(sample.data.as_slice(), &Control::default()).unwrap();
    let track = &info.tracks[0];
    let name = &sample.name;
    assert_eq!(info.format.to_string(), sample.text("container"), "{name}");
    assert_eq!(track.codec.to_string(), sample.text("codec"), "{name}");
    assert_eq!(u64::from(track.sample_rate), sample.number("sample_rate"), "{name}");
    assert_eq!(u64::from(track.channels.count()), sample.number("channels"), "{name}");
    assert_eq!(track.sample_format.to_string(), sample.text("format"), "{name}");
    if info.format == ContainerFormat::Matroska {
        // Only a rounded length is known, and none in files that were written live.
        let samples = sample.number("samples");
        assert!(
            track.samples.is_none_or(|told| told.abs_diff(samples) < samples / 10),
            "{name}"
        );
    } else {
        assert_eq!(track.samples, Some(sample.number("samples")), "{name}");
    }
}

fn check_lossless(sample: &Sample) {
    let (bytes, problems) = native_bytes(sample.data.as_slice());
    assert_eq!(md5(&bytes), sample.text("md5"), "{}", sample.name);
    assert_eq!(problems, sample.number("problems"), "{}", sample.name);
    #[cfg(feature = "std")]
    {
        let (from_file, _) = native_bytes(audia::FileSource::open(&sample.path).unwrap());
        assert!(from_file == bytes, "{}: a file differs from memory", sample.name);
    }
    check_seeking(sample, &bytes);
}

/// Blocks of `ima4` leave out the lowest 7 bits of the sample they start from.
fn is_near(found: &[u8], expected: &[u8]) -> bool {
    const HIDDEN_BITS: i32 = 0x7f;
    let samples = |bytes: &[u8]| -> Vec<_> {
        let words = bytes.as_chunks().0.iter();
        words.map(|&word| i32::from(i16::from_le_bytes(word))).collect()
    };
    let (found, expected) = (samples(found), samples(expected));
    found.len() == expected.len()
        && found
            .iter()
            .zip(expected)
            .all(|(found, expected)| (found - expected).abs() <= HIDDEN_BITS)
}

/// What follows after a seek has to be exactly the end of the whole.
fn check_seeking(sample: &Sample, whole: &[u8]) {
    let total = sample.number("samples");
    let sample_bytes = whole.len() / total as usize;
    let mut reader = AudioReader::new(sample.data.as_slice(), &ReaderOptions::default()).unwrap();
    for target in [total / 2, 0, total - 1, 1, total / 3, total, total + 5] {
        reader.seek(target).unwrap();
        let mut position = target.min(total);
        let mut bytes = Vec::new();
        while let Some(block) = reader.next_native().unwrap() {
            assert_eq!(block.position, position, "{}", sample.name);
            position += block.samples.len() as u64;
            block.samples.write_bytes(&mut bytes);
        }
        let expected = &whole[target.min(total) as usize * sample_bytes..];
        if sample.text("codec") == "adpcm_ima_qt" {
            assert!(is_near(&bytes, expected), "{}: seek to {target}", sample.name);
        } else {
            assert!(bytes == expected, "{}: seek to {target}", sample.name);
        }
    }
}

#[test]
fn wav() {
    for sample in samples("wav") {
        check_description(&sample);
        check_lossless(&sample);
    }
}

#[test]
fn dvd_audio() {
    for sample in samples("mpegps_music") {
        check_description(&sample);
        check_lossless(&sample);
    }
}

#[test]
fn caf() {
    for sample in samples("caf") {
        check_lossless(&sample);
    }
}

#[test]
fn adpcm() {
    for sample in samples("adpcm") {
        check_description(&sample);
        check_lossless(&sample);
    }
}

#[test]
fn gsm() {
    for sample in samples("gsm") {
        check_description(&sample);
        check_lossless(&sample);
    }
}

#[test]
fn flv() {
    for sample in ["flv", FLV_NEW].into_iter().flat_map(samples) {
        check_description(&sample);
        check_lossless(&sample);
    }
}

#[test]
fn matroska() {
    for sample in samples("matroska") {
        check_description(&sample);
        check_lossless(&sample);
    }
}

#[test]
fn wavpack() {
    for sample in samples("wavpack") {
        check_description(&sample);
        check_lossless(&sample);
    }
}

#[test]
fn ape() {
    for sample in samples("ape") {
        check_description(&sample);
        check_lossless(&sample);
    }
}

#[test]
fn aiff() {
    for sample in samples("aiff") {
        check_description(&sample);
        check_lossless(&sample);
    }
}

#[test]
fn au() {
    for sample in samples("au") {
        check_description(&sample);
        check_lossless(&sample);
    }
}

#[test]
fn flac() {
    for sample in ["flac", "oggflac", "m4a"].into_iter().flat_map(samples) {
        check_description(&sample);
        check_lossless(&sample);
    }
}

/// Decibels that lossy sound has to reach at least.
const MIN_SIGNAL_TO_NOISE: f64 = 55.0;
/// Only the rounding of the expected sound to 16 bits makes a difference, also in noise.
const MIN_OF_THE_SAME_STEPS: f64 = 70.0;
/// `just corpus` compares the spectra without the signs.
const MIN_WITH_RANDOM_SIGNS: f64 = 30.0;

fn signal_to_noise(expected: &[f32], found: &[f32]) -> f64 {
    let power = |values: &mut dyn Iterator<Item = f64>| values.map(|value| value * value).sum::<f64>();
    let signal = power(&mut expected.iter().map(|&value| f64::from(value)));
    let noise = power(&mut expected.iter().zip(found).map(|(&a, &b)| f64::from(a) - f64::from(b)));
    10.0 * (signal / noise).log10()
}

/// Returns the sound and what is expected, after checking everything but how near they are.
fn decode_lossy(sample: &Sample) -> (Vec<f32>, Vec<f32>) {
    let options = ReaderOptions::default();
    check_description(sample);
    let found = decode::<f32>(sample.data.as_slice(), &options).unwrap();
    let expected = decode::<f32>(sample.expected_sound(), &options).unwrap();
    assert_eq!(found.problems.count(), 0, "{}: {:?}", sample.name, found.problems);
    assert_eq!(found.samples.len(), expected.samples.len(), "{}", sample.name);
    // The expected sound has integers, which cannot be louder.
    let found_samples: Vec<_> = found.samples.iter().map(|value| value.clamp(-1.0, 1.0)).collect();
    (found_samples, expected.samples)
}

/// The packets of MPEG-TS tell what is not to be played, which ffmpeg ignores.
#[test]
fn opus_in_mpeg_ts_is_trimmed() {
    const DELAY: usize = 312;
    let options = ReaderOptions::default();
    let samples = samples(MPEG_TS_OPUS);
    assert_eq!(samples.len(), 2);
    for (sample, length) in samples.iter().zip([19_200, 9600]) {
        let info = probe(sample.data.as_slice(), &Control::default()).unwrap();
        assert_eq!(info.tracks[0].codec.to_string(), "opus", "{}", sample.name);
        assert_eq!(info.tracks[0].samples, Some(length as u64), "{}", sample.name);
        let channels = sample.number("channels") as usize;
        let found = decode::<f32>(sample.data.as_slice(), &options).unwrap();
        let expected = decode::<f32>(sample.expected_sound(), &options).unwrap();
        assert_eq!(found.problems.count(), 0, "{}: {:?}", sample.name, found.problems);
        assert_eq!(found.samples.len(), length * channels, "{}", sample.name);
        let ratio = signal_to_noise(
            &expected.samples[DELAY * channels..][..length * channels],
            &found.samples,
        );
        assert!(ratio > MIN_SIGNAL_TO_NOISE, "{}: {ratio} dB", sample.name);
    }
}

/// Without a list of edits, the description of the codec tells what is not to be played.
#[test]
fn opus_in_mp4_without_edits_skips_its_start() {
    for sample in samples(MP4_OPUS) {
        let mut data = sample.data.clone();
        let place = data.windows(4).position(|name| name == b"elst").unwrap();
        data[place..place + 4].copy_from_slice(b"free");
        let options = ReaderOptions::default();
        let whole = decode::<f32>(sample.data.as_slice(), &options).unwrap().samples;
        let found = decode::<f32>(data.as_slice(), &options).unwrap().samples;
        assert!(whole == found, "{}", sample.name);
    }
}

/// What follows after a seek has to be nearly the end of the whole, because the filters of Opus and Speex never forget completely.
#[test]
fn sound_that_never_settles() {
    const MIN_RATIO: f64 = 40.0;
    let options = ReaderOptions::default();
    for sample in [OPUS, FLV_NEW_OPUS, MP4_OPUS, SPEEX].into_iter().flat_map(samples) {
        let channels = sample.number("channels") as usize;
        let (whole, expected) = decode_lossy(&sample);
        let ratio = signal_to_noise(&expected, &whole);
        let least = if sample.text("codec") == SPEEX {
            MIN_OF_THE_SAME_STEPS
        } else {
            MIN_SIGNAL_TO_NOISE
        };
        assert!(ratio > least, "{}: {ratio} dB", sample.name);
        let total = sample.number("samples");
        let mut reader = AudioReader::new(sample.data.as_slice(), &options).unwrap();
        for target in [total / 2, 0, total - 500, 1, total / 3, total] {
            reader.seek(target).unwrap();
            let mut rest = Vec::new();
            while let Some(block) = reader.next_block().unwrap() {
                rest.extend_from_slice(block.samples);
            }
            let expected = &whole[target as usize * channels..];
            assert_eq!(rest.len(), expected.len(), "{}: seek to {target}", sample.name);
            let ratio = signal_to_noise(expected, &rest);
            assert!(
                rest == expected || ratio > MIN_RATIO,
                "{}: seek to {target}: {ratio} dB",
                sample.name
            );
        }
    }
}

#[test]
fn lossy() {
    for sample in LOSSY
        .into_iter()
        .filter(|name| ![OPUS, SPEEX].contains(name))
        .flat_map(samples)
    {
        let (found, expected) = decode_lossy(&sample);
        let ratio = signal_to_noise(&expected, &found);
        let least = if sample.text("codec") == NELLYMOSER {
            MIN_WITH_RANDOM_SIGNS
        } else {
            MIN_SIGNAL_TO_NOISE
        };
        assert!(ratio > least, "{}: {ratio} dB", sample.name);
        let (bytes, _) = native_bytes(sample.data.as_slice());
        check_seeking(&sample, &bytes);
    }
}

/// Files whose streams are read apart from each other, which needs `std`.
const SHARED_BY_STREAMS: [&str; 4] = ["two.ts", "two.avi", "two.flv", "two.vob"];

#[test]
fn tracks_tell_their_language_and_title() {
    let label = |language: &str, title: Option<&str>, is_default| TrackLabel {
        language: Some(language.to_owned()),
        title: title.map(str::to_owned),
        is_default,
    };
    let samples = samples("labels");
    assert_eq!(samples.len(), 7);
    for sample in samples {
        let info = probe(sample.data.as_slice(), &Control::default()).unwrap();
        let labels: Vec<_> = info.tracks.into_iter().map(|track| track.label).collect();
        let mut expected = match sample.name.as_str() {
            "polish.ts" => vec![label("pol", None, None)],
            "two.avi" => {
                let lektor = TrackLabel {
                    title: Some("Lektor".to_owned()),
                    ..TrackLabel::NONE
                };
                vec![lektor, TrackLabel::NONE]
            }
            "two.flv" | "two.vob" => vec![TrackLabel::NONE; 2],
            "two.ts" => vec![label("pol", None, None), label("eng", None, None)],
            _ => vec![
                label("pol", Some("Lektor"), Some(false)),
                label("eng", None, Some(true)),
            ],
        };
        if !cfg!(feature = "std") && SHARED_BY_STREAMS.contains(&&*sample.name) {
            expected.truncate(1);
        }
        assert_eq!(labels, expected, "{}", sample.name);
    }
}

/// The second track is longer, and its packets lie between those of the first one.
#[cfg(feature = "std")]
#[test]
fn every_track_can_be_played() {
    let samples = samples("labels");
    let played = |sample: &Sample, track: u32| {
        let options = ReaderOptions {
            track: Some(track),
            ..ReaderOptions::default()
        };
        let mut reader = AudioReader::new(sample.data.as_slice(), &options).unwrap();
        let mut all = Vec::new();
        while let Some(block) = reader.next_block().unwrap() {
            all.extend_from_slice(block.samples);
        }
        assert!(reader.problems().is_empty(), "{:?}", reader.problems());
        let half = all.len() / 2;
        reader.seek(half as u64).unwrap();
        let mut rest = Vec::new();
        while let Some(block) = reader.next_block().unwrap() {
            rest.extend_from_slice(block.samples);
        }
        assert_eq!(rest.len(), all.len() - half);
        all.len()
    };
    for sample in samples
        .iter()
        .filter(|sample| SHARED_BY_STREAMS.contains(&&*sample.name))
    {
        let (first, second) = (played(sample, 0), played(sample, 1));
        assert!(
            first >= 1600 && second >= first + 500,
            "{}: {first} {second}",
            sample.name
        );
    }
}

#[test]
fn unsupported_is_not_damaged() {
    for sample in samples("unsupported") {
        let info = probe(sample.data.as_slice(), &Control::default()).unwrap();
        assert_eq!(u64::from(info.tracks[0].sample_rate), sample.number("sample_rate"));
        let error = decode::<f32>(sample.data.as_slice(), &ReaderOptions::default()).err();
        assert_eq!(error.unwrap().kind(), ErrorKind::Unsupported, "{}", sample.name);
    }
}

#[test]
fn every_sample_type_describes_the_same_sound() {
    let sample = samples("wav")
        .into_iter()
        .find(|sample| sample.name == "s16_stereo.wav")
        .unwrap();
    let options = ReaderOptions::default();
    let int = decode::<i16>(sample.data.as_slice(), &options).unwrap();
    let wide = decode::<i32>(sample.data.as_slice(), &options).unwrap();
    let float = decode::<f32>(sample.data.as_slice(), &options).unwrap();
    assert_eq!(int.samples.len() as u64, 2 * sample.number("samples"));
    assert!(
        int.samples
            .iter()
            .zip(&wide.samples)
            .all(|(&int, &wide)| i32::from(int) << 16 == wide)
    );
    assert!(
        int.samples
            .iter()
            .zip(&float.samples)
            .all(|(&int, &float)| (f32::from(int) / 32768.0).to_bits() == float.to_bits())
    );
}

#[test]
fn strict_reading_stops_at_damage() {
    let sample = samples("wav")
        .into_iter()
        .find(|sample| sample.name == "s16_cut_short.wav")
        .unwrap();
    let options = ReaderOptions {
        strict: true,
        ..ReaderOptions::default()
    };
    let error = decode::<f32>(sample.data.as_slice(), &options).unwrap_err();
    assert!(error.is_damage());
    assert_eq!(error.offset(), Some(sample.data.len() as u64));
}

#[test]
fn the_delay_of_the_encoder_can_be_kept() {
    let trimmed = ReaderOptions::default();
    let whole = ReaderOptions {
        keep_delay: true,
        ..ReaderOptions::default()
    };
    let mut longest = 0;
    for sample in ["mpeg", "mp4", OPUS].into_iter().flat_map(samples) {
        let data = sample.data.as_slice();
        let mut demuxer = containers::open(data, &whole.control).unwrap();
        let track = demuxer.tracks()[0].clone();
        let time = loop {
            let packet = demuxer.next_packet().unwrap().unwrap();
            if packet.track == track.id {
                break packet.time.unwrap_or(0);
            }
        };
        let delay = track
            .time_base
            .to_samples(time, track.sample_rate)
            .min(0)
            .unsigned_abs();
        let short = decode::<f32>(data, &trimmed).unwrap();
        let long = decode::<f32>(data, &whole).unwrap();
        let start = delay as usize * usize::from(short.spec.channels.count());
        assert_eq!(
            long.samples[start..][..short.samples.len()],
            short.samples,
            "{}",
            sample.name
        );
        let mut reader = AudioReader::new(data, &whole).unwrap();
        reader.seek(delay).unwrap();
        assert_eq!(reader.next_block().unwrap().unwrap().position, delay, "{}", sample.name);
        longest = longest.max(delay);
    }
    assert!(longest > 0);
}

/// Fails for one packet, as a codec does with damaged data.
struct FailingOnce {
    inner: Box<dyn Decoder>,
    packets_before: u32,
}

impl Decoder for FailingOnce {
    fn decode(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> audia::Result<()> {
        let fails = self.packets_before == 0;
        self.packets_before = self.packets_before.wrapping_sub(1);
        if fails {
            return Err(Error::damaged("a frame that cannot be decoded", packet.offset));
        }
        self.inner.decode(packet, out)
    }

    fn reset(&mut self) {}
}

#[test]
fn silence_takes_the_place_of_a_damaged_packet() {
    const PACKET_VALUES: usize = 2 * 4096;
    let sample = samples("wav")
        .into_iter()
        .find(|sample| sample.name == "s16_stereo.wav")
        .unwrap();
    let options = ReaderOptions::default();
    let intact = decode::<i16>(sample.data.as_slice(), &options).unwrap().samples;

    let demuxer = containers::open(sample.data.as_slice(), &options.control).unwrap();
    let decoder = FailingOnce {
        inner: codecs::open(&demuxer.tracks()[0], &options.control).unwrap(),
        packets_before: 1,
    };
    let reader = AudioReader::with_decoder(demuxer, Box::new(decoder), &options).unwrap();
    let mut reader = reader.into_samples::<i16>();
    let mut damaged = Vec::new();
    while let Some(block) = reader.next_block().unwrap() {
        assert_eq!(block.position as usize * 2, damaged.len());
        damaged.extend_from_slice(block.samples);
    }

    let lost = PACKET_VALUES..2 * PACKET_VALUES;
    assert_eq!(damaged.len(), intact.len());
    assert!(damaged[lost.clone()].iter().all(|&value| value == 0));
    assert!(damaged[..lost.start] == intact[..lost.start] && damaged[lost.end..] == intact[lost.end..]);
    let problem = &reader.problems().listed()[0];
    assert_eq!((problem.kind, problem.track), (ProblemKind::Sound, Some(0)));
    assert_eq!(problem.offset, Some(44 + 4 * 4096));
    assert_eq!(problem.time.unwrap().as_millis(), 92);
}

#[test]
fn a_cancelled_reader_stops() {
    let sample = &samples("wav")[0];
    let options = ReaderOptions::default();
    let mut reader = AudioReader::new(sample.data.as_slice(), &options).unwrap();
    options.control.cancel.cancel();
    assert_eq!(reader.next_block().unwrap_err().kind(), ErrorKind::Cancelled);
}

/// The frames tell the rate, whatever the container says.
#[test]
fn mpeg_audio_in_containers_with_a_wrong_sample_rate() {
    const RATE: u32 = 32_000;
    const WRONG: u32 = RATE / 2;
    /// Elements of Matroska.
    const TRACKS: [u8; 4] = [0x16, 0x54, 0xae, 0x6b];
    const CHECKSUM: u8 = 0xbf;
    const VOID: u8 = 0xec;
    let options = ReaderOptions::default();
    let in_matroska = samples("webm").into_iter().filter(|sample| sample.name == "mp3.mka");
    let all: Vec<_> = in_matroska.chain(samples(MPEG_BOXES)).collect();
    assert_eq!(all.len(), 4);
    for sample in all {
        let (whole, expected) = decode_lossy(&sample);
        let ratio = signal_to_noise(&expected, &whole);
        assert!(ratio > MIN_SIGNAL_TO_NOISE, "{}: {ratio} dB", sample.name);
        let mut data = sample.data.clone();
        let mut put = |name: &[u8], behind: usize, value: &[u8]| {
            let place = data.windows(name.len()).position(|bytes| bytes == name).unwrap() + behind;
            data[place..place + value.len()].copy_from_slice(value);
        };
        match sample.name.as_str() {
            "mp3.mka" => {
                put(&f64::from(RATE).to_be_bytes(), 0, &f64::from(WRONG).to_be_bytes());
                // The checksum of the tracks becomes free room.
                let tracks = data.windows(4).rposition(|bytes| bytes == TRACKS).unwrap();
                let checksum = data[tracks..].iter().position(|&byte| byte == CHECKSUM).unwrap();
                data[tracks + checksum] = VOID;
            }
            "mp3.caf" => put(b"desc", 12, &f64::from(WRONG).to_be_bytes()),
            name => {
                let is_mp4 = name.ends_with(".mp4");
                let entry = if is_mp4 { b"mp4a" } else { b".mp2" };
                put(entry, 28, &(WRONG << 16).to_be_bytes());
                put(b"mdhd", 16, &WRONG.to_be_bytes());
                // Edits last longer as well.
                let movie_unit = if is_mp4 { 500 } else { WRONG };
                put(b"mvhd", 16, &movie_unit.to_be_bytes());
            }
        }
        assert!(data != sample.data, "{}", sample.name);
        let mut reader = AudioReader::new(data.as_slice(), &options).unwrap();
        assert_eq!(reader.track().sample_rate, RATE, "{}", sample.name);
        let found = decode::<f32>(data.as_slice(), &options).unwrap();
        assert_eq!(found.problems.count(), 0, "{}: {:?}", sample.name, found.problems);
        assert_eq!(found.samples.len(), whole.len(), "{}", sample.name);
        assert!(signal_to_noise(&whole, &found.samples) > 100.0, "{}", sample.name);
        let target = whole.len() / 2;
        reader.seek(target as u64).unwrap();
        let block = reader.next_block().unwrap().unwrap();
        assert_eq!(
            (block.position, block.spec.sample_rate),
            (target as u64, RATE),
            "{}",
            sample.name
        );
    }
}
