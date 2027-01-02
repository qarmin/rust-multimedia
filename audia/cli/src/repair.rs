use std::{
    error::Error,
    ffi::{OsStr, OsString},
    fs,
    io::{self, Write},
    num::NonZeroUsize,
    path::{Path, PathBuf},
};

use audia::{
    FileSource,
    containers::ContainerFormat,
    repair::{Change, DamagedSound, Outcome, Reference, Repair, RepairOptions, repair_file},
};
use serde_json::{Value, json};

use crate::{
    check::problem_to_json,
    files::{self, Show},
    status::Status,
    stop,
};

/// The original is never changed. Next to it, or in the directory given with `--output`, a new file `name.repaired.flac` is written and checked. Intact files are left out.
#[derive(clap::Args)]
pub(crate) struct Args {
    #[arg(required = true)]
    files: Vec<PathBuf>,
    /// Directory for the new files
    #[arg(long, short)]
    output: Option<PathBuf>,
    /// What to do with sound that cannot be saved
    #[arg(long, value_enum, default_value_t)]
    damaged: Damaged,
    /// Drop damaged sound in front of the first good one
    #[arg(long)]
    trim_start: bool,
    /// Drop damaged sound behind the last good one
    #[arg(long)]
    trim_end: bool,
    /// Good MP4, WAV or Ogg with Vorbis of the same device or program, for files that have lost their description; may be given several times
    #[arg(long, value_name = "FILE")]
    reference: Vec<PathBuf>,
    /// Replace repaired files that exist already
    #[arg(long)]
    force: bool,
    /// One JSON object for each file and line
    #[arg(long)]
    json: bool,
    /// Files to repair at the same time, by default one for each core
    #[arg(long)]
    threads: Option<NonZeroUsize>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
enum Damaged {
    /// Replace it by silence of the same length
    #[default]
    Silence,
    /// Leave it out, the sound gets shorter
    Remove,
    /// Copy it as it is
    Keep,
}

pub(crate) fn run(args: &Args) -> Result<Status, Box<dyn Error>> {
    let options = RepairOptions {
        damaged_sound: match args.damaged {
            Damaged::Silence => DamagedSound::Silence,
            Damaged::Remove => DamagedSound::Remove,
            Damaged::Keep => DamagedSound::Keep,
        },
        trim_start: args.trim_start,
        trim_end: args.trim_end,
        references: args
            .reference
            .iter()
            .map(|path| read_reference(path))
            .collect::<Result<_, _>>()?,
        control: stop::control(),
        expected_format: None,
    };
    if let Some(directory) = &args.output {
        fs::create_dir_all(directory).map_err(|error| format!("cannot create {}: {error}", directory.display()))?;
    }
    files::for_each(&args.files, args.threads, args.json, |path| {
        let target = target_of(path, args.output.as_deref());
        let extension = path.extension().and_then(OsStr::to_str);
        let options = RepairOptions {
            expected_format: extension.and_then(ContainerFormat::of_extension),
            ..options.clone()
        };
        let repair = if args.force {
            files::replace(
                &target,
                |new| repair_file(path, new, &options),
                |repair| repair.outcome.is_written(),
            )?
        } else {
            repair_file(path, &target, &options)?
        };
        Ok(Done { repair, target })
    })
}

fn read_reference(path: &Path) -> Result<Reference, String> {
    let reference = FileSource::open(path).and_then(|file| Reference::read(file, &stop::control()));
    reference.map_err(|error| format!("{}: {error}", path.display()))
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

struct Done {
    repair: Repair,
    target: PathBuf,
}

impl Show for Done {
    fn status(&self) -> Status {
        match self.repair.outcome {
            Outcome::Intact | Outcome::Repaired => Status::Good,
            Outcome::Improved | Outcome::Unrecoverable(_) => Status::Damaged,
            Outcome::Unsupported(_) => Status::Unsupported,
        }
    }

    fn to_json(&self, path: &Path) -> Value {
        let Repair {
            outcome,
            before,
            after,
            changes,
        } = &self.repair;
        let after = after.iter().flat_map(|report| report.problems.listed());
        json!({
            "path": path,
            "outcome": outcome.to_string(),
            "reason": outcome.reason(),
            "output": outcome.is_written().then_some(&self.target),
            "problem_count": before.problems.count(),
            "change_count": changes.count(),
            "changes": changes.listed().iter().map(change_to_json).collect::<Vec<_>>(),
            "problems_left": after.map(problem_to_json).collect::<Vec<_>>(),
        })
    }

    fn write_text(&self, out: &mut dyn Write, path: &Path) -> io::Result<()> {
        let Repair {
            outcome,
            after,
            changes,
            ..
        } = &self.repair;
        write!(out, "{}: {outcome}", path.display())?;
        if let Some(reason) = outcome.reason() {
            write!(out, ", {reason}")?;
        }
        if outcome.is_written() {
            write!(out, ", written to {}", self.target.display())?;
        }
        writeln!(out)?;
        for change in changes.listed() {
            writeln!(out, "  {change}")?;
        }
        let hidden = changes.count() - changes.listed().len() as u64;
        if hidden > 0 {
            writeln!(out, "  and {hidden} more changes")?;
        }
        for problem in after.iter().flat_map(|report| report.problems.listed()) {
            writeln!(out, "  still there: {problem}")?;
        }
        Ok(())
    }
}

fn change_to_json(change: &Change) -> Value {
    json!({
        "kind": change.kind.to_string(),
        "offset": change.offset,
        "time": change.time.map(|time| time.as_secs_f64()),
        "duration": change.duration.map(|duration| duration.as_secs_f64()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_new_name_keeps_the_extension() {
        assert_eq!(
            target_of(Path::new("a/b.c.flac"), None),
            Path::new("a/b.c.repaired.flac")
        );
        assert_eq!(
            target_of(Path::new("a/b"), Some(Path::new("d"))),
            Path::new("d/b.repaired")
        );
    }
}
