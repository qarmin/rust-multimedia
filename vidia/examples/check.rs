//! Prints the verdict about a file: `cargo run --release --example check -- video.mp4`.
#![expect(clippy::print_stdout, reason = "an example prints its result")]

use std::{env, error::Error, path::Path};

use vidia::{
    MappedFile,
    check::{CheckOptions, check},
};

fn main() -> Result<(), Box<dyn Error>> {
    let path = env::args().nth(1).ok_or("usage: check <video>")?;
    let file = MappedFile::open(Path::new(&path))?;
    let report = check(&file, &CheckOptions::default())?;
    println!("{:?}, {} frames", report.verdict, report.frames);
    for problem in &report.problems {
        println!("  {:?} s, byte {:?}: {}", problem.time, problem.offset, problem.message);
    }
    Ok(())
}
