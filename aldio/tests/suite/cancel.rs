//! Every operation is stopped at many moments. What counts are the looks at the flag, not the time: after the one that says stop nothing more may be read or written, and between two of them only little may be done.

use std::{
    fs,
    io::{self, Cursor, Read, Seek, SeekFrom, Write},
    ops::RangeInclusive,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    thread,
    time::Duration,
};

use aldio::{
    AudioReader, Cancel, Control, ErrorKind, Progress, ReaderOptions, SeekSource, Source, Stage, Step,
    analyze::{AnalyzeOptions, WaveformOptions, analyze, waveform},
    check::{CheckOptions, Depth, check},
    cut::{CutOptions, cut, cut_file},
    fingerprint::{CompareOptions, Fingerprint, FingerprintOptions, Index, compare, fingerprint},
    hash,
    repair::{Outcome, Reference, RepairOptions, repair, repair_file},
    tags::{self, Picture, TagEdit, TagKey, TagOptions},
};

use crate::samples::{LOSSLESS, LOSSY, samples};

/// The library reads, copies and writes at most this much without a look at the flag. The rest is what one packet needs.
const MOST_BYTES: u64 = (1 << 18) + (1 << 16);
/// An operation may look again while it gives up.
const MOST_LOOKS_AFTER: u64 = 2;

/// What a `BufWriter` still holds is written when it is dropped.
const BUFFERED: u64 = 1 << 13;

/// Counts what an operation does.
#[derive(Debug, Default)]
struct Counts {
    looks: AtomicU64,
    /// The look that says stop, and all behind it.
    stop_at: AtomicU64,
    /// Read or written since the last look, and the most of it.
    bytes: AtomicU64,
    most_bytes: AtomicU64,
    /// Reads after the stop.
    late: AtomicU64,
    late_written: AtomicU64,
}

impl Counts {
    fn use_bytes(&self, bytes: usize, late: &AtomicU64, by: usize) {
        let bytes = self.bytes.fetch_add(bytes as u64, Relaxed) + bytes as u64;
        self.most_bytes.fetch_max(bytes, Relaxed);
        if self.looks.load(Relaxed) >= self.stop_at.load(Relaxed) {
            late.fetch_add(by as u64, Relaxed);
        }
    }

    fn read(&self, bytes: usize) {
        self.use_bytes(bytes, &self.late, 1);
    }

    fn written(&self, bytes: usize) {
        self.use_bytes(bytes, &self.late_written, bytes);
    }

    fn control(self: &Arc<Self>) -> Control {
        let counts = Arc::clone(self);
        let should_stop = move || {
            counts.bytes.store(0, Relaxed);
            counts.looks.fetch_add(1, Relaxed) + 1 >= counts.stop_at.load(Relaxed)
        };
        Control {
            cancel: Cancel::from_fn(should_stop),
            ..Control::default()
        }
    }
}

/// A source and a new file that count.
struct Counted<T> {
    inner: T,
    counts: Arc<Counts>,
}

impl Source for Counted<&[u8]> {
    fn size(&self) -> u64 {
        self.inner.len() as u64
    }

    fn read_at(&mut self, offset: u64, len: usize) -> aldio::Result<&[u8]> {
        let data = self.inner.read_at(offset, len)?;
        self.counts.read(data.len());
        Ok(data)
    }
}

impl Read for Counted<Cursor<Vec<u8>>> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buffer)?;
        self.counts.read(read);
        Ok(read)
    }
}

impl Write for Counted<Cursor<Vec<u8>>> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.counts.written(data.len());
        self.inner.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for Counted<Cursor<Vec<u8>>> {
    fn seek(&mut self, place: SeekFrom) -> io::Result<u64> {
        self.inner.seek(place)
    }
}

type Operation = fn(Counted<&[u8]>, &Control) -> aldio::Result<()>;

