#![allow(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "a command line program: the table goes to standard output, progress and logs to standard error"
)]

mod all;
mod damage;
mod health;
mod kind;
mod logging;
mod manifest;
mod pictures;
mod repair;
mod runner;
mod samples;
mod stress;
mod table;
mod verdict;

use std::{
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use clap::{Parser, Subcommand};

use crate::{health::measure, kind::Kind, pictures::Originals};

const DEFAULT_TIMEOUT_SECONDS: u64 = 600;
const CORES_OF_JOB: usize = 4;
const EXIT_NEEDS_A_LOOK: u8 = 1;
const EXIT_FAILED: u8 = 2;

#[derive(Parser)]
#[command(
    name = "mmfix",
    version,
    about = "Damage audio, image and video files and repair them with audia, imagia and vidia, to see what a repair really does"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List the kinds of damage that `make` and `check` know
    List,
    /// Write one damaged copy of a healthy file for every kind of damage, with a manifest naming them
    Make {
        file: PathBuf,
        /// Directory for the copies, by default <name of the file>_mmfix next to it
        #[arg(short, long)]
        output_dir: Option<PathBuf>,
        /// The same seed always gives the same bytes
        #[arg(long, default_value_t = 0)]
        seed: u64,
        /// Only these damages, by name, as in `list`
        #[arg(long, value_delimiter = ',')]
        only: Vec<String>,
        /// Audio, image or video; by default from the extension
        #[arg(long)]
        kind: Option<Kind>,
    },
    /// Repair every damaged copy and print what each looked like before and after. Gets a healthy file, which is damaged first, or a
    /// directory written by `make`. Every copy is repaired in a process of its own with a time limit and a log in `logs/`
    Check {
        /// A healthy file, or a directory of `make`
        path: PathBuf,
        /// Where copies, repaired files, logs and the report go; by default the directory itself, or <name of the file>_mmfix next to the file
        #[arg(short, long)]
        output_dir: Option<PathBuf>,
        #[arg(long, default_value_t = 0)]
        seed: u64,
        #[arg(long, value_delimiter = ',')]
        only: Vec<String>,
        #[arg(long)]
        kind: Option<Kind>,
        /// Copies repaired at the same time, by default one for every four cores, as a repair uses several
        #[arg(short, long)]
        jobs: Option<usize>,
        /// Seconds after which a repair is stopped and counted as a hang
        #[arg(long, default_value_t = DEFAULT_TIMEOUT_SECONDS)]
        timeout: u64,
    },
    /// The whole flow in one command: make healthy samples of many formats (needs ffmpeg), damage each in every way, repair the copies,
    /// print a table for each sample and a summary of all. Everything lands in `./mmfix_all` with a log of every copy
    All {
        #[arg(short, long, default_value = "mmfix_all")]
        output_dir: PathBuf,
        /// Only these kinds of files
        #[arg(long, value_delimiter = ',')]
        kinds: Vec<Kind>,
        /// Only these samples, by name as in `list`
        #[arg(long, value_delimiter = ',')]
        samples: Vec<String>,
        /// Damage the media files of this directory instead of making samples
        #[arg(long)]
        from: Option<PathBuf>,
        /// Only these damages, by name as in `list`
        #[arg(long, value_delimiter = ',')]
        only: Vec<String>,
        #[arg(long, default_value_t = 0)]
        seed: u64,
        #[arg(short, long)]
        jobs: Option<usize>,
        #[arg(long, default_value_t = DEFAULT_TIMEOUT_SECONDS)]
        timeout: u64,
    },
    /// Repair single files, whatever their kind, and print what came back; the original stays as it is
    Repair {
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// Directory for the repaired files, by default next to each file
        #[arg(short, long)]
        output_dir: Option<PathBuf>,
        #[arg(long)]
        kind: Option<Kind>,
    },
    /// Say how much of every file can be read and how many problems it has
    Health {
        #[arg(required = true)]
        files: Vec<PathBuf>,
        #[arg(long)]
        kind: Option<Kind>,
    },
    /// Repairs one file and prints the result as JSON; what `check` runs for every copy
    #[command(hide = true)]
    Worker {
        file: PathBuf,
        #[arg(long)]
        kind: Kind,
        #[arg(long)]
        output_dir: PathBuf,
        /// Digests of the pictures of the original
        #[arg(long)]
        pictures: Option<PathBuf>,
    },
}

fn main() -> ExitCode {
    let command = Cli::parse().command;
    // `all` and `check` start theirs once they know where their log file goes
    if let Command::Worker { .. } = command {
        logging::init(None, handsome_logger::LevelFilter::Debug);
    }
    let result = run(command);
    logging::flush();
    match result {
        Ok(code) => code,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(EXIT_FAILED)
        }
    }
}

