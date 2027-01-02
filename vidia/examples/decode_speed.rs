//! Decodes a whole video and prints the number of its frames, for `scripts/measure_decoding.py`:
//! `cargo run --release --example decode_speed -- THREADS VIDEO`.
#![expect(clippy::print_stdout, reason = "an example prints its result")]

use std::{env, error::Error, hint::black_box, path::Path};

use vidia::{Cancel, Limits, MappedFile, VideoReader};

fn main() -> Result<(), Box<dyn Error>> {
    const USAGE: &str = "usage: decode_speed <threads> <video>";
    let threads = env::args().nth(1).ok_or(USAGE)?.parse()?;
    let path = env::args().nth(2).ok_or(USAGE)?;
    let file = MappedFile::open(Path::new(&path))?;
    let mut reader = VideoReader::open(&file, Limits::default(), &Cancel::default())?;
    reader.set_threads(threads);
    let mut frames = 0;
    while let Some((_, frame)) = reader.next_frame()? {
        black_box(&frame);
        frames += 1;
    }
    println!("{frames}");
    Ok(())
}