/// Runs an operation to its end, and then again with stops at up to `stops` of its looks.
fn stop_everywhere(what: &str, data: &[u8], stops: u64, run: impl Fn(Counted<&[u8]>, &Control) -> aldio::Result<()>) {
    let start = |stop_at: u64| {
        let counts = Arc::new(Counts::default());
        counts.stop_at.store(stop_at, Relaxed);
        let source = Counted {
            inner: data,
            counts: Arc::clone(&counts),
        };
        let result = run(source, &counts.control());
        (result, counts)
    };
    let (_, whole) = start(u64::MAX);
    let looks = whole.looks.load(Relaxed);
    let most_bytes = whole.most_bytes.load(Relaxed);
    assert!(looks > 0, "{what}: never looks at the flag");
    assert!(most_bytes <= MOST_BYTES, "{what}: {most_bytes} bytes without a look");
    for stop_at in moments(looks, stops) {
        let (result, counts) = start(stop_at);
        let after = counts.looks.load(Relaxed) - stop_at;
        let late = counts.late.load(Relaxed);
        let kind = result.as_ref().map_err(aldio::Error::kind);
        assert_eq!(
            kind,
            Err(ErrorKind::Cancelled),
            "{what}: stopped at look {stop_at} of {looks}"
        );
        assert_eq!(
            late, 0,
            "{what}: reads after it was stopped at look {stop_at} of {looks}"
        );
        let written = counts.late_written.load(Relaxed);
        assert!(
            written <= BUFFERED,
            "{what}: {written} bytes written after look {stop_at} of {looks}"
        );
        assert!(
            after <= MOST_LOOKS_AFTER,
            "{what}: {after} more looks after look {stop_at} of {looks}"
        );
    }
}

/// Evenly spread, with the first and the last ones.
fn moments(looks: u64, stops: u64) -> Vec<u64> {
    let mut moments: Vec<_> = (0..stops)
        .map(|index| 1 + index * (looks - 1) / (stops - 1).max(1))
        .chain([2.min(looks)])
        .collect();
    moments.sort_unstable();
    moments.dedup();
    moments
}

fn reader_options(control: &Control) -> ReaderOptions {
    ReaderOptions {
        control: control.clone(),
        ..ReaderOptions::default()
    }
}

fn read_all(source: Counted<&[u8]>, control: &Control) -> aldio::Result<()> {
    let mut reader = AudioReader::new(source, &reader_options(control))?;
    let middle = reader.track().samples.unwrap_or(0) / 2;
    while reader.next_block()?.is_some() {}
    reader.seek(middle)?;
    while reader.next_native()?.is_some() {}
    Ok(())
}

fn edit() -> TagEdit {
    TagEdit {
        pictures: Some(vec![Picture::front(vec![7; 5 << 19])]),
        ..TagEdit::default().set(TagKey::Title, "A title")
    }
}

const READING: [(&str, Operation); 12] = [
    ("probe", |source, control| aldio::probe(source, control).map(drop)),
    ("read and seek", read_all),
    ("decode", |source, control| {
        aldio::decode::<i16>(source, &reader_options(control)).map(drop)
    }),
    ("check", |source, control| {
        check(source, &check_options(control, Depth::Full)).map(drop)
    }),
    ("check of the structure", |source, control| {
        check(source, &check_options(control, Depth::Structure)).map(drop)
    }),
    ("waveform", |source, control| {
        let options = WaveformOptions {
            reader: reader_options(control),
            ..WaveformOptions::default()
        };
        waveform(source, &options).map(drop)
    }),
    ("analysis", |source, control| {
        let options = AnalyzeOptions {
            reader: reader_options(control),
            ..AnalyzeOptions::default()
        };
        analyze(source, &options).map(drop)
    }),
    ("hash of the coded sound", |source, control| {
        hash::coded(source, &reader_options(control)).map(drop)
    }),
    ("hash of the decoded sound", |source, control| {
        hash::decoded(source, &reader_options(control)).map(drop)
    }),
    ("tags", |source, control| {
        let options = TagOptions {
            control: control.clone(),
            pictures: true,
        };
        tags::read(source, &options).map(drop)
    }),
    ("overview", |source, control| {
        let options = TagOptions {
            control: control.clone(),
            ..TagOptions::default()
        };
        aldio::overview(source, &options).map(drop)
    }),
    ("fingerprint", |source, control| {
        let options = FingerprintOptions {
            reader: reader_options(control),
            ..FingerprintOptions::default()
        };
        fingerprint(source, &options).map(drop)
    }),
];

