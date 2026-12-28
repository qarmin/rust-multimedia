//! The functions of czkawka that use symphonia, lofty and rusty-chromaprint, with the same signatures and results, written with aldio alone. They show that nothing is missing; `docs/MIGRATION.md` explains the differences.

use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
    time::Duration,
};

use aldio::{
    Cancel, Control, ErrorKind, FileSource, ReaderOptions,
    check::{CheckOptions, Verdict, check},
    containers::ContainerFormat,
    fingerprint::{CompareOptions, Fingerprint, FingerprintOptions, Index, Relation, RelationLimits, Shared, analyze},
    overview, probe,
    tags::{TagEdit, TagKey, TagOptions, write_file},
};

use crate::{
    fingerprint::{RATE, music},
    samples::samples,
};

fn control(stop: &Arc<AtomicBool>) -> Control {
    Control {
        cancel: Cancel::from_flag(Arc::clone(stop)),
        ..Control::default()
    }
}

#[derive(Debug, PartialEq, Eq)]
enum AudioCheckError {
    UnsupportedCodec,
    Other(String),
}

/// `helpers/audio_checker.rs`, for "broken files".
fn parse_audio_file(file: File, path: &Path, stop: &Arc<AtomicBool>) -> Result<Option<()>, AudioCheckError> {
    let options = CheckOptions {
        control: control(stop),
        stop_early: true,
        ..CheckOptions::default()
    };
    let report = match FileSource::from_open(file, path).and_then(|source| check(source, &options)) {
        Ok(report) => report,
        Err(error) if error.kind() == ErrorKind::Cancelled => return Ok(None),
        Err(error) => return Err(AudioCheckError::Other(error.to_string())),
    };
    match report.verdict {
        Verdict::Intact => Ok(Some(())),
        // A file whose name says that it is sound and that nothing recognizes is broken for czkawka.
        Verdict::Unsupported if report.is_unrecognized() => Err(AudioCheckError::Other(report.unsupported.join(", "))),
        Verdict::Unsupported => Err(AudioCheckError::UnsupportedCodec),
        Verdict::Damaged => {
            let first = report.problems.listed().first().map(ToString::to_string);
            Err(AudioCheckError::Other(first.unwrap_or_default()))
        }
    }
}

