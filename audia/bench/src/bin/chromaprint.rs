//! Compares the fingerprints of whole files with those of rusty-chromaprint: how many words and bits are the same, and whether its comparison takes ours for the same sound.
//!
//! Also prints how long both take for the same decoded samples.
//!
//! Usage: chromaprint <files>...

use std::{env, error::Error, process::ExitCode, time::Instant};

use audia::{
    AudioReader, FileSource, ReaderOptions,
    fingerprint::{FingerprintOptions, Fingerprinter as Ours, fingerprint},
};
use rusty_chromaprint::{Configuration, Fingerprinter, match_fingerprints};

const BITS_OF_WORD: f64 = 32.0;

fn words_of_the_other(path: &str, configuration: &Configuration) -> Result<Vec<u32>, Box<dyn Error>> {
    let mut reader = AudioReader::new(FileSource::open(path)?, &ReaderOptions::default())?.into_samples::<i16>();
    let track = reader.track();
    let mut printer = Fingerprinter::new(configuration);
    printer.start(track.sample_rate, track.channels.count().into())?;
    while let Some(block) = reader.next_block()? {
        printer.consume(block.samples);
    }
    printer.finish();
    Ok(printer.fingerprint().to_vec())
}

fn compare(path: &str) -> Result<(), Box<dyn Error>> {
    let ours = fingerprint(FileSource::open(path)?, &FingerprintOptions::default())?;
    let ours = ours.words.as_slice();
    for (name, configuration) in [
        ("preset_test1", Configuration::preset_test1()),
        ("preset_test2", Configuration::preset_test2()),
    ] {
        let theirs = words_of_the_other(path, &configuration)?;
        let pairs = ours.iter().zip(&theirs);
        let count = ours.len().min(theirs.len()).max(1) as f64;
        let same = pairs.clone().filter(|(a, b)| a == b).count() as f64 / count;
        let bits = pairs.map(|(a, b)| (a ^ b).count_ones()).sum::<u32>();
        let segments = match_fingerprints(ours, &theirs, &configuration)?;
        println!(
            "{path}: {name}: {} and {} words, {:.1} % of the words equal, {:.2} % of the bits differ, segments (words, score): {:?}",
            ours.len(),
            theirs.len(),
            100.0 * same,
            100.0 * f64::from(bits) / count / BITS_OF_WORD,
            segments
                .iter()
                .map(|segment| (segment.items_count, segment.score))
                .collect::<Vec<_>>()
        );
    }
    Ok(())
}

/// Milliseconds for the fingerprint alone, ours from `f32` and the other one from `i16`, as both take them.
fn measure(path: &str) -> Result<(), Box<dyn Error>> {
    let mut reader = AudioReader::new(FileSource::open(path)?, &ReaderOptions::default())?;
    let (rate, channels) = (reader.track().sample_rate, reader.track().channels.count());
    let mut samples: Vec<f32> = Vec::new();
    while let Some(block) = reader.next_block()? {
        samples.extend(block.samples);
    }
    let whole: Vec<i16> = samples.iter().map(|sample| (sample * 32767.0) as i16).collect();
    let block = 1152 * usize::from(channels);

    let start = Instant::now();
    let mut ours = Ours::new(rate, channels)?;
    samples.chunks(block).for_each(|piece| ours.push(piece));
    let words = ours.finish().words.len();
    let own_time = start.elapsed();

    let configuration = Configuration::preset_test1();
    let start = Instant::now();
    let mut theirs = Fingerprinter::new(&configuration);
    theirs.start(rate, channels.into())?;
    whole.chunks(block).for_each(|piece| theirs.consume(piece));
    theirs.finish();
    println!(
        "{path}: {words} words in {own_time:.0?}, rusty-chromaprint {:.0?}",
        start.elapsed()
    );
    Ok(())
}

fn main() -> ExitCode {
    let mut code = ExitCode::SUCCESS;
    for path in env::args().skip(1) {
        if let Err(error) = compare(&path).and_then(|()| measure(&path)) {
            eprintln!("{path}: {error}");
            code = ExitCode::FAILURE;
        }
    }
    code
}