fn check_options(control: &Control, depth: Depth) -> CheckOptions {
    CheckOptions {
        control: control.clone(),
        depth,
        ..CheckOptions::default()
    }
}

fn directories() -> impl Iterator<Item = &'static str> {
    LOSSLESS.into_iter().chain(LOSSY).chain(["unsupported", "chain", "flv"])
}

/// The directories on all cores.
fn in_parallel(work: fn(&str)) {
    thread::scope(|scope| {
        for directory in directories() {
            scope.spawn(move || work(directory));
        }
    });
}

#[test]
fn reading_stops_at_every_moment() {
    in_parallel(|directory| {
        for sample in samples(directory) {
            for (name, operation) in READING {
                stop_everywhere(&format!("{name} of {}", sample.name), &sample.data, 4, operation);
            }
        }
    });
}

/// Ways to damage a file: wrong bytes inside, a lost end, a start of zeros and a lost start.
fn damaged(data: &[u8]) -> [Vec<u8>; 4] {
    let mut wrong = data.to_vec();
    for place in [2, 3] {
        let start = data.len() * place / 5;
        for byte in &mut wrong[start..data.len().min(start + 40)] {
            *byte ^= 0x5a;
        }
    }
    let mut headless = data.to_vec();
    headless[..data.len().min(200)].fill(0);
    let rest = data[data.len().min(250)..].to_vec();
    [wrong, data[..data.len() * 2 / 3].to_vec(), headless, rest]
}

fn repair_in_memory(mut source: Counted<&[u8]>, control: &Control) -> aldio::Result<()> {
    let mut out = Counted {
        inner: Cursor::new(Vec::new()),
        counts: Arc::clone(&source.counts),
    };
    let options = RepairOptions {
        control: control.clone(),
        ..RepairOptions::default()
    };
    repair(&mut source, &mut out, &options).map(drop)
}

#[test]
fn repairs_stop_at_every_moment() {
    in_parallel(|directory| {
        for sample in samples(directory) {
            for (index, data) in damaged(&sample.data).iter().enumerate() {
                let what = format!("repair {index} of {}", sample.name);
                stop_everywhere(&what, data, 9, repair_in_memory);
            }
        }
    });
}

/// One damaged bit, which checksums locate, so that all ways to mend it are tried.
#[test]
fn mending_stops_at_every_moment() {
    for directory in ["flac", "vorbis", "matroska", "oggflac"] {
        for sample in samples(directory) {
            let mut data = sample.data.clone();
            let middle = data.len() / 2;
            data[middle] ^= 4;
            stop_everywhere(&format!("mending {}", sample.name), &data, 40, repair_in_memory);
        }
    }
}

