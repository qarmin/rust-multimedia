//! Progress and stopping of all long operations.
#![cfg(all(feature = "repair", feature = "similar", feature = "containers", feature = "codecs"))]

use std::{
    fs,
    path::Path,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use vidia::{
    Cancel, Control, Error, Progress, Result, Threads,
    check::{CheckOptions, check},
    repair::{RepairOptions, repair},
    similar::{Signature, SignatureOptions},
};

type Operation = fn(&[u8], Control) -> Result<()>;

/// Far more than it takes, for tests on a busy computer.
const PATIENCE: Duration = Duration::from_secs(2);
const THREADS: usize = 3;

const OPERATIONS: [(&str, Operation); 3] = [
    ("check", |data, control| {
        let options = CheckOptions {
            control,
            threads: Threads::new(THREADS),
            ..CheckOptions::default()
        };
        check(data, &options).map(drop)
    }),
    ("repair", |data, control| {
        let options = RepairOptions {
            control,
            threads: Threads::new(THREADS),
            ..RepairOptions::default()
        };
        repair(data, &options).map(drop)
    }),
    ("signature", |data, control| {
        let options = SignatureOptions {
            control,
            ..SignatureOptions::default()
        };
        Signature::new(data, &options).map(drop)
    }),
];

fn samples() -> Vec<(String, Vec<u8>)> {
    let names = [
        "h264/main_cabac_b.mp4",
        "similar/first.mp4",
        "mpeg2/interlaced.mkv",
        "vp9/profile0.webm",
    ];
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let read = |name: &str| fs::read(corpus.join(name)).unwrap();
    let mut samples: Vec<_> = names.iter().map(|&name| (name.to_owned(), read(name))).collect();
    let mut damaged = read(names[0]);
    let middle = damaged.len() / 2;
    damaged[middle..middle + 500].fill(0x55);
    samples.push(("damaged".to_owned(), damaged));
    samples
}

#[test]
fn progress_rises_to_the_end() {
    for (name, data) in samples() {
        for (what, operation) in OPERATIONS {
            let heard = Arc::new(Mutex::new(Vec::<Progress>::new()));
            let calls = Arc::clone(&heard);
            let control = Control::with_listener(Cancel::default(), move |progress| {
                calls.lock().unwrap().push(progress);
            });
            operation(&data, control.clone()).unwrap();
            let heard = heard.lock().unwrap();
            assert!(heard.is_sorted_by(|a, b| a.fraction <= b.fraction), "{what} of {name}");
            assert!(heard.len() > 5, "{what} of {name}: {} calls", heard.len());
            assert!(control.progress().fraction > 0.999_999, "{what} of {name}: {control:?}");
        }
    }
}

#[test]
fn operations_stop_at_any_moment() {
    const MOMENTS: u32 = 5;
    for (name, data) in samples() {
        for (what, operation) in OPERATIONS {
            let start = Instant::now();
            operation(&data, Control::default()).unwrap();
            let whole = start.elapsed();
            for moment in 0..MOMENTS {
                let control = Control::default();
                thread::scope(|scope| {
                    let work = scope.spawn(|| operation(&data, control.clone()));
                    thread::sleep(whole * moment / MOMENTS);
                    control.cancel();
                    let asked = Instant::now();
                    let result = work.join().unwrap();
                    assert!(asked.elapsed() < PATIENCE, "{what} of {name}");
                    assert!(
                        matches!(result, Ok(()) | Err(Error::Cancelled)),
                        "{what} of {name}: {result:?}"
                    );
                });
            }
        }
    }
}
