//! Measures how long operations on a file go on after they were told to stop. One JSON object is printed for each operation.
//!
//! The time between two looks at the flag is measured over a whole run, so its longest one is the worst delay for a stop at any moment. Then real stops from another thread show the same with everything that happens afterwards, such as removing files.

use std::{
    error::Error,
    fs::{self, File},
    os::unix::fs::FileExt,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread::{self, ThreadId},
    time::{Duration, Instant},
};

use aldio::{
    AudioReader, Cancel, Control, ErrorKind, FileSource, Limits, Progress, ReaderOptions, Source, Step,
    analyze::{AnalyzeOptions, analyze},
    check::{CheckOptions, check},
    cut::{CutOptions, cut_file},
    fingerprint::{CompareOptions, Fingerprint, FingerprintOptions, Index, compare, fingerprint},
    hash,
    repair::{RepairOptions, repair_file},
    tags::{self, Picture, TagEdit, TagKey, TagOptions},
};
use serde_json::json;

/// Parts of the time of a whole run after which it is stopped.
const MOMENTS: [f64; 3] = [0.05, 0.3, 0.7];
/// Samples that are decoded into memory before the operation ends with an error.
const MOST_SAMPLES: usize = 1 << 28;
/// Of the first picture. Every other one is larger, so that the file is always written anew; a block of FLAC holds 16 MiB.
const PICTURE_BYTES: usize = 8 << 20;
const MORE_BYTES: usize = 1 << 20;
/// Not at a limit of packets.
const CUT_FROM: Duration = Duration::from_millis(61_234);
static PICTURES: AtomicUsize = AtomicUsize::new(0);
/// A day of sound has 700 000.
const LONG_WORDS: usize = 700_000;

/// Gives what it found, if that is interesting.
type Operation = fn(&Path, &Control) -> aldio::Result<String>;

const OPERATIONS: [(&str, Operation); 13] = [
    ("probe", |path, control| {
        aldio::probe(Timed::open(path)?, control).map(none)
    }),
    ("overview", |path, control| {
        let options = TagOptions {
            control: control.clone(),
            ..TagOptions::default()
        };
        aldio::overview(Timed::open(path)?, &options).map(none)
    }),
    ("read", |path, control| {
        let mut reader = AudioReader::new(Timed::open(path)?, &reader_options(control))?;
        while reader.next_block()?.is_some() {}
        for part in [3, 1, 2] {
            reader.seek(reader.track().samples.unwrap_or(0) / 4 * part)?;
            reader.next_block()?;
        }
        Ok(String::new())
    }),
    ("decode", |path, control| {
        aldio::decode::<i16>(Timed::open(path)?, &reader_options(control)).map(none)
    }),
    ("check", |path, control| {
        let options = CheckOptions {
            control: control.clone(),
            ..CheckOptions::default()
        };
        check(Timed::open(path)?, &options).map(|report| report.verdict.to_string())
    }),
    ("hash coded", |path, control| {
        hash::coded(Timed::open(path)?, &reader_options(control)).map(none)
    }),
    ("hash decoded", |path, control| {
        hash::decoded(Timed::open(path)?, &reader_options(control)).map(none)
    }),
    ("fingerprint", |path, control| {
        let options = FingerprintOptions {
            reader: reader_options(control),
            ..FingerprintOptions::default()
        };
        fingerprint(Timed::open(path)?, &options).map(none)
    }),
    ("analyze", |path, control| {
        let options = AnalyzeOptions {
            reader: reader_options(control),
            ..AnalyzeOptions::default()
        };
        analyze(Timed::open(path)?, &options).map(none)
    }),
    ("read tags", |path, control| {
        let options = TagOptions {
            control: control.clone(),
            pictures: true,
        };
        tags::read(Timed::open(path)?, &options).map(none)
    }),
    ("repair", |path, control| {
        let options = RepairOptions {
            control: control.clone(),
            ..RepairOptions::default()
        };
        repair_file(path, beside(path), &options).map(|repair| repair.outcome.to_string())
    }),
    ("cut", |path, control| {
        let options = CutOptions {
            control: control.clone(),
            start: CUT_FROM,
            ..CutOptions::default()
        };
        cut_file(path, beside(path), &options).map(none)
    }),
    ("write tags", |path, control| {
        let more = PICTURES.fetch_add(1, Ordering::Relaxed) * MORE_BYTES;
        let edit = TagEdit {
            pictures: Some(vec![Picture::front(vec![7; PICTURE_BYTES + more])]),
            ..TagEdit::default().set(TagKey::Title, "A title")
        };
        tags::write_file(path, &edit, control).map(none)
    }),
];

