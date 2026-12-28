//! Sound at another sample rate than that of the file.

use aldio::{
    AudioReader, ErrorKind, ReaderOptions, decode,
    samples::{Channels, MixDown, SampleFormat},
};

use crate::samples::samples;

const SPEECH_RATE: u32 = 16_000;

fn options(sample_rate: u32) -> ReaderOptions {
    ReaderOptions {
        mix: Some(MixDown::Mono),
        sample_rate: Some(sample_rate),
        ..ReaderOptions::default()
    }
}

#[test]
fn files_come_at_the_wanted_rate() {
    for sample in samples("wav").iter().chain(&samples("flac")) {
        let decoded = decode::<f32>(sample.data.as_slice(), &options(SPEECH_RATE)).unwrap();
        let plain = decode::<f32>(sample.data.as_slice(), &ReaderOptions::default()).unwrap();
        let old_len = plain.samples.len() as u64 / u64::from(plain.spec.channels.count());
        let len = (old_len * u64::from(SPEECH_RATE)).div_ceil(u64::from(plain.spec.sample_rate));
        assert_eq!(decoded.samples.len() as u64, len, "{}", sample.name);
        assert_eq!(decoded.spec.sample_rate, SPEECH_RATE, "{}", sample.name);
        assert_eq!(decoded.spec.channels, Channels::MONO, "{}", sample.name);
        assert_eq!(decoded.spec.format, SampleFormat::F32, "{}", sample.name);
    }
}

#[test]
fn a_seek_leads_to_the_same_samples() {
    let samples = samples("wav");
    let sample = samples.iter().find(|sample| sample.name == "s16_stereo.wav").unwrap();
    let whole = decode::<f32>(sample.data.as_slice(), &options(SPEECH_RATE))
        .unwrap()
        .samples;
    let (rate, len) = (sample.number("sample_rate"), sample.number("samples"));
    let mut reader = AudioReader::new(sample.data.as_slice(), &options(SPEECH_RATE)).unwrap();
    for place in [4000, 0, 1, 777, len - 5, len, len + 100] {
        reader.seek(place).unwrap();
        let mut position = (place * u64::from(SPEECH_RATE)).div_ceil(rate);
        let start = whole.len().min(position as usize);
        let mut found = Vec::new();
        while let Some(block) = reader.next_block().unwrap() {
            assert_eq!(block.position, position, "{place}");
            position += block.samples.len() as u64;
            found.extend_from_slice(block.samples);
        }
        assert_eq!(found, whole[start..], "{place}");
    }
}

#[test]
fn the_rate_of_the_file_changes_nothing() {
    let samples = samples("wav");
    let sample = samples.iter().find(|sample| sample.name == "s16_stereo.wav").unwrap();
    let options = ReaderOptions {
        sample_rate: Some(sample.number("sample_rate") as u32),
        ..ReaderOptions::default()
    };
    let same = decode::<i16>(sample.data.as_slice(), &options).unwrap();
    let plain = decode::<i16>(sample.data.as_slice(), &ReaderOptions::default()).unwrap();
    assert_eq!(same.samples, plain.samples);
}

#[test]
fn a_senseless_rate_is_refused() {
    let samples = samples("wav");
    let error = decode::<f32>(samples[0].data.as_slice(), &options(0)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidRequest);
}
