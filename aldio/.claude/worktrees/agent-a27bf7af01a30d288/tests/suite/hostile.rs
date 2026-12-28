//! Truncated and corrupted samples: no panic, no endless loop, no large allocation.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    io::Cursor,
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::Duration,
};

use aldio::{
    AudioReader, Cancel, Control, ErrorKind, ReaderOptions,
    analyze::{AnalyzeOptions, analyze},
    check::{CheckOptions, check},
    containers::ContainerFormat,
    cut::{CutOptions, cut},
    decode,
    media::{AdpcmKind, Codec},
    probe,
    repair::{ChangeKind, Outcome, Repair, RepairOptions, repair},
    tags::{self, TagEdit, TagKey, TagOptions},
};

use crate::samples::{MUSEPACK, MUSEPACK_NOISE, NELLYMOSER, Sample, samples};

/// Far more than the short samples of the corpus need, far less than a corrupted size could ask for.
const MAX_ALLOCATION: usize = 8 << 20;
/// Looks at the flag to stop, of which the damaged samples need less than a sixteenth.
const MOST_LOOKS: u64 = 1 << 22;
const CORRUPTIONS: u64 = 400;
const TRUNCATIONS: usize = 100;
const LOST_STARTS: usize = 40;
const DENSE_START: usize = 100;
const LOSSY: [Codec; 14] = [
    Codec::Mp1,
    Codec::Mp2,
    Codec::Mp3,
    Codec::Aac,
    Codec::Ac3,
    Codec::Eac3,
    Codec::Vorbis,
    Codec::Opus,
    Codec::Sbc,
    Codec::Nellymoser,
    Codec::Musepack7,
    Codec::Musepack8,
    Codec::Adpcm(AdpcmKind::QuickTime),
    Codec::Adpcm(AdpcmKind::Adx),
];

thread_local! {
    static LARGEST: Cell<usize> = const { Cell::new(0) };
}

struct Measured;

