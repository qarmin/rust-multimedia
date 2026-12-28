//! The verdict must not depend on the kind of source, and full decoding finds at least what reading the structure finds. What is measured lies within the sound.
#![no_main]

use std::io::Cursor;

use audia::{
    SeekSource,
    analyze::{AnalyzeOptions, analyze},
    check::{CheckOptions, Depth, Verdict, check},
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let options = CheckOptions {
        control: audia_fuzz::control(),
        ..CheckOptions::default()
    };
    let report = check(data, &options).expect("nothing cancels it");
    let source = SeekSource::new(Cursor::new(data)).expect("memory has a size");
    let from_file = check(source, &options).expect("nothing cancels it");
    assert_eq!(report, from_file);
    let structure = CheckOptions {
        depth: Depth::Structure,
        ..options
    };
    let structure = check(data, &structure).expect("nothing cancels it");
    if structure.verdict == Verdict::Damaged {
        assert_eq!(report.verdict, Verdict::Damaged);
    }
    let mut options = AnalyzeOptions::default();
    options.reader.control = audia_fuzz::control();
    if let Ok(analysis) = analyze(data, &options) {
        assert!(analysis.true_peak >= analysis.sample_peak);
        for place in analysis.silence.listed.iter().chain(&analysis.clipping.listed) {
            assert!(place.start < place.end && place.end <= analysis.duration);
        }
    }
});
