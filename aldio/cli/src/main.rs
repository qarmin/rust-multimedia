mod analyze;
mod check;
mod compare;
mod cut;
mod decode;
mod files;
mod fingerprint;
mod hash;
mod info;
mod repair;
mod similar;
mod split;
mod status;
mod stop;
mod tags;
mod waveform;

use std::process::ExitCode;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(version, about = "Describe, check, repair, cut and decode audio files")]
#[command(
    after_help = "Exit codes: 0 all is well, 1 damaged, 2 unsupported, 3 failed, 130 stopped. With several files the lowest one above 0 wins."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Print container, codec, format and length of every file
    Info(info::Args),
    /// Say of every file whether it is intact, damaged or unsupported, and where the damage is
    Check(check::Args),
    /// Write a new file from what is left of each damaged one, without encoding anything again
    Repair(repair::Args),
    /// Copy a part of a file into a new one, without encoding anything again
    Cut(cut::Args),
    /// Take an album in one file apart into its songs, without encoding anything again
    Split(split::Args),
    /// Print hashes of the sound, which do not change with the tags
    Hash(hash::Args),
    /// Print the acoustic fingerprint, which is nearly the same for files that sound the same
    Fingerprint(fingerprint::Args),
    /// Find the parts that two files have in common, whatever their formats
    Compare(compare::Args),
    /// Find files that sound the same or share a part
    Similar(similar::Args),
    /// Measure loudness, peaks, clipping, silence and the end of the spectrum
    Analyze(analyze::Args),
    /// Print the shape of the wave for a picture of it
    Waveform(waveform::Args),
    /// Show the tags of files, or change them
    Tags(tags::Args),
    /// Decode a file to WAV or raw samples
    Decode(decode::Args),
}

fn main() -> ExitCode {
    let command = Cli::parse().command;
    // Without it Ctrl+C still ends the program.
    if let Err(error) = stop::listen() {
        status::report(&error);
    }
    let result = match command {
        Command::Info(args) => info::run(&args),
        Command::Check(args) => check::run(&args),
        Command::Repair(args) => repair::run(&args),
        Command::Cut(args) => cut::run(&args),
        Command::Split(args) => split::run(&args),
        Command::Hash(args) => hash::run(&args),
        Command::Fingerprint(args) => fingerprint::run(&args),
        Command::Compare(args) => compare::run(&args),
        Command::Similar(args) => similar::run(&args),
        Command::Analyze(args) => analyze::run(&args),
        Command::Waveform(args) => waveform::run(&args),
        Command::Tags(args) => tags::run(&args),
        Command::Decode(args) => decode::run(&args),
    };
    result
        .unwrap_or_else(|error| {
            status::report(&*error);
            status::of_error(&*error)
        })
        .into()
}