fn none<T>(_: T) -> String {
    String::new()
}

const MADE_UP: [(&str, Operation); 3] = [
    ("compare", |_, control| {
        let files = made_up(2, control)?;
        let [first, second] = files.as_slice() else {
            return Ok(String::new());
        };
        compare(first, second, &compare_options(control)).map(none)
    }),
    ("index", |_, control| {
        Index::new(made_up(50, control)?, control).map(none)
    }),
    ("similar", |_, control| {
        let index = Index::new(made_up(50, control)?, control)?;
        (0..5).try_for_each(|file| index.similar_behind(file, &compare_options(control)).map(drop))?;
        Ok(String::new())
    }),
];

/// Fingerprints of files of a day each.
fn made_up(count: u32, control: &Control) -> aldio::Result<Vec<Fingerprint>> {
    let make = |seed| control.cancel.check().map(|()| words(seed));
    let files = (0..count).map(make).collect::<aldio::Result<_>>()?;
    control.cancel.check()?;
    Ok(files)
}

fn words(seed: u32) -> Fingerprint {
    let mut state = seed * 7919 + 1;
    let next = move || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        // Few different ones, as in real music.
        (state ^ state >> 15) % 100_000 * 40_503
    };
    Fingerprint {
        words: std::iter::repeat_with(next).take(LONG_WORDS).collect(),
    }
}

fn reader_options(control: &Control) -> ReaderOptions {
    ReaderOptions {
        control: control.clone(),
        ..ReaderOptions::default()
    }
}

fn compare_options(control: &Control) -> CompareOptions {
    CompareOptions {
        control: control.clone(),
        ..CompareOptions::default()
    }
}

/// Slowest read in microseconds. A stopped operation does not wait for it.
static SLOWEST_READ: AtomicU64 = AtomicU64::new(0);

struct Timed(FileSource);

impl Timed {
    fn open(path: &Path) -> aldio::Result<Self> {
        FileSource::open(path).map(Self)
    }
}

impl Source for Timed {
    fn size(&self) -> u64 {
        self.0.size()
    }

    fn read_at(&mut self, offset: u64, len: usize) -> aldio::Result<&[u8]> {
        let start = Instant::now();
        let data = self.0.read_at(offset, len);
        SLOWEST_READ.fetch_max(start.elapsed().as_micros() as u64, Ordering::Relaxed);
        data
    }

    fn set_cancel(&mut self, cancel: &Cancel) {
        self.0.set_cancel(cancel);
    }
}

/// Where a repair and a cut write.
fn beside(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".new");
    path.with_file_name(name)
}

/// How long this thread was ready to run while other programs had all processors. Always zero on systems that do not tell.
fn queued() -> Duration {
    thread_local! {
        static STATISTICS: Option<File> = statistics();
    }
    STATISTICS.with(|file| queued_in(file.as_ref()))
}

/// Of the thread that calls it, to be read from any other.
fn statistics() -> Option<File> {
    File::open("/proc/thread-self/schedstat").ok()
}

fn queued_in(statistics: Option<&File>) -> Duration {
    let mut buffer = [0; 80];
    let text = statistics.and_then(|file| {
        let len = file.read_at(&mut buffer, 0).ok()?;
        std::str::from_utf8(buffer.get(..len)?).ok()
    });
    let nanoseconds = text.and_then(|text| text.split_whitespace().nth(1)?.parse().ok());
    Duration::from_nanos(nanoseconds.unwrap_or(0))
}

/// The longest time without a sign, and what the last step of the progress was then.
struct Watch {
    last: Instant,
    thread: ThreadId,
    queued: Duration,
    longest: Duration,
    /// The same without the time in which the thread waited for a processor.
    longest_own: Duration,
    step: Option<Step>,
    count: u64,
}

impl Watch {
    fn new() -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            last: Instant::now(),
            thread: thread::current().id(),
            queued: queued(),
            longest: Duration::ZERO,
            longest_own: Duration::ZERO,
            step: None,
            count: 0,
        }))
    }
}

fn sign(watch: &Mutex<Watch>, step: Option<Step>) {
    let mut watch = watch.lock().expect("no thread panics");
    let gap = watch.last.elapsed();
    let (thread, queued) = (thread::current().id(), queued());
    let waited = if thread == watch.thread {
        queued.saturating_sub(watch.queued)
    } else {
        Duration::ZERO
    };
    (watch.thread, watch.queued) = (thread, queued);
    watch.longest_own = watch.longest_own.max(gap.saturating_sub(waited));
    watch.count += 1;
    if gap > watch.longest {
        watch.longest = gap;
        watch.step = step;
    }
    watch.last = Instant::now();
}

