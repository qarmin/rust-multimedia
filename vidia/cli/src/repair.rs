#![expect(
    clippy::indexing_slicing,
    reason = "a key of a JSON object is assigned, never an index"
)]

use std::{
    error::Error,
    ffi::OsString,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use serde_json::{Value, json};
use vidia::{
    Limits, MappedFile,
    check::{CheckOptions, check},
    repair::{Outcome, Reference, RepairOptions, repair},
};

use crate::{
    shared::{ReplaceArgs, ThreadArgs},
    watch::Watch,
    with_causes,
};

/// Shares of the time that a file takes; the rest is for checking the new file.
const REPAIR_SHARE: f64 = 0.7;
const WRITE_SHARE: f64 = 0.1;

const EXIT_UNRECOVERABLE: u8 = 1;
const EXIT_FAILED: u8 = 2;
const EXIT_UNSUPPORTED: u8 = 3;
const SOUND_LOST: &str = "sound_lost";

/// Exit code: 0 when every file is intact or was repaired, 1 when nothing of one could be recovered, 2 when one cannot be
/// read or written, 3 when one is unsupported; the lowest of them wins over the others
#[derive(clap::Args)]
pub(crate) struct Args {
    #[arg(required = true)]
    files: Vec<PathBuf>,
    /// Directory for the repaired files, by default that of each damaged file
    #[arg(long, short)]
    output: Option<PathBuf>,
    #[command(flatten)]
    replace: ReplaceArgs,
    /// Leave out damaged pictures and those predicted from them: no damage is visible, but more is missing
    #[arg(long)]
    only_whole: bool,
    /// Leave all times as they are, instead of shortening stretches that lost pictures and sound to a second
    #[arg(long)]
    keep_gaps: bool,
    /// Intact file from the same camera or program, for files that lost the description of their video; may be given several times, then
    /// the one that fits best is taken
    #[arg(long, value_name = "FILE")]
    reference: Vec<PathBuf>,
    /// Do not search for the settings of a video that nothing describes, which can take minutes
    #[arg(long)]
    only_known_settings: bool,
    /// Check the new file as well
    #[arg(long)]
    verify: bool,
    /// One JSON object for each file and line
    #[arg(long)]
    json: bool,
    #[command(flatten)]
    threads: ThreadArgs,
}

/// What happened to one file.
struct Done {
    code: Option<u8>,
    result: &'static str,
    details: Value,
}

fn references(paths: &[PathBuf]) -> Result<Vec<Reference>, Box<dyn Error>> {
    let read = |path: &PathBuf| -> Result<Reference, Box<dyn Error>> {
        Ok(Reference::new(&MappedFile::open(path)?, Limits::default())?)
    };
    paths
        .iter()
        .map(|path| read(path).map_err(|error| format!("{}: {}", path.display(), with_causes(&*error)).into()))
        .collect()
}

pub(crate) fn run(args: &Args) -> Result<ExitCode, Box<dyn Error>> {
    let watch = Watch::start();
    let options = RepairOptions {
        threads: args.threads.get(),
        only_whole: args.only_whole,
        keep_gaps: args.keep_gaps,
        references: references(&args.reference)?,
        only_known_settings: args.only_known_settings,
        ..RepairOptions::default()
    };
    let mut out = io::stdout().lock();
    let mut status = None;
    for (index, path) in args.files.iter().enumerate() {
        let options = RepairOptions {
            control: watch.file(index, args.files.len()),
            ..options.clone()
        };
        let done = repair_file(path, args, &options).unwrap_or_else(|error| Done {
            code: Some(EXIT_FAILED),
            result: "failed",
            details: json!({ "reason": with_causes(&*error) }),
        });
        watch.control.check()?;
        let _quiet = watch.pause();
        status = [status, done.code].into_iter().flatten().min();
        write_result(&mut out, path, &done, args.json)?;
    }
    Ok(status.map_or(ExitCode::SUCCESS, ExitCode::from))
}

fn repair_file(path: &Path, args: &Args, options: &RepairOptions) -> Result<Done, Box<dyn Error>> {
    let data = MappedFile::open(path)?;
    let control = &options.control;
    let options = &RepairOptions {
        control: control.part(REPAIR_SHARE),
        ..options.clone()
    };
    Ok(match repair(&data, options)? {
        Outcome::Intact => Done {
            code: None,
            result: "intact",
            details: json!({}),
        },
        Outcome::Unsupported(reason) => Done {
            code: Some(EXIT_UNSUPPORTED),
            result: "unsupported",
            details: json!({ "reason": reason }),
        },
        Outcome::Unrecoverable(reason) => Done {
            code: Some(EXIT_UNRECOVERABLE),
            result: "unrecoverable",
            details: json!({ "reason": reason }),
        },
        Outcome::Repaired(repaired) => {
            if let Some(folder) = &args.output {
                fs::create_dir_all(folder)?;
            }
            let target = target_of(path, args.output.as_deref());
            repaired
                .output
                .save(&target, args.replace.existing(), &control.part(WRITE_SHARE))?;
            let mut details = json!({
                "output": target,
                "method": repaired.method.to_string(),
                "frames_kept": repaired.frames_kept,
                "frames_lost": repaired.frames_lost,
                "frames_flawed": repaired.frames_flawed,
                "time_taken_out": repaired.time_taken_out.as_secs_f64(),
                "frames_described": repaired.frames_described,
                "other_packets": repaired.other_packets,
                SOUND_LOST: repaired.sound_lost,
                "decodes_cleanly": repaired.verified,
                "settings_guessed": repaired.has_guessed_settings,
                "presentation_lost": repaired.has_lost_presentation(),
            });
            if let Some(reference) = repaired.reference.and_then(|place| args.reference.get(place)) {
                details["reference"] = json!(reference);
            }
            if args.verify {
                let options = CheckOptions {
                    threads: options.threads.clone(),
                    control: control.part(1.0 - REPAIR_SHARE - WRITE_SHARE),
                    ..CheckOptions::default()
                };
                let report = check(&MappedFile::open(&target)?, &options)?;
                details["verdict"] = json!(report.verdict.to_string());
            }
            Done {
                code: None,
                result: "repaired",
                details,
            }
        }
    })
}

fn target_of(path: &Path, directory: Option<&Path>) -> PathBuf {
    let mut name = path.file_stem().map(OsString::from).unwrap_or_default();
    name.push(".repaired");
    if let Some(extension) = path.extension() {
        name.push(".");
        name.push(extension);
    }
    directory.map_or_else(|| path.with_file_name(&name), |directory| directory.join(&name))
}

fn write_result(out: &mut impl Write, path: &Path, done: &Done, as_json: bool) -> io::Result<()> {
    if as_json {
        let mut line = json!({ "path": path, "result": done.result });
        if let (Some(line), Some(details)) = (line.as_object_mut(), done.details.as_object()) {
            line.extend(details.clone());
        }
        return writeln!(out, "{line}");
    }
    writeln!(out, "{}: {}", path.display(), done.result)?;
    for (name, value) in done.details.as_object().into_iter().flatten() {
        let text = match value {
            Value::Null if name == SOUND_LOST => "all of it, if there was any".to_owned(),
            Value::Null => "unknown".to_owned(),
            Value::String(text) => text.clone(),
            _ => value.to_string(),
        };
        writeln!(out, "  {}: {text}", name.replace('_', " "))?;
    }
    Ok(())
}
