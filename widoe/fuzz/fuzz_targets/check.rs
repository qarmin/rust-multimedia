//! The verdict about any file must not depend on the number of threads.
#![no_main]

use libfuzzer_sys::fuzz_target;
use widoe::{
    Limits, Threads,
    check::{CheckOptions, check},
};

fuzz_target!(|data: &[u8]| {
    let options = |threads| CheckOptions {
        threads: Threads::new(threads),
        limits: Limits {
            max_pixels: 1 << 20,
            ..Limits::default()
        },
        ..CheckOptions::default()
    };
    let one = check(data, &options(1)).expect("nothing cancels it");
    let two = check(data, &options(2)).expect("nothing cancels it");
    assert_eq!(one, two);
});