fn run(command: Command) -> Result<ExitCode, String> {
    match command {
        Command::List => {
            println!("damages:");
            for variant in damage::VARIANTS {
                println!("  {:<12} {}", variant.name, variant.damage.label());
            }
            println!("samples of `all`:");
            for sample in samples::samples() {
                println!("  {:<14} {}", sample.name, sample.kind.name());
            }
            Ok(ExitCode::SUCCESS)
        }
        Command::Make {
            file,
            output_dir,
            seed,
            only,
            kind,
        } => {
            let kind = stress::kind_of(&file, kind)?;
            let directory = output_dir.unwrap_or_else(|| default_directory(&file));
            let made = manifest::write(&file, kind, &directory, seed, &only)?;
            println!(
                "wrote {} damaged copies of {} into {}",
                made.entries.len(),
                file.display(),
                directory.display()
            );
            Ok(ExitCode::SUCCESS)
        }
        Command::Check {
            path,
            output_dir,
            seed,
            only,
            kind,
            jobs,
            timeout,
        } => check(&path, output_dir, seed, &only, kind, jobs, timeout),
        Command::All {
            output_dir,
            kinds,
            samples,
            from,
            only,
            seed,
            jobs,
            timeout,
        } => {
            let options = all::AllOptions {
                directory: output_dir,
                kinds,
                samples,
                from,
                only,
                seed,
                check: check_options(jobs, timeout),
            };
            Ok(exit(all::run(&options)?))
        }
        Command::Repair {
            files,
            output_dir,
            kind,
        } => repair_files(&files, output_dir.as_deref(), kind),
        Command::Health { files, kind } => {
            let mut all_clean = true;
            for file in &files {
                let health = measure(stress::kind_of(file, kind)?, file);
                all_clean &= health.is_clean();
                println!("{}: {health}", file.display());
            }
            Ok(exit(all_clean))
        }
        Command::Worker {
            file,
            kind,
            output_dir,
            pictures,
        } => {
            let originals = pictures.as_deref().map(Originals::load).transpose()?;
            let result = repair::repair_and_measure(kind, &file, &output_dir, originals.as_ref(), |before| {
                if let Ok(json) = serde_json::to_string(before) {
                    println!("{json}");
                }
            })
            .map_err(|error| error.to_string())?;
            println!("{}", serde_json::to_string(&result).map_err(|error| error.to_string())?);
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn exit(good: bool) -> ExitCode {
    if good {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(EXIT_NEEDS_A_LOOK)
    }
}

/// `dir/Q.mp4` gives `dir/Q_mmfix`, so a run sits next to its input.
fn default_directory(file: &Path) -> PathBuf {
    let stem = file
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    file.with_file_name(format!("{stem}_mmfix"))
}

fn check(
    path: &Path,
    output_dir: Option<PathBuf>,
    seed: u64,
    only: &[String],
    kind: Option<Kind>,
    jobs: Option<usize>,
    timeout: u64,
) -> Result<ExitCode, String> {
    let (directory, mut manifest) = if path.is_dir() {
        (output_dir.unwrap_or_else(|| path.to_path_buf()), manifest::read(path)?)
    } else {
        let kind = stress::kind_of(path, kind)?;
        let directory = output_dir.unwrap_or_else(|| default_directory(path));
        (directory.clone(), manifest::write(path, kind, &directory, seed, only)?)
    };
    stress::only_names(&mut manifest, only)?;
    logging::init(
        Some(&directory.join(stress::LOG_NAME)),
        handsome_logger::LevelFilter::Info,
    );
    let summary = stress::check(&directory, &manifest, &check_options(jobs, timeout))?;
    Ok(exit(summary.bad.is_empty()))
}

fn check_options(jobs: Option<usize>, timeout: u64) -> stress::CheckOptions {
    stress::CheckOptions {
        jobs: jobs.unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map_or(1, usize::from)
                .div_ceil(CORES_OF_JOB)
        }),
        timeout: Duration::from_secs(timeout),
    }
}

fn repair_files(files: &[PathBuf], output_dir: Option<&Path>, kind: Option<Kind>) -> Result<ExitCode, String> {
    let mut all_good = true;
    for file in files {
        let kind = stress::kind_of(file, kind)?;
        let directory = output_dir.map_or_else(
            || file.parent().map_or_else(|| PathBuf::from("."), Path::to_path_buf),
            Path::to_path_buf,
        );
        let result =
            repair::repair_and_measure(kind, file, &directory, None, |_| {}).map_err(|error| error.to_string())?;
        let verdict = verdict::judge(&result);
        all_good &= !verdict.is_bad();
        println!(
            "{}: {} ({}), {verdict}",
            file.display(),
            result.attempt.status.name(),
            result.attempt.method
        );
        println!("  before: {}", result.before);
        if let (Some(after), Some(output)) = (&result.after, &result.attempt.output) {
            println!("  after:  {after}");
            println!("  written to {}", output.display());
        }
    }
    Ok(exit(all_good))
}
