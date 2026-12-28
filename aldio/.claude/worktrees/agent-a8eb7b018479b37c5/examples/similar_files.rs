//! Finds files that sound the same, music as well as videos with sound: `cargo run --release --example similar_files -- *.mp3 *.mp4`

#![expect(clippy::print_stdout, clippy::print_stderr, reason = "a program for the terminal")]

use std::{
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

use aldio::{
    Cancel, Control, FileSource, ReaderOptions, Result,
    fingerprint::{CompareOptions, Fingerprint, FingerprintOptions, Index, Match, fingerprint},
    probe,
    tags::{self, TagKey, TagOptions},
};
use rayon::prelude::*;

/// What an application keeps of each file, for example in a cache on the disk (feature `serde`).
struct Entry {
    path: PathBuf,
    duration: Duration,
    /// Bits per second.
    bit_rate: Option<u64>,
    title: String,
    artist: String,
    fingerprint: Fingerprint,
}

fn read(path: PathBuf, control: &Control) -> Result<Entry> {
    let info = probe(FileSource::open(&path)?, control)?;
    // Tags of a file that has none, or broken ones, are no reason to leave it out.
    let options = TagOptions {
        control: control.clone(),
        ..TagOptions::default()
    };
    let tags = tags::read(FileSource::open(&path)?, &options).unwrap_or_default();
    let text = |key: &TagKey| tags.get(key).unwrap_or_default().to_owned();

    // Without a number of a track the first one with sound is taken, also of a video.
    let options = FingerprintOptions {
        reader: ReaderOptions {
            control: control.clone(),
            ..ReaderOptions::default()
        },
        ..FingerprintOptions::default()
    };
    let fingerprint = fingerprint(FileSource::open(&path)?, &options)?;
    let track = info.tracks.first();
    Ok(Entry {
        duration: track
            .and_then(aldio::media::Track::duration)
            .unwrap_or_else(|| fingerprint.duration()),
        bit_rate: track.and_then(aldio::media::Track::bit_rate),
        title: text(&TagKey::Title),
        artist: text(&TagKey::Artist),
        path,
        fingerprint,
    })
}

fn main() -> Result<()> {
    /// Of the shorter file that has to be in the other one.
    const LEAST_PART: f64 = 0.5;
    // Set by a button of the application; everything below then returns an error of the kind `Cancelled` within 50 ms.
    let stop = Arc::new(AtomicBool::new(false));
    let control = Control {
        cancel: Cancel::from_flag(stop),
        ..Control::default()
    };

    let paths: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let read_or_tell = |path: PathBuf| match read(path.clone(), &control) {
        Ok(entry) => Some(entry),
        Err(error) => {
            eprintln!("{}: {error}", path.display());
            None
        }
    };
    let entries: Vec<Entry> = paths.into_par_iter().filter_map(read_or_tell).collect();
    for entry in &entries {
        let bit_rate = entry.bit_rate.unwrap_or(0) / 1000;
        println!(
            "{}: {:.0?}, {bit_rate} kb/s, {:?} by {:?}",
            entry.path.display(),
            entry.duration,
            entry.title,
            entry.artist
        );
    }

    // The index compares only files that share something, not every pair.
    let index = Index::new(
        entries.iter().map(|entry| entry.fingerprint.clone()).collect(),
        &control,
    )?;
    let options = CompareOptions {
        control: control.clone(),
        min_duration: Duration::from_secs(10),
        max_difference: 3.0,
        is_whole_part_limited: false,
    };
    (0..entries.len()).into_par_iter().try_for_each(|number| {
        for similar in index.similar_behind(number, &options)? {
            let (Some(first), Some(second)) = (entries.get(number), entries.get(similar.file)) else {
                continue;
            };
            let shared = Match::total_duration(&similar.matches);
            if shared >= first.duration.min(second.duration).mul_f64(LEAST_PART) {
                println!(
                    "{} and {} share {shared:.0?}",
                    first.path.display(),
                    second.path.display()
                );
            }
        }
        Ok(())
    })
}