/// `common/audio_fingerprint.rs`, for "same music" and "similar videos". A silent file has an empty fingerprint.
fn calc_fingerprint_and_duration(path: &Path, stop: &Arc<AtomicBool>) -> Result<Option<(Vec<u32>, u32)>, String> {
    let options = FingerprintOptions {
        reader: ReaderOptions {
            control: control(stop),
            ..ReaderOptions::default()
        },
        ..FingerprintOptions::default()
    };
    match FileSource::open(path).and_then(|source| analyze(source, &options)) {
        Ok(found) => {
            let seconds = found.duration.as_secs() as u32;
            let words = if found.is_silent() {
                Vec::new()
            } else {
                found.fingerprint.words
            };
            Ok(Some((words, seconds)))
        }
        Err(error) if error.kind() == ErrorKind::Cancelled => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

#[derive(Debug, Clone, Default)]
struct MusicEntry {
    path: PathBuf,
    fingerprint: Vec<u32>,
    track_title: String,
    track_artist: String,
    year: String,
    length: u32,
    genre: String,
    bitrate: u32,
}

/// `read_single_file_tags` of `same_music/core.rs`.
fn read_single_file_tags(path: &Path, mut entry: MusicEntry, stop: &Arc<AtomicBool>) -> Option<MusicEntry> {
    let options = TagOptions {
        control: control(stop),
        ..TagOptions::default()
    };
    let found = match FileSource::open(path).and_then(|source| overview(source, &options)) {
        Ok(found) => found,
        Err(error) if matches!(error.kind(), ErrorKind::Io | ErrorKind::Cancelled) => return None,
        Err(_) => return Some(entry),
    };
    let text = |key: &TagKey| found.tags.get(key).unwrap_or_default().to_owned();
    entry.track_title = text(&TagKey::Title);
    entry.track_artist = text(&TagKey::Artist);
    entry.genre = text(&TagKey::Genre);
    entry.year = found.tags.year().unwrap_or_default().to_owned();
    entry.bitrate = found.kilobits().unwrap_or(0);
    let duration = found.duration().unwrap_or_default();
    entry.length = if duration.is_zero() {
        0
    } else {
        duration.as_secs().max(1) as u32
    };
    Some(entry)
}

/// `compare_fingerprints` of `same_music/core.rs`: every file belongs to one group at most.
fn groups_by_content(entries: &[MusicEntry], least: Duration, stop: &Arc<AtomicBool>) -> Option<Vec<Vec<PathBuf>>> {
    let options = CompareOptions {
        control: control(stop),
        min_duration: least,
        ..CompareOptions::default()
    };
    let words = |entry: &MusicEntry| Fingerprint {
        words: entry.fingerprint.clone(),
    };
    let index = Index::new(entries.iter().map(words).collect(), &options.control).ok()?;
    let mut is_used = vec![false; entries.len()];
    let mut groups = Vec::new();
    for number in 0..entries.len() {
        if is_used[number] {
            continue;
        }
        let similar = index.similar_behind(number, &options).ok()?;
        let new: Vec<_> = similar
            .iter()
            .map(|one| one.file)
            .filter(|&file| !is_used[file])
            .collect();
        if !new.is_empty() {
            let group = new.into_iter().chain([number]);
            groups.push(
                group
                    .map(|file| {
                        is_used[file] = true;
                        entries[file].path.clone()
                    })
                    .collect(),
            );
        }
    }
    Some(groups)
}

/// The middle of `compare_audio_fingerprints` of `similar_videos/core.rs`.
fn are_videos_similar(first: &[u32], second: &[u32], preset: AudioPreset) -> bool {
    let [first, second] = [first, second].map(|words| Fingerprint { words: words.to_vec() });
    let options = CompareOptions::default();
    let matches = aldio::fingerprint::compare(&first, &second, &options).unwrap();
    let limits = match preset {
        AudioPreset::Identical => RelationLimits {
            same: 0.85,
            ..RelationLimits::default()
        },
        AudioPreset::Clip => RelationLimits::default(),
        AudioPreset::Similar => RelationLimits {
            overlap: 0.25,
            ..RelationLimits::default()
        },
    };
    match Shared::new(&first, &second, &matches).relation(&limits) {
        Relation::Same => true,
        Relation::FirstContainsSecond | Relation::SecondContainsFirst => preset != AudioPreset::Identical,
        Relation::Overlap => preset == AudioPreset::Similar,
        Relation::Different => false,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AudioPreset {
    Identical,
    Clip,
    Similar,
}

fn folder(name: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tmp/test_out/czkawka")
        .join(name);
    fs::create_dir_all(&folder).unwrap();
    folder
}

fn write_wav(path: &Path, samples: &[f32]) {
    const HEADER_BYTES: u32 = 36;
    let bytes = samples.len() as u32 * 2;
    let mut data = Vec::new();
    data.extend(b"RIFF");
    data.extend((HEADER_BYTES + bytes).to_le_bytes());
    data.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    data.extend(RATE.to_le_bytes());
    data.extend((RATE * 2).to_le_bytes());
    data.extend(b"\x02\0\x10\0data");
    data.extend(bytes.to_le_bytes());
    data.extend(
        samples
            .iter()
            .flat_map(|sample| ((sample * 32767.0) as i16).to_le_bytes()),
    );
    File::create(path).unwrap().write_all(&data).unwrap();
}

fn never() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

#[test]
fn broken_files() {
    let state = |path: &Path, stop: &Arc<AtomicBool>| parse_audio_file(File::open(path).unwrap(), path, stop);
    let folder = folder("broken");
    for directory in ["flac", "mpeg", "vorbis", "mp4", "aac", "webm"] {
        for sample in samples(directory) {
            assert_eq!(state(&sample.path, &never()), Ok(Some(())), "{}", sample.name);
            let stopped = Arc::new(AtomicBool::new(true));
            assert_eq!(state(&sample.path, &stopped), Ok(None), "{}", sample.name);
        }
    }
    let flac = samples("flac").swap_remove(0);
    let cut = folder.join("cut.flac");
    fs::write(&cut, &flac.data[..flac.data.len() / 2]).unwrap();
    let text = folder.join("text.mp3");
    fs::write(&text, "not found".repeat(100)).unwrap();
    for path in [cut, text] {
        assert!(matches!(state(&path, &never()), Err(AudioCheckError::Other(message)) if !message.is_empty()));
    }
    let wma = samples("unsupported")
        .into_iter()
        .find(|sample| sample.name == "speech.wma");
    assert_eq!(
        state(&wma.unwrap().path, &never()),
        Err(AudioCheckError::UnsupportedCodec)
    );
}

#[test]
fn same_music_by_content() {
    const SECOND: usize = RATE as usize;
    let folder = folder("music");
    let (song, other) = (music(21, 40), music(22, 40));
    let louder: Vec<_> = song.iter().map(|sample| (sample * 3.0).clamp(-1.0, 1.0)).collect();
    let sounds = [
        ("a_song.wav", song.clone()),
        ("b_louder.wav", louder),
        ("c_other.wav", other),
        ("d_part.wav", song[15 * SECOND..].to_vec()),
        ("e_silence.wav", vec![0.0; 30 * SECOND]),
        ("f_more_silence.wav", vec![0.0; 30 * SECOND]),
    ];
    let mut entries = Vec::new();
    for (name, sound) in &sounds {
        let path = folder.join(name);
        write_wav(&path, sound);
        let (fingerprint, seconds) = calc_fingerprint_and_duration(&path, &never()).unwrap().unwrap();
        assert_eq!(seconds as usize, sound.len() / SECOND);
        assert_eq!(fingerprint.is_empty(), name.contains("silence"));
        entries.push(MusicEntry {
            path,
            fingerprint,
            ..MusicEntry::default()
        });
    }
    let groups = groups_by_content(&entries, Duration::from_secs(10), &never()).unwrap();
    let names: Vec<Vec<_>> = groups
        .iter()
        .map(|group| {
            group
                .iter()
                .map(|path| path.file_name().unwrap().to_str().unwrap())
                .collect()
        })
        .collect();
    assert_eq!(names, [["b_louder.wav", "d_part.wav", "a_song.wav"]]);
    let stopped = Arc::new(AtomicBool::new(true));
    assert_eq!(calc_fingerprint_and_duration(&entries[0].path, &stopped), Ok(None));
    assert_eq!(groups_by_content(&entries, Duration::from_secs(10), &stopped), None);

    let similar = |first: usize, second: usize| {
        [AudioPreset::Identical, AudioPreset::Clip, AudioPreset::Similar]
            .map(|preset| are_videos_similar(&entries[first].fingerprint, &entries[second].fingerprint, preset))
    };
    assert_eq!(similar(0, 1), [true, true, true]);
    assert_eq!(similar(0, 3), [false, true, true]);
    assert_eq!(similar(0, 2), [false, false, false]);
    assert_eq!(similar(4, 5), [false, false, false]);
}

#[test]
fn same_music_by_tags() {
    let folder = folder("tags");
    for (directory, name) in [
        ("flac", "s16_stereo.flac"),
        ("mpeg", "l3_128k_joint.mp3"),
        ("mp4", "aac_stereo.m4a"),
    ] {
        let sample = samples(directory)
            .into_iter()
            .find(|sample| sample.name == name)
            .unwrap();
        let path = folder.join(name);
        fs::write(&path, &sample.data).unwrap();
        let edit = TagEdit::default()
            .set(TagKey::Title, "Title")
            .set(TagKey::Artist, "Artist")
            .set(TagKey::Date, "2024-05-01")
            .set(TagKey::Genre, "Rock");
        write_file(&path, &edit, &Control::default()).unwrap();
        let entry = read_single_file_tags(&path, MusicEntry::default(), &never()).unwrap();
        let texts = [&entry.track_title, &entry.track_artist, &entry.year, &entry.genre];
        assert_eq!(texts, ["Title", "Artist", "2024", "Rock"], "{name}");
        assert!(entry.length >= 1 && entry.bitrate > 0, "{name}: {entry:?}");
        assert!(read_single_file_tags(&path, entry, &Arc::new(AtomicBool::new(true))).is_none());
    }
    assert!(read_single_file_tags(&folder.join("nothing.mp3"), MusicEntry::default(), &never()).is_none());
}

/// `AUDIO_FILES_TAGS_EXTENSIONS` of `common/consts.rs` can be made of what the library knows.
#[test]
fn files_are_chosen_by_their_names() {
    const TAGS_EXTENSIONS: [&str; 27] = [
        "mp3", "mp2", "mp1", "flac", "wav", "wave", "ogg", "oga", "opus", "aac", "wma", "aiff", "aif", "afc", "aifc",
        "m4a", "m4b", "m4p", "mp4a", "mp2a", "mpga", "m3a", "ape", "wv", "mpc", "spx", "weba",
    ];
    let known: Vec<_> = ContainerFormat::ALL
        .iter()
        .flat_map(|format| format.extensions())
        .collect();
    for extension in TAGS_EXTENSIONS {
        assert_eq!(
            known.iter().filter(|&&&known| known == extension).count(),
            1,
            "{extension}"
        );
    }
    for directory in [
        "wav",
        "aiff",
        "au",
        "flac",
        "mpeg",
        "aac",
        "ac3",
        "sbc",
        "truehd",
        "gsm",
        "vorbis",
        "mp4",
        "webm",
        "mpegts",
        "mpegps",
        "avi",
        "flv",
        "unsupported",
    ] {
        for sample in samples(directory) {
            let format = probe(sample.data.as_slice(), &Control::default()).unwrap().format;
            let extension = sample.path.extension().unwrap().to_str().unwrap();
            let known = [format.extensions(), format.video_extensions()].concat();
            assert!(known.contains(&extension), "{}: {format:?}", sample.name);
        }
    }
}

/// The files with which czkawka tests itself, `czkawka_core/test_resources/audio`.
#[test]
#[ignore = "needs the folder in CZKAWKA_AUDIO"]
fn files_of_czkawka() {
    let folder = std::env::var_os("CZKAWKA_AUDIO").unwrap();
    let mut paths: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    let entries: Vec<_> = paths
        .iter()
        .map(|path| {
            assert_eq!(
                parse_audio_file(File::open(path).unwrap(), path, &never()),
                Ok(Some(()))
            );
            let (fingerprint, _) = calc_fingerprint_and_duration(path, &never()).unwrap().unwrap();
            let entry = MusicEntry {
                path: path.clone(),
                fingerprint,
                ..MusicEntry::default()
            };
            read_single_file_tags(path, entry, &never()).unwrap()
        })
        .collect();
    assert_eq!(entries.len(), 5);
    let first = &entries[0];
    for entry in &entries {
        assert!(!entry.track_title.is_empty() && !entry.track_artist.is_empty());
        assert_eq!(
            [&entry.track_title, &entry.track_artist, &entry.year, &entry.genre],
            [&first.track_title, &first.track_artist, &first.year, &first.genre]
        );
    }
    let with_same_rate = entries.iter().filter(|entry| entry.bitrate == first.bitrate).count();
    assert_eq!(with_same_rate, 3);
    // Those of its test with the widest limit: all but `base_messed.mp3`, whose sound is another one.
    let groups = groups_by_content(&entries, Duration::from_secs(10), &never()).unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].len(), 4);
    assert!(groups[0].iter().all(|path| !path.ends_with("base_messed.mp3")));
}
