//! What the repair writes has to be readable, and intact when it says so.
#![no_main]

use libfuzzer_sys::fuzz_target;
use vidia::{
    Limits,
    check::{CheckOptions, Verdict, check},
    repair::{Outcome, RepairOptions, repair},
};

fuzz_target!(|data: &[u8]| {
    let limits = Limits {
        max_pixels: 1 << 20,
        ..Limits::default()
    };
    let options = RepairOptions {
        limits,
        // a search for them takes longer than an input may
        only_known_settings: true,
        ..RepairOptions::default()
    };
    let Ok(Outcome::Repaired(repaired)) = repair(data, &options) else {
        return;
    };
    let options = CheckOptions {
        limits,
        ..CheckOptions::default()
    };
    let report = check(&repaired.output.to_bytes(), &options).expect("nothing cancels it");
    if repaired.verified {
        assert_ne!(report.verdict, Verdict::Damaged, "{report:?}");
    }
});
