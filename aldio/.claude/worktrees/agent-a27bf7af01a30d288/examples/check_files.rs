//! Tells of every file whether it is broken, on all cores, and can be stopped: `cargo run --release --example check_files -- *.mp3`

#![expect(clippy::print_stdout, clippy::print_stderr, reason = "a program for the terminal")]

use std::{
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::Duration,
};

use aldio::{
    Cancel, Control, ErrorKind, FileSource, Progress,
    check::{CheckOptions, Verdict, check},
};
use rayon::prelude::*;

/// What a scan wants to know. An application shows these four cases differently.
enum State {
    Good,
    Broken(String),
    /// Says nothing about the file: a format or codec that this build cannot read, or a file that cannot be opened.
    Unknown(String),
    Stopped,
}

fn state_of(path: &Path, control: &Control) -> State {
    let options = CheckOptions {
        control: control.clone(),
        // The first damage is enough to call a file broken.
        stop_early: true,
        ..CheckOptions::default()
    };
    match FileSource::open(path).and_then(|source| check(source, &options)) {
        Ok(report) => match report.verdict {
            Verdict::Intact => State::Good,
            Verdict::Damaged => State::Broken(
                report
                    .problems
                    .listed()
                    .first()
                    .map(ToString::to_string)
                    .unwrap_or_default(),
            ),
            Verdict::Unsupported => State::Unknown(report.unsupported.join(", ")),
        },
        Err(error) if error.kind() == ErrorKind::Cancelled => State::Stopped,
        Err(error) => State::Unknown(error.to_string()),
    }
}

/// Counts the bytes of all files together, so that the progress also moves within a large one.
fn control_of_file(stop: &Arc<AtomicBool>, bytes_done: &Arc<AtomicU64>) -> Control {
    let bytes_done = Arc::clone(bytes_done);
    let furthest = AtomicU64::new(0);
    Control {
        cancel: Cancel::from_flag(Arc::clone(stop)),
        progress: Some(Progress::new(move |step| {
            let before = furthest.fetch_max(step.done, Ordering::Relaxed);
            bytes_done.fetch_add(step.done.saturating_sub(before), Ordering::Relaxed);
        })),
        ..Control::default()
    }
}

fn main() {
    let files: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let stop = Arc::new(AtomicBool::new(false));
    let bytes_done = Arc::new(AtomicU64::new(0));
    let is_done = AtomicBool::new(false);

    // The flag belongs to the application, here the Enter key sets it.
    let key = Arc::clone(&stop);
    thread::spawn(move || {
        if io::stdin().read_line(&mut String::new()).is_ok_and(|bytes| bytes > 0) {
            key.store(true, Ordering::Relaxed);
        }
    });

    thread::scope(|scope| {
        scope.spawn(|| {
            while !is_done.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(200));
                eprint!("\r{} MB", bytes_done.load(Ordering::Relaxed) / 1_000_000);
            }
            eprintln!();
        });
        files
            .par_iter()
            .for_each(|path| match state_of(path, &control_of_file(&stop, &bytes_done)) {
                State::Good => println!("{}: good", path.display()),
                State::Broken(problem) => println!("{}: broken, {problem}", path.display()),
                State::Unknown(reason) => println!("{}: not checked, {reason}", path.display()),
                State::Stopped => {}
            });
        is_done.store(true, Ordering::Relaxed);
    });
}