#[test]
fn changes_of_tags_stop_at_every_moment() {
    let write = |mut source: Counted<&[u8]>, control: &Control| {
        let plan = tags::plan(&mut source, &edit(), control)?;
        let mut out = Counted {
            inner: Cursor::new(Vec::new()),
            counts: Arc::clone(&source.counts),
        };
        plan.write(source, &mut out, control)
    };
    for directory in [
        "mpeg",
        "flac",
        "oggflac",
        "vorbis",
        "opus",
        "mp4",
        "wav",
        "aiff",
        "ac3",
        "caf",
        "webm",
        "matroska",
        "unsupported",
    ] {
        for sample in samples(directory)
            .iter()
            .filter(|sample| directory != "unsupported" || !sample.name.starts_with("dts."))
            .take(3)
        {
            let what = format!("new tags of {}", sample.name);
            stop_everywhere(&what, &sample.data, 12, write);
            // The large picture is there now, for reading and removing it.
            let mut out = Cursor::new(Vec::new());
            let Ok(plan) = tags::plan(&*sample.data, &edit(), &Control::default()) else {
                continue;
            };
            plan.write(&*sample.data, &mut out, &Control::default()).unwrap();
            let data = out.into_inner();
            stop_everywhere(&format!("again {what}"), &data, 12, write);
            for (name, operation) in READING {
                if matches!(name, "tags" | "probe" | "check") {
                    stop_everywhere(
                        &format!("{name} with a picture of {}", sample.name),
                        &data,
                        12,
                        operation,
                    );
                }
            }
        }
    }
}

#[test]
fn references_stop_at_every_moment() {
    for sample in samples("mp4") {
        let what = format!("reference {}", sample.name);
        stop_everywhere(&what, &sample.data, 20, |source, control| {
            Reference::read(source, control).map(drop)
        });
    }
}

fn noise(seed: u32, words: usize) -> Fingerprint {
    let mut state = seed;
    let next = move || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        state ^ state >> 15
    };
    Fingerprint {
        words: std::iter::repeat_with(next).take(words).collect(),
    }
}

#[test]
fn comparing_stops_at_every_moment() {
    const WORDS: usize = 200_000;
    let mut second = noise(2, WORDS);
    let first = noise(1, WORDS);
    second.words[1000..90_000].copy_from_slice(&first.words[5000..94_000]);
    let options = |control: &Control| CompareOptions {
        control: control.clone(),
        ..CompareOptions::default()
    };
    stop_everywhere("compare", &[], 40, |_, control| {
        compare(&first, &second, &options(control)).map(drop)
    });
    let files = [first.clone(), second.clone(), noise(3, WORDS)];
    stop_everywhere("index", &[], 40, |_, control| {
        Index::new(files.to_vec(), control).map(drop)
    });
    let index = Index::new(files.to_vec(), &Control::default()).unwrap();
    stop_everywhere("search", &[], 40, |_, control| {
        index.search(&first, &options(control)).map(drop)
    });
    stop_everywhere("similar files", &[], 40, |_, control| {
        index.similar_behind(0, &options(control)).map(drop)
    });
}

/// A new directory with one file.
fn directory_with(name: &str, data: &[u8]) -> (PathBuf, PathBuf) {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tmp/test_out")
        .join(format!("cancel_{}_{name}", std::process::id()));
    fs::create_dir_all(&directory).unwrap();
    let path = directory.join(name);
    fs::write(&path, data).unwrap();
    (directory, path)
}

/// Whether the other files are gone, at once unless the disk is busy.
fn is_alone(path: &Path) -> bool {
    let count = || fs::read_dir(path.parent().unwrap()).unwrap().count();
    (0..1000).any(|_| {
        let is_alone = count() == 1;
        if !is_alone {
            thread::sleep(Duration::from_millis(10));
        }
        is_alone
    })
}

/// Looks of an operation on files, some of which depend on how fast the disk is.
fn looks_of(run: impl Fn(&Control) -> aldio::Result<()>) -> RangeInclusive<u64> {
    let counts = Arc::new(Counts::default());
    counts.stop_at.store(u64::MAX, Relaxed);
    run(&counts.control()).unwrap();
    1..=counts.looks.load(Relaxed)
}

fn cut_options(control: &Control) -> CutOptions {
    CutOptions {
        control: control.clone(),
        start: Duration::from_millis(50),
        end: Some(Duration::from_millis(150)),
        track: None,
    }
}