fn control(cancel: Cancel) -> Control {
    Control {
        cancel,
        limits: Limits::default(),
        ..Control::default()
    }
}

fn milliseconds(time: Duration) -> f64 {
    (time.as_secs_f64() * 1e5).round() / 100.0
}

fn measure(name: &str, operation: Operation, path: &Path) -> Result<serde_json::Value, Box<dyn Error>> {
    let (looks, steps) = (Watch::new(), Watch::new());
    let last_step = Arc::new(Mutex::new(None));
    let mut whole = control(Cancel::from_fn({
        let (looks, last_step) = (Arc::clone(&looks), Arc::clone(&last_step));
        move || {
            sign(&looks, *last_step.lock().expect("no thread panics"));
            false
        }
    }));
    whole.progress = Some(Progress::new({
        let steps = Arc::clone(&steps);
        move |step| {
            sign(&steps, Some(step));
            *last_step.lock().expect("no thread panics") = Some(step);
        }
    }));
    whole.limits.max_decoded_samples = MOST_SAMPLES;
    SLOWEST_READ.store(0, Ordering::Relaxed);
    let start = Instant::now();
    let result = operation(path, &whole);
    let slowest_read = Duration::from_micros(SLOWEST_READ.load(Ordering::Relaxed));
    let time = start.elapsed();
    sign(&looks, None);
    drop(fs::remove_file(beside(path)));

    let count = files_beside(path)?;
    let (mut stops, mut own_stops) = (Vec::new(), Vec::new());
    for moment in MOMENTS {
        let flag = Arc::new(AtomicBool::new(false));
        let mut stopped = control(Cancel::from_flag(Arc::clone(&flag)));
        stopped.limits.max_decoded_samples = MOST_SAMPLES;
        let wait = time.mul_f64(moment);
        let watched = statistics();
        let stopper = thread::spawn(move || {
            thread::sleep(wait);
            let queued = queued_in(watched.as_ref());
            flag.store(true, Ordering::Relaxed);
            (Instant::now(), queued)
        });
        let result = operation(path, &stopped);
        let (end, end_queued) = (Instant::now(), queued());
        let (asked, asked_queued) = stopper.join().map_err(|_| "the thread that stops has panicked")?;
        // It may have ended before.
        if matches!(&result, Err(error) if error.kind() == ErrorKind::Cancelled) {
            let (delay, waited) = (
                end.saturating_duration_since(asked),
                end_queued.saturating_sub(asked_queued),
            );
            stops.push(milliseconds(delay));
            own_stops.push(milliseconds(delay.saturating_sub(waited)));
            if files_beside(path)? != count {
                return Err(format!("{name} of {path:?}: a file was left").into());
            }
        } else {
            drop(fs::remove_file(beside(path)));
        }
    }
    let looks = looks.lock().expect("no thread panics");
    let steps = steps.lock().expect("no thread panics");
    Ok(json!({
        "file": path.file_name().map(|name| name.to_string_lossy()),
        "operation": name,
        "seconds": (time.as_secs_f64() * 100.0).round() / 100.0,
        "result": result.unwrap_or_else(|error| error.to_string()),
        "looks": looks.count,
        "longest_gap": milliseconds(looks.longest),
        "longest_own_gap": milliseconds(looks.longest_own),
        "at": looks.step.map(|step| format!("{:?} {}/{}", step.stage, step.done, step.total)),
        "slowest_read": milliseconds(slowest_read),
        "stops": stops,
        "own_stops": own_stops,
        "steps": steps.count,
        "longest_pause": milliseconds(steps.longest),
        "pause_before": steps.step.map(|step| format!("{:?} {}/{}", step.stage, step.done, step.total)),
    }))
}

fn files_beside(path: &Path) -> Result<usize, Box<dyn Error>> {
    let directory = path.parent().ok_or("a file without a directory")?;
    Ok(if directory.is_dir() {
        fs::read_dir(directory)?.count()
    } else {
        0
    })
}

/// Arguments: a file in a directory of its own, or `-` for operations without a file, and then operations to leave out. The last operation changes the file.
fn main() -> Result<(), Box<dyn Error>> {
    let mut arguments = std::env::args_os().skip(1);
    let path = PathBuf::from(arguments.next().ok_or("no file")?);
    let left_out: Vec<_> = arguments.collect();
    let operations = if path == Path::new("-") {
        &MADE_UP[..]
    } else {
        &OPERATIONS
    };
    for (name, operation) in operations {
        if !left_out.iter().any(|other| other == name) {
            println!("{}", measure(name, *operation, &path)?);
        }
    }
    Ok(())
}
