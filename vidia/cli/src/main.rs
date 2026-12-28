mod captions;
mod check;
mod compare;
mod container;
mod cropping;
mod decode;
mod encode;
#[cfg(feature = "hardware")]
mod hardware;
mod join;
mod pictures;
mod probe;
mod repair;
mod shaping;
mod shared;
mod similar;
mod split;
mod subtitles;
mod trim;
mod watch;

use std::{path::PathBuf, process::ExitCode};

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(version, about = "Probe, check, repair and compare video files")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print container, tracks and duration of every file
    Probe {
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// One JSON object for each file and line
        #[arg(long)]
        json: bool,
    },
    /// Tell whether files are intact, damaged or unsupported, and where the damage is
    Check(check::Args),
    /// Write what is left of damaged files into new ones that play
    Repair(repair::Args),
    /// Decode the first video track: digests of all frames, a Y4M file or one frame as PNG
    Decode(decode::Args),
    /// Write pictures of videos: evenly spread, at given times, all key pictures or many on one sheet
    Pictures(pictures::Args),
    /// Cut a video without encoding it again, or leave out tracks
    Trim(trim::Args),
    /// Divide a video into files without encoding it again
    Split(split::Args),
    /// Put files with the same tracks behind one another without encoding them again
    Join(join::Args),
    /// Write the closed captions of television in a video as subtitles (SRT or VTT)
    Captions(captions::Args),
    /// Write a track of subtitles that are text as SRT or VTT
    Subtitles(subtitles::Args),
    /// Encode the first video track again into a new file
    Encode(encode::Args),
    /// List the graphics cards that can decode, and what they can
    #[cfg(feature = "hardware")]
    Hardware,
    /// Tell by PSNR and SSIM how far a video is from its original, picture by picture
    Compare(compare::Args),
    /// Find videos with the same content, whatever their size, codec, bit rate or black bars
    Similar(similar::Args),
}

fn main() -> ExitCode {
    let result = match Cli::parse().command {
        Command::Probe { files, json } => probe::run(&files, json),
        Command::Check(args) => check::run(&args),
        Command::Repair(args) => repair::run(&args),
        Command::Decode(args) => decode::run(&args),
        Command::Pictures(args) => pictures::run(&args),
        Command::Trim(args) => trim::run(&args),
        Command::Split(args) => split::run(&args),
        Command::Join(args) => join::run(&args),
        Command::Captions(args) => captions::run(&args),
        Command::Subtitles(args) => subtitles::run(&args),
        Command::Encode(args) => encode::run(&args),
        #[cfg(feature = "hardware")]
        Command::Hardware => hardware::run(),
        Command::Compare(args) => compare::run(&args),
        Command::Similar(args) => similar::run(&args),
    };
    match result {
        Ok(status) => status,
        Err(error) => report(&*error),
    }
}

#[expect(
    clippy::print_stderr,
    reason = "the one place where a fatal error is shown to the user"
)]
fn report(error: &(dyn std::error::Error + 'static)) -> ExitCode {
    if matches!(error.downcast_ref(), Some(vidia::Error::Cancelled)) {
        eprintln!("stopped");
        return ExitCode::from(watch::EXIT_STOPPED);
    }
    eprintln!("error: {}", with_causes(error));
    ExitCode::FAILURE
}

/// The error and what led to it, which it does not tell itself.
fn with_causes(error: &(dyn std::error::Error + 'static)) -> String {
    let mut message = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        message = format!("{message}: {cause}");
        source = cause.source();
    }
    message
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn arguments_do_not_clash() {
        Cli::command().debug_assert();
        Cli::try_parse_from(["vidia", "pictures", "--keys", "--threads", "1", "a.mp4"]).unwrap();
        Cli::try_parse_from(["vidia", "encode", "--estimate", "a.mp4"]).unwrap();
        Cli::try_parse_from(["vidia", "encode", "a.mp4"]).map(drop).unwrap_err();
    }
}
