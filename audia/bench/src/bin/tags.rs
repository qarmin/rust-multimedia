//! Compares what czkawka shows of a song, read by lofty in the way of czkawka, with `audia::overview`.
//!
//! Usage: tags [--all] [--own] <files or directories>...
//!
//! `--all` also shows what only audia reads, `--own` leaves lofty out.

use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    path::{Path, PathBuf},
    process::ExitCode,
    time::{Duration, Instant},
};

use audia::{
    FileSource, Overview, overview,
    tags::{TagKey, TagOptions},
};
use lofty::{
    file::{AudioFile, TaggedFileExt},
    read_from,
    tag::ItemKey,
};

/// Rounding of bit rates that is no difference.
const NEAR_KILOBITS: u32 = 1;

const FIELDS: [&str; 6] = ["title", "artist", "year", "genre", "seconds", "kilobits"];

#[derive(Default)]
struct Song {
    texts: [String; 4],
    seconds: u32,
    kilobits: u32,
}

impl Song {
    fn field(&self, number: usize) -> String {
        match number {
            4 => self.seconds.to_string(),
            5 => self.kilobits.to_string(),
            text => self.texts[text].clone(),
        }
    }

    fn is_same(&self, other: &Self, number: usize) -> bool {
        match number {
            5 => self.kilobits.abs_diff(other.kilobits) <= NEAR_KILOBITS,
            _ => self.field(number) == other.field(number),
        }
    }
}

/// Whole seconds, but not 0 for anything that can be heard.
fn seconds(duration: Duration) -> u32 {
    if duration.as_millis() == 0 {
        0
    } else {
        (duration.as_secs() as u32).max(1)
    }
}

fn by_lofty(path: &Path) -> Option<Song> {
    const KEYS: [ItemKey; 4] = [ItemKey::TrackTitle, ItemKey::TrackArtist, ItemKey::Year, ItemKey::Genre];
    let file = read_from(&mut File::open(path).ok()?).ok()?;
    let properties = file.properties();
    let texts = KEYS.map(|key| {
        let tags = file.primary_tag().into_iter().chain(file.tags());
        let mut values = tags
            .filter_map(|tag| tag.get_string(key))
            .filter(|value| !value.is_empty());
        values.next().unwrap_or_default().to_owned()
    });
    Some(Song {
        texts,
        seconds: seconds(properties.duration()),
        kilobits: properties.audio_bitrate().unwrap_or(0),
    })
}

fn by_audia(path: &Path) -> audia::Result<Song> {
    let found: Overview = overview(FileSource::open(path)?, &TagOptions::default())?;
    let text = |key: &TagKey| found.tags.get(key).unwrap_or_default().to_owned();
    Ok(Song {
        texts: [
            text(&TagKey::Title),
            text(&TagKey::Artist),
            found.tags.year().unwrap_or_default().to_owned(),
            text(&TagKey::Genre),
        ],
        seconds: seconds(found.duration().unwrap_or_default()),
        kilobits: found.kilobits().unwrap_or(0),
    })
}

fn collect(path: PathBuf, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    if path.is_dir() {
        for entry in fs::read_dir(path)? {
            collect(entry?.path(), files)?;
        }
    } else {
        files.push(path);
    }
    Ok(())
}

fn main() -> ExitCode {
    let (options, paths): (Vec<String>, Vec<String>) = env::args().skip(1).partition(|text| text.starts_with("--"));
    let has = |name: &str| options.iter().any(|option| option == name);
    let (is_all, is_own) = (has("--all"), has("--own"));
    let mut files = Vec::new();
    for path in paths {
        if let Err(error) = collect(path.clone().into(), &mut files) {
            eprintln!("{path}: {error}");
            return ExitCode::FAILURE;
        }
    }
    files.sort();

    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut times = [Duration::ZERO; 2];
    for path in &files {
        let start = Instant::now();
        let theirs = if is_own { None } else { by_lofty(path) };
        times[0] += start.elapsed();
        let start = Instant::now();
        let ours = by_audia(path);
        times[1] += start.elapsed();

        let name = path.display();
        let result = match (&theirs, &ours) {
            (None, Err(_)) => "read by neither".to_owned(),
            (Some(_), Err(error)) => {
                println!("{name}: only lofty: {error}");
                "read only by lofty".to_owned()
            }
            (None, Ok(ours)) => {
                if is_all {
                    println!(
                        "{name}: only audia: {:?}",
                        [0, 1, 2, 3, 4, 5].map(|number| ours.field(number))
                    );
                }
                "read only by audia".to_owned()
            }
            (Some(theirs), Ok(ours)) => {
                let differing = (0..FIELDS.len()).filter(|&number| !theirs.is_same(ours, number));
                for number in differing.clone() {
                    println!(
                        "{name}: {}: lofty {:?}, audia {:?}",
                        FIELDS[number],
                        theirs.field(number),
                        ours.field(number)
                    );
                    *counts.entry(format!("other {}", FIELDS[number])).or_default() += 1;
                }
                "read by both".to_owned()
            }
        };
        *counts.entry(result).or_default() += 1;
    }
    println!(
        "{} files, {counts:?}, lofty {:?}, audia {:?}",
        files.len(),
        times[0],
        times[1]
    );
    ExitCode::SUCCESS
}