#[test]
fn cuts_stop_at_every_moment() {
    in_parallel(|directory| {
        for sample in samples(directory) {
            if cut(
                &*sample.data,
                &mut Cursor::new(Vec::new()),
                &cut_options(&Control::default()),
            )
            .is_err_and(|error| error.kind() == ErrorKind::Unsupported)
            {
                continue;
            }
            stop_everywhere(
                &format!("cut of {}", sample.name),
                &sample.data,
                40,
                |mut source: Counted<&[u8]>, control: &Control| {
                    let mut out = Counted {
                        inner: Cursor::new(Vec::new()),
                        counts: Arc::clone(&source.counts),
                    };
                    cut(&mut source, &mut out, &cut_options(control)).map(drop)
                },
            );
        }
    });
}

#[test]
fn a_stopped_cut_leaves_no_file() {
    let sample = samples("mpeg").remove(0);
    let (directory, path) = directory_with("cut.mp3", &sample.data);
    let target = directory.join("new.mp3");
    let run = |control: &Control| cut_file(&path, &target, &cut_options(control)).map(drop);
    let looks = looks_of(run);
    fs::remove_file(&target).unwrap();
    let mut stopped = 0;
    for stop_at in moments(*looks.end(), 60) {
        match run(&stopping_at(stop_at)) {
            // The disk was faster this time.
            Ok(()) => fs::remove_file(&target).unwrap(),
            Err(error) => {
                assert_eq!(error.kind(), ErrorKind::Cancelled, "{error}");
                assert!(is_alone(&path), "look {stop_at} of {looks:?}");
                stopped += 1;
            }
        }
    }
    assert!(stopped > 5, "{stopped}");
    assert_eq!(fs::read(&path).unwrap(), sample.data);
    fs::remove_dir_all(directory).unwrap();
}

fn stopping_at(stop_at: u64) -> Control {
    let counts = Arc::new(Counts::default());
    counts.stop_at.store(stop_at, Relaxed);
    counts.control()
}

/// Fails like a file whose thread was given up, because somebody stopped the operation meanwhile.
struct StoppedWhileReading(Cancel);

impl Read for StoppedWhileReading {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        self.0.cancel();
        Err(io::Error::other("given up"))
    }
}

impl Seek for StoppedWhileReading {
    fn seek(&mut self, _: SeekFrom) -> io::Result<u64> {
        Ok(1000)
    }
}

#[test]
fn a_check_that_is_stopped_during_the_first_read_is_cancelled() {
    let control = Control::default();
    let source = SeekSource::new(StoppedWhileReading(control.cancel.clone())).unwrap();
    let options = CheckOptions {
        control,
        ..CheckOptions::default()
    };
    assert_eq!(check(source, &options).unwrap_err().kind(), ErrorKind::Cancelled);
}

