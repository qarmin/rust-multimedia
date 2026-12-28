//! Prints time, size and mean brightness of the first frames: `cargo run --release --example frames -- video.mp4`.
#![expect(clippy::print_stdout, reason = "an example prints its result")]

use std::{env, error::Error, path::Path};

use widoe::{Cancel, Limits, MappedFile, VideoReader, media::Plane};

const FRAMES: usize = 10;

fn mean(plane: &Plane) -> f64 {
    let (sum, count) = match plane {
        Plane::U8(samples) => (
            samples.iter().map(|&sample| u64::from(sample)).sum::<u64>(),
            samples.len(),
        ),
        Plane::U16(samples) => (samples.iter().map(|&sample| u64::from(sample)).sum(), samples.len()),
    };
    sum as f64 / count.max(1) as f64
}

fn main() -> Result<(), Box<dyn Error>> {
    let path = env::args().nth(1).ok_or("usage: frames <video>")?;
    let file = MappedFile::open(Path::new(&path))?;
    let mut reader = VideoReader::open(&file, Limits::default(), &Cancel::default())?;
    for _ in 0..FRAMES {
        let Some((seconds, frame)) = reader.next_frame()? else {
            break;
        };
        let [luma, ..] = &frame.planes;
        println!(
            "{seconds:.3} s: {}x{}, brightness {:.1}",
            frame.width,
            frame.height,
            mean(luma)
        );
    }
    Ok(())
}
