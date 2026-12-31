//! Writes what is left of a damaged file: `cargo run --release --example repair -- broken.mp4 repaired.mp4`.
#![expect(clippy::print_stdout, reason = "an example prints its result")]

use std::{env, error::Error, path::Path};

use vidia::{
    Control, Existing, MappedFile,
    repair::{Outcome, RepairOptions, repair},
};

fn main() -> Result<(), Box<dyn Error>> {
    let mut arguments = env::args().skip(1);
    let (source, target) = arguments
        .next()
        .zip(arguments.next())
        .ok_or("usage: repair <damaged> <new file>")?;
    let file = MappedFile::open(Path::new(&source))?;
    match repair(&file, &RepairOptions::default())? {
        Outcome::Intact => println!("nothing to repair"),
        Outcome::Repaired(repaired) => {
            repaired.output.save(target, Existing::Keep, &Control::default())?;
            println!(
                "{} whole frames, {} damaged ones kept, {} left out",
                repaired.frames_kept,
                repaired.frames_flawed,
                repaired.frames_lost - repaired.frames_flawed
            );
        }
        Outcome::Unrecoverable(reason) | Outcome::Unsupported(reason) => println!("not repaired: {reason}"),
    }
    Ok(())
}