#[expect(unsafe_code, reason = "an allocator cannot be written without it")]
// SAFETY: every call goes unchanged to the system allocator.
unsafe impl GlobalAlloc for Measured {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note(layout.size());
        // SAFETY: same contract as this function.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: same contract as this function.
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        note(new_size);
        // SAFETY: same contract as this function.
        unsafe { System.realloc(pointer, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Measured = Measured;

fn note(size: usize) {
    // The cell is gone while a thread ends, which is of no interest here.
    let _ = LARGEST.try_with(|largest| largest.set(largest.get().max(size)));
}

/// Marsaglia's xorshift, so that failures repeat.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }
}

fn read_everything(data: &[u8], what: &str) {
    let looks = AtomicU64::new(0);
    let control = Control {
        // Counted instead of timed, because the machine may be busy.
        cancel: Cancel::from_fn(move || looks.fetch_add(1, Ordering::Relaxed) > MOST_LOOKS),
        ..Control::default()
    };
    LARGEST.set(0);
    let _described = probe(data, &control);
    let check_options = CheckOptions {
        control: control.clone(),
        ..CheckOptions::default()
    };
    if let Err(error) = check(data, &check_options) {
        assert!(error.kind() != ErrorKind::Cancelled, "{what}: no end in sight");
    }
    change_tags(data, &control, what);
    let mut repaired = Cursor::new(Vec::new());
    let repair_options = RepairOptions {
        control: control.clone(),
        ..RepairOptions::default()
    };
    match repair(data, &mut repaired, &repair_options) {
        Ok(report) => {
            let largest = LARGEST.get();
            assert_repaired(data, repaired.get_ref(), &report, what);
            // Keeping the whole sound at once is only what the test does.
            LARGEST.set(largest);
        }
        Err(error) => assert!(error.kind() != ErrorKind::Cancelled, "{what}: no end in sight"),
    }
    cut_out(data, &control, what);
    let options = ReaderOptions {
        control,
        ..ReaderOptions::default()
    };
    let analyze_options = AnalyzeOptions {
        reader: options.clone(),
        ..AnalyzeOptions::default()
    };
    if let Err(error) = analyze(data, &analyze_options) {
        assert!(error.kind() != ErrorKind::Cancelled, "{what}: no end in sight");
    }
    let result = AudioReader::new(data, &options).and_then(|mut reader| {
        while let Some(block) = reader.next_block()? {
            assert!(!block.samples.is_empty(), "{what}: an empty block");
        }
        let middle = reader.track().samples.unwrap_or(1000) / 2;
        reader.seek(middle)?;
        reader.next_block().map(drop)
    });
    if let Err(error) = result {
        assert!(error.kind() != ErrorKind::Cancelled, "{what}: no end in sight");
    }
    assert!(
        LARGEST.get() <= MAX_ALLOCATION,
        "{what}: allocates {} bytes",
        LARGEST.get()
    );
}

fn cut_out(data: &[u8], control: &Control, what: &str) {
    for (start, end) in [(0, None), (30, Some(70))] {
        let options = CutOptions {
            control: control.clone(),
            start: Duration::from_millis(start),
            end: end.map(Duration::from_millis),
            track: None,
        };
        match cut(data, &mut Cursor::new(Vec::new()), &options) {
            Ok(cut) => assert!(cut.start < cut.end, "{what}: {cut:?}"),
            Err(error) => assert!(error.kind() != ErrorKind::Cancelled, "{what}: no end in sight"),
        }
    }
}

/// What was written can be read again.
fn change_tags(data: &[u8], control: &Control, what: &str) {
    let options = TagOptions {
        control: control.clone(),
        pictures: true,
    };
    let _found = tags::read(data, &options);
    let edit = TagEdit::default().set(TagKey::Title, "title");
    let Ok(plan) = tags::plan(data, &edit, control) else {
        return;
    };
    let mut out = Cursor::new(Vec::new());
    plan.write(data, &mut out, control).unwrap();
    let found =
        tags::read(&out.get_ref()[..], &options).unwrap_or_else(|error| panic!("{what}: {error} after writing"));
    assert_eq!(found.get(&TagKey::Title), Some("title"), "{what}");
}

/// Damaged sound becomes silence, so a new file always has to be without damage and sound like the old one.
fn assert_repaired(data: &[u8], repaired: &[u8], report: &Repair, what: &str) {
    // A wrong table of MP4 may leave too little room for silence.
    let is_kept = report
        .changes
        .listed()
        .iter()
        .any(|change| change.kind == ChangeKind::Kept);
    assert!(is_kept || report.outcome != Outcome::Improved, "{what}: {report:?}");
    // Behind wrong tables a repair finds more than the reader does, and where a wrong bit is put right as well.
    let has_more = report
        .changes
        .listed()
        .iter()
        .any(|change| matches!(change.kind, ChangeKind::TablesRewritten | ChangeKind::ByteCorrected));
    if report.outcome == Outcome::Repaired && report.before.format.is_some() && !has_more {
        let old = decode::<i32>(data, &ReaderOptions::default());
        let new = decode::<i32>(repaired, &ReaderOptions::default());
        // A start that cannot be silent is left out.
        let is_shorter = report
            .changes
            .listed()
            .iter()
            .any(|change| change.kind == ChangeKind::Removed);
        if let (Ok(old), Ok(new)) = (old, new) {
            // Lossy sound fades into the silence instead of being cut.
            let is_lossy = report.before.tracks.iter().any(|track| LOSSY.contains(&track.codec));
            // The reader makes a whole packet of WavPack silent, a repair keeps its good start.
            let keeps_starts = report.before.format == Some(ContainerFormat::WavPack);
            // Damaged frames of Monkey's Audio are left out when only the header tells their length, and it cannot be right.
            let leaves_out = report.before.format == Some(ContainerFormat::Ape);
            let is_start_lost =
                (is_lossy || keeps_starts || leaves_out) && is_shorter && new.samples.len() < old.samples.len();
            assert!(
                is_start_lost || new.samples.len() == old.samples.len(),
                "{what}: the repaired file has another length"
            );
            let is_same = |(old, new): (&i32, &i32)| old == new || keeps_starts && *old == 0;
            assert!(
                is_lossy || is_start_lost || old.samples.iter().zip(&new.samples).all(is_same),
                "{what}: the repaired file sounds different"
            );
        }
    }
}

fn corrupt(data: &mut [u8], random: &mut Random) {
    const EXTREMES: [u8; 5] = [0, 1, 0x7f, 0x80, 0xff];
    for _ in 0..=random.below(8) {
        // Half of the changes hit the headers.
        let range = if random.below(2) == 0 {
            data.len().min(DENSE_START)
        } else {
            data.len()
        };
        let position = random.below(range);
        data[position] = if random.below(2) == 0 {
            random.next() as u8
        } else {
            EXTREMES[random.below(EXTREMES.len())]
        };
    }
}

fn damage(sample: &Sample) {
    let len = sample.data.len();
    let step = (len / TRUNCATIONS).max(1);
    for end in (0..len.min(DENSE_START)).chain((0..len).step_by(step)) {
        read_everything(&sample.data[..end], &format!("{} cut at {end}", sample.name));
    }
    for part in 1..=LOST_STARTS {
        let start = sample.data.len() * part / (LOST_STARTS + 1);
        read_everything(&sample.data[start..], &format!("{} from byte {start} on", sample.name));
    }
    for seed in 1..=CORRUPTIONS {
        let mut data = sample.data.clone();
        corrupt(&mut data, &mut Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15)));
        read_everything(&data, &format!("{} corrupted with seed {seed}", sample.name));
    }
}

fn damage_all(directory: &str) {
    let samples = samples(directory);
    thread::scope(|scope| {
        for sample in &samples {
            scope.spawn(|| damage(sample));
        }
    });
}

#[test]
fn wav() {
    damage_all("wav");
}

#[test]
fn caf() {
    damage_all("caf");
}

#[test]
fn adpcm() {
    damage_all("adpcm");
    damage_all("adpcm_ima");
}

#[test]
fn flv() {
    damage_all("flv");
    damage_all("flv_lossy");
}

#[test]
fn sbc() {
    damage_all("sbc");
}

#[test]
fn nellymoser() {
    damage_all(NELLYMOSER);
}

#[test]
fn mpeg_ts() {
    damage_all("mpegts");
}

#[test]
fn frames_in_wav() {
    damage_all("wav_frames");
}

#[test]
fn matroska() {
    damage_all("matroska");
    damage_all("webm");
}

#[test]
fn aiff() {
    damage_all("aiff");
}

#[test]
fn flac() {
    damage_all("flac");
}

#[test]
fn mpeg() {
    damage_all("mpeg");
}

#[test]
fn aac() {
    damage_all("aac");
}

#[test]
fn ac3() {
    damage_all("ac3");
}

#[test]
fn mp4() {
    damage_all("mp4");
    damage_all("m4a");
}

#[test]
fn opus() {
    damage_all("opus");
}

#[test]
fn vorbis() {
    damage_all("vorbis");
}

#[test]
fn ogg_flac() {
    damage_all("oggflac");
}

#[test]
fn wavpack() {
    damage_all("wavpack");
}

#[test]
fn ape() {
    damage_all("ape");
}

#[test]
fn musepack() {
    damage_all(MUSEPACK);
    damage_all(MUSEPACK_NOISE);
}

#[test]
fn unsupported() {
    damage_all("unsupported");
}
