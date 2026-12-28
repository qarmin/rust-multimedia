//! Finds files that sound the same, music as well as videos with sound: `cargo run --release --example similar_files -- *.mp3 *.mp4`

#![expect(clippy::print_stdout, clippy::print_stderr, reason = "a program for the terminal")]

use std::{
    path::PathBuf,
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

use aldio::{
    Cancel, Control, FileSource, ReaderOptions, Result,
    fingerprint::{
        CompareOptions, Fingerprint, FingerprintOptions, Index, Relation, RelationLimits, Shared, fingerprint,
    },
    overview,
    tags::{TagKey, TagOptions},
};
use rayon::prelude::*;

/// What an application keeps of each file, for example in a cache on the disk (feature `serde`).
struct Entry {
    path: PathBuf,
    duration: Duration,
    kilobits: Option<u32>,
    title: String,
    artist: String,
    year: String,
    genre: String,
    fingerprint: Fingerprint,
}

fn read(path: PathBuf, control: &Control) -> Result<Entry> {
    // Reads only a few places of the file, however long it is. Damaged tags are no reason to leave it out.
    let options = TagOptions {
        control: control.clone(),
        ..TagOptions::default()
    };
    let found = overview(FileSource::open(&path)?, &options)?;
    let text = |key: &TagKey| found.tags.get(key).unwrap_or_default().to_owned();

    // Without a number of a track the first one with sound is taken, also of a video.
    let options = FingerprintOptions {
        reader: ReaderOptions {
            control: control.clone(),
            ..ReaderOptions::default()
        },
        ..FingerprintOptions::default()
    };
    let fingerprint = fingerprint(FileSource::open(&path)?, &options)?;
    Ok(Entry {
        duration: found.duration().unwrap_or_else(|| fingerprint.duration()),
        kilobits: found.kilobits(),
        title: text(&TagKey::Title),
        artist: text(&TagKey::Artist),
        year: found.tags.year().unwrap_or_default().to_owned(),
        genre: text(&TagKey::Genre),
        path,
        fingerprint,
    })
}

fn main() -> Result<()> {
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
        let kilobits = entry.kilobits.unwrap_or(0);
        println!(
            "{}: {:.0?}, {kilobits} kb/s, {:?} by {:?}, {} {}",
            entry.path.display(),
            entry.duration,
            entry.title,
            entry.artist,
            entry.year,
            entry.genre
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
        ..CompareOptions::default()
    };
    // Jingles and other parts that are less than a quarter of the shorter file are not worth a word.
    let limits = RelationLimits {
        overlap: 0.25,
        ..RelationLimits::default()
    };
    (0..entries.len()).into_par_iter().try_for_each(|number| {
        for similar in index.similar_behind(number, &options)? {
            let (Some(first), Some(second)) = (entries.get(number), entries.get(similar.file)) else {
                continue;
            };
            let shared = Shared::new(&first.fingerprint, &second.fingerprint, &similar.matches);
            let verdict = match shared.relation(&limits) {
                Relation::Same => "sounds the same as",
                Relation::FirstContainsSecond => "contains",
                Relation::SecondContainsFirst => "is a part of",
                Relation::Overlap => "shares a part with",
                Relation::Different => continue,
            };
            println!("{} {verdict} {}", first.path.display(), second.path.display());
        }
        Ok(())
    })
}
