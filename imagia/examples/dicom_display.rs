//! Shows one frame of a DICOM file with `imagia::dicom_rs::display`: `dicom_display <stored | shown> <file> <frame>
//! <out.raw>` writes the samples as little-endian u16 and prints `<columns> <rows> <bits> <samples per pixel>`. `stored`
//! gives the decoded values, `shown` the frame with its palette or with its window and lookup tables applied.
#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::{error::Error, process::ExitCode};

use imagia::dicom_rs::display::{decode_object_frame, display_frame};

const USAGE: &str = "usage: dicom_display <stored | shown> <file> <frame> <out.raw>";

fn write_frame(args: &[String]) -> Result<String, Box<dyn Error>> {
    let [mode, file, frame, out] = args else {
        return Err(USAGE.into());
    };
    let render = match mode.as_str() {
        "stored" => decode_object_frame,
        "shown" => display_frame,
        _ => return Err(USAGE.into()),
    };
    let image = render(&dicom_object::open_file(file)?, frame.parse()?)?;
    let bytes: Vec<u8> = image.samples_u16().into_iter().flat_map(u16::to_le_bytes).collect();
    std::fs::write(out, bytes)?;
    let (width, height) = (image.width(), image.height());
    Ok(format!(
        "{width} {height} {} {}",
        image.bits(),
        image.color().channels()
    ))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match write_frame(&args) {
        Ok(line) => {
            println!("{line}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