#[test]
fn a_stopped_repair_leaves_no_file() {
    let sample = samples("mpeg")
        .into_iter()
        .find(|sample| sample.name == "l3_128k_joint.mp3")
        .unwrap();
    let [data, ..] = damaged(&sample.data);
    let (directory, path) = directory_with("repair.mp3", &data);
    let target = directory.join("new.mp3");
    let run = |control: &Control| {
        let options = RepairOptions {
            control: control.clone(),
            ..RepairOptions::default()
        };
        let repair = repair_file(&path, &target, &options)?;
        assert_ne!(repair.outcome, Outcome::Intact);
        Ok(())
    };
    let looks = looks_of(run);
    fs::remove_file(&target).unwrap();
    let mut stopped = 0;
    for stop_at in moments(*looks.end(), 60) {
        match run(&stopping_at(stop_at)) {
            // The disk was faster this time.
            Ok(()) => fs::remove_file(&target).unwrap(),
            Err(error) => {
                assert_eq!(error.kind(), ErrorKind::Cancelled, "{error:?}");
                assert!(is_alone(&path), "look {stop_at} of {looks:?}");
                stopped += 1;
            }
        }
        assert_eq!(fs::read(&path).unwrap(), data);
    }
    assert!(stopped > 10, "{stopped}");
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn a_stopped_change_of_tags_leaves_the_file() {
    let sample = samples("mpeg").remove(0);
    let (directory, path) = directory_with("tags.mp3", &sample.data);
    // With a new file and in place.
    let title = |title: &str| TagEdit::default().set(TagKey::Title, title);
    for (edit, other) in [(edit(), None), (title("One"), Some(title("Two")))] {
        if let Some(other) = other {
            tags::write_file(&path, &other, &Control::default()).unwrap();
        }
        let before = fs::read(&path).unwrap();
        let looks = looks_of(|control| tags::write_file(&path, &edit, control));
        let after = fs::read(&path).unwrap();
        assert_ne!(before, after);
        let mut stopped = 0;
        for stop_at in moments(*looks.end(), 60) {
            fs::write(&path, &before).unwrap();
            match tags::write_file(&path, &edit, &stopping_at(stop_at)) {
                // The disk was faster this time.
                Ok(()) => assert_eq!(fs::read(&path).unwrap(), after),
                Err(error) => {
                    assert_eq!(error.kind(), ErrorKind::Cancelled);
                    assert_eq!(fs::read(&path).unwrap(), before, "look {stop_at} of {looks:?}");
                    stopped += 1;
                }
            }
            assert!(is_alone(&path), "look {stop_at} of {looks:?}");
        }
        assert!(stopped > 0);
    }
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn progress_never_goes_back() {
    let steps_of = |run: &dyn Fn(&Control)| {
        let steps = Arc::new(std::sync::Mutex::new(Vec::<Step>::new()));
        let seen = Arc::clone(&steps);
        run(&Control {
            progress: Some(Progress::new(move |step| seen.lock().unwrap().push(step))),
            ..Control::default()
        });
        steps.lock().unwrap().clone()
    };
    for directory in directories() {
        for sample in samples(directory).iter().take(4) {
            let mut damaged = damaged(&sample.data).to_vec();
            if directory == "mpegts" {
                // A recording that began in front of its first tables, and ends in a packet.
                let mut recording = sample.data[4 * 192..].to_vec();
                recording.extend_from_slice(&sample.data[..5 * 192 - 50]);
                damaged.push(recording);
            }
            for (index, data) in damaged.iter().enumerate() {
                let steps = steps_of(&|control| {
                    let options = RepairOptions {
                        control: control.clone(),
                        ..RepairOptions::default()
                    };
                    repair(data.as_slice(), &mut Cursor::new(Vec::new()), &options).unwrap();
                });
                let what = format!("repair {index} of {}", sample.name);
                let is_opened = |step: &&Step| step.stage != Stage::Opening;
                let steps: Vec<_> = steps.iter().filter(is_opened).collect();
                for pair in steps.windows(2) {
                    let (old, new) = (pair[0], pair[1]);
                    assert!(new.done <= new.total, "{what}: {new:?}");
                    let order = |stage: Stage| {
                        [Stage::Reading, Stage::Mending, Stage::Writing, Stage::Verifying]
                            .iter()
                            .position(|&other| other == stage)
                    };
                    assert!(order(new.stage) >= order(old.stage), "{what}: {old:?} and then {new:?}");
                    if new.stage == old.stage {
                        assert!(new.done >= old.done, "{what}: {old:?} and then {new:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn options_and_results_can_be_shared_between_threads() {
    fn shared<T: Send + Sync>() {}
    shared::<Control>();
    shared::<CheckOptions>();
    shared::<CompareOptions>();
    shared::<FingerprintOptions>();
    shared::<TagOptions>();
    shared::<RepairOptions>();
    shared::<CutOptions>();
    shared::<aldio::check::Report>();
    shared::<tags::Tags>();
    shared::<Index>();
    shared::<aldio::Error>();
}
