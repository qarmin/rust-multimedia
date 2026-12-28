//! Compares the fingerprints of whole files with those of rusty-chromaprint: how many words and bits are the same, and whether its comparison takes ours for the same sound.
//!
//! Usage: chromaprint <files>...

use std::{env, error::Error, process::ExitCode};

use aldio::{
    AudioReader, FileSource, ReaderOptions,
    fingerprint::{FingerprintOptions, fingerprint},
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

fn main() -> ExitCode {
    let mut code = ExitCode::SUCCESS;
    for path in env::args().skip(1) {
        if let Err(error) = compare(&path) {
            eprintln!("{path}: {error}");
            code = ExitCode::FAILURE;
        }
    }
    code
}
