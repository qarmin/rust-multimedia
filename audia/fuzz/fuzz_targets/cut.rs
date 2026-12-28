//! A part of a healthy file has to be a healthy file as well, of the length that the cut tells.
#![no_main]

use std::{io::Cursor, time::Duration};

use audia::{
    Decoded, ReaderOptions,
    check::{CheckOptions, Verdict, check},
    containers::ContainerFormat,
    cut::{CutOptions, cut},
    decode,
};
use libfuzzer_sys::fuzz_target;

fn samples(sound: &Decoded) -> u64 {
    sound.samples.len() as u64 / u64::from(sound.spec.channels.count().max(1))
}

fuzz_target!(|data: &[u8]| {
    // The length chooses the part, so that every file is a seed as it is.
    let start = Duration::from_millis(data.len() as u64 % 7 * 15);
    let options = CutOptions {
        control: audia_fuzz::control(),
        start,
        end: (data.len() % 3 != 0).then(|| start + Duration::from_millis(data.len() as u64 % 11 * 20 + 1)),
        track: None,
    };
    let mut out = Cursor::new(Vec::new());
    let Ok(done) = cut(data, &mut out, &options) else {
        return;
    };
    let new = out.get_ref().as_slice();
    assert!(done.start < done.end, "{done:?}");
    assert!(
        done.start <= done.wanted_start && done.wanted_end <= done.end,
        "{done:?}"
    );
    let check_options = CheckOptions {
        control: audia_fuzz::control(),
        ..CheckOptions::default()
    };
    let before = check(data, &check_options).expect("nothing cancels it");
    let after = check(new, &check_options).expect("nothing cancels it");
    // A few frames alone may be taken for nothing or for another format.
    let is_tiny = done.packets < 4 && before.format == Some(ContainerFormat::Mpeg);
    if before.verdict != Verdict::Intact || is_tiny {
        return;
    }
    assert_eq!(after.verdict, Verdict::Intact, "{done:?} {:?}", after.problems.listed());
    let options = ReaderOptions {
        control: audia_fuzz::control(),
        ..ReaderOptions::default()
    };
    let new = decode::<f32>(new, &options).expect("it is intact");
    // One frame alone is not believed when it tells of high frequencies that the container does not describe.
    let is_core_only = done.packets == 1 && 2 * new.spec.sample_rate == done.sample_rate;
    if is_core_only {
        return;
    }
    // The frames of FLAC may tell another rate than their container, in which the cut counts.
    let whole = decode::<f32>(data, &options).expect("it is intact");
    if whole.spec.sample_rate != done.sample_rate {
        return;
    }
    // Long pauses are over the limit of the control, and times of fragments may be off by a sample, so that the file itself is shorter than its times say.
    if samples(&whole) < done.end {
        return;
    }
    let samples = samples(&new);
    assert_eq!(samples, done.end - done.start, "{done:?}");
});
