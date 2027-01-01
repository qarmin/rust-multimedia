//! Repairs one file with the library of its kind and measures it before and after. Runs in a process of its own when `check` drives
//! it, so a hang, a crash or an out of memory kill of a library costs one row of the table and nothing more.

use std::{
    ffi::{OsStr, OsString},
    fs,
    path::{Path, PathBuf},
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

use audia::{
    containers::ContainerFormat,
    repair::{Outcome as AudioOutcome, RepairOptions as AudioOptions, repair_file},
};
use imagia::{
    Decode, Description, Error as ImageError, FillMode, Format, RepairOptions as PictureOptions,
    Verdict as ImageVerdict,
};
use serde::{Deserialize, Serialize};
use vidia::{
    Control, Existing, MappedFile,
    repair::{Outcome as VideoOutcome, RepairOptions as VideoOptions, repair},
};

use crate::{
    health::{Health, measure},
    how::How,
    kind::Kind,
    pictures::Originals,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// A new file with nothing wrong in it.
    Repaired,
    /// A new file that still has damage, or whose completeness is not known.
    Partial,
    /// Nothing is wrong with the file; nothing was written.
    Healthy,
    Unrecoverable,
    Unsupported,
    /// The library returned an error.
    Failed,
}

impl Status {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Repaired => "repaired",
            Self::Partial => "partial",
            Self::Healthy => "healthy",
            Self::Unrecoverable => "unrecoverable",
            Self::Unsupported => "unsupported",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Attempt {
    pub status: Status,
    /// How the file was put together, or why it was not.
    pub method: String,
    pub output: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CopyResult {
    pub before: Health,
    pub attempt: Attempt,
    pub after: Option<Health>,
    pub milliseconds: u64,
}

/// `dir/name.repaired.ext` for `dir/name.ext`.
pub fn repaired_path(input: &Path, directory: &Path) -> PathBuf {
    let mut name = input.file_stem().map(OsString::from).unwrap_or_default();
    name.push(".repaired");
    if let Some(extension) = input.extension() {
        name.push(".");
        name.push(extension);
    }
    directory.join(name)
}

fn step(message: &str) {
    log::info!("{message}");
}

pub fn repair_and_measure(
    kind: Kind,
    input: &Path,
    directory: &Path,
    originals: Option<&Originals>,
    how: &How,
    on_before: impl FnOnce(&Health),
) -> std::io::Result<CopyResult> {
    let started = Instant::now();
    fs::create_dir_all(directory)?;
    step(&format!("[{}] measuring {}", kind.name(), input.display()));
    let before = measure(kind, input).with_shown(input, originals);
    step(&format!("before: {before}"));
    on_before(&before);
    let target = repaired_path(input, directory);
    let _stale = fs::remove_file(&target);
    step("repairing");
    let attempt = attempt(kind, input, &target, how);
    step(&format!(
        "repair: {} ({}) after {} ms",
        attempt.status.name(),
        attempt.method,
        started.elapsed().as_millis()
    ));
    let after = attempt.output.as_deref().map(|output| {
        step("measuring the repaired file");
        let after = measure(kind, output).with_shown(output, originals);
        step(&format!("after: {after}"));
        after
    });
    Ok(CopyResult {
        before,
        attempt,
        after,
        milliseconds: started.elapsed().as_millis() as u64,
    })
}

fn attempt(kind: Kind, input: &Path, target: &Path, how: &How) -> Attempt {
    let result = match kind {
        Kind::Video => repair_video(input, target, how),
        Kind::Audio => repair_audio(input, target, how),
        Kind::Image => repair_image(input, target, how),
    };
    result.unwrap_or_else(|error| Attempt {
        status: Status::Failed,
        method: error,
        output: None,
    })
}

fn made(status: Status, method: impl Into<String>, target: &Path) -> Attempt {
    Attempt {
        status,
        method: method.into(),
        output: Some(target.to_path_buf()),
    }
}

fn none(status: Status, method: impl Into<String>) -> Attempt {
    Attempt {
        status,
        method: method.into(),
        output: None,
    }
}

/// Says from time to time how far the work is, so that the log of a repair that hangs tells where.
fn with_progress<T>(control: &Control, work: impl FnOnce() -> T) -> T {
    const PAUSE: Duration = Duration::from_secs(10);
    let (done, is_done) = mpsc::channel::<()>();
    thread::scope(|scope| {
        scope.spawn(move || {
            while is_done.recv_timeout(PAUSE) == Err(RecvTimeoutError::Timeout) {
                let progress = control.progress();
                step(&format!(
                    "{}: {} of {} {}, {:.0}% of the repair",
                    progress.stage,
                    progress.done,
                    progress.total,
                    progress.unit,
                    progress.fraction * 100.0
                ));
            }
        });
        let result = work();
        drop(done);
        result
    })
}

fn repair_video(input: &Path, target: &Path, how: &How) -> Result<Attempt, String> {
    let file = MappedFile::open(input).map_err(|error| error.to_string())?;
    let options = VideoOptions {
        only_whole: how.only_whole,
        keep_gaps: how.keep_gaps,
        references: how.of_videos()?,
        ..VideoOptions::default()
    };
    let outcome = with_progress(&options.control, || repair(&file, &options)).map_err(|error| error.to_string())?;
    Ok(match outcome {
        VideoOutcome::Intact => none(Status::Healthy, "intact"),
        VideoOutcome::Unsupported(reason) => none(Status::Unsupported, reason),
        VideoOutcome::Unrecoverable(reason) => none(Status::Unrecoverable, reason),
        VideoOutcome::Repaired(repaired) => {
            repaired
                .output
                .save(target, Existing::Replace, &Control::default())
                .map_err(|error| error.to_string())?;
            step(&format!(
                "kept {} frames, lost {} ({} of them stay with damage), {:.1} s of gaps taken out, described {:?}, other packets {}, sound lost {:?}",
                repaired.frames_kept,
                repaired.frames_lost,
                repaired.frames_flawed,
                repaired.time_taken_out.as_secs_f64(),
                repaired.frames_described,
                repaired.other_packets,
                repaired.sound_lost
            ));
            if repaired.has_lost_presentation() {
                step("rotation of the pictures and colours that the stream does not tell are lost");
            }
            if let Some(path) = repaired.reference.and_then(|place| how.reference.get(place)) {
                step(&format!("described like {}", path.display()));
            }
            let status = if repaired.verified {
                Status::Repaired
            } else {
                Status::Partial
            };
            made(status, repaired.method.to_string(), target)
        }
    })
}

fn repair_audio(input: &Path, target: &Path, how: &How) -> Result<Attempt, String> {
    let extension = input.extension().and_then(OsStr::to_str);
    let options = AudioOptions {
        expected_format: extension.and_then(ContainerFormat::of_extension),
        references: how.of_sound(),
        ..AudioOptions::default()
    };
    let repair = repair_file(input, target, &options).map_err(|error| error.to_string())?;
    for change in repair.changes.listed() {
        step(&format!("change: {change}"));
    }
    Ok(match repair.outcome {
        AudioOutcome::Intact => none(Status::Healthy, "intact"),
        AudioOutcome::Repaired => made(Status::Repaired, format!("{} changes", repair.changes.count()), target),
        AudioOutcome::Improved => made(Status::Partial, format!("{} changes", repair.changes.count()), target),
        AudioOutcome::Unrecoverable(reason) => none(Status::Unrecoverable, reason),
        AudioOutcome::Unsupported(reason) => none(Status::Unsupported, reason),
    })
}

fn repair_image(input: &Path, target: &Path, how: &How) -> Result<Attempt, String> {
    let bytes = fs::read(input).map_err(|error| error.to_string())?;
    let extension = input.extension().and_then(OsStr::to_str);
    let decode = Decode::new(&bytes);
    let references = how.of_pictures()?;
    let references: Vec<&[u8]> = references.iter().map(Vec::as_slice).collect();
    let options = PictureOptions {
        fill: FillMode::Gray,
        references: &references,
    };
    let fixed = match (
        decode.clone().repair_with(&options),
        extension.and_then(Format::from_extension),
    ) {
        (Err(ImageError::UnknownFormat), Some(expected)) => decode.format(expected).repair_with(&options),
        (repaired, _) => repaired,
    };
    let fixed = match fixed {
        Ok(fixed) => fixed,
        Err(error) => return Ok(none(Status::Unrecoverable, error.to_string())),
    };
    if fixed.verdict == ImageVerdict::Intact {
        return Ok(none(Status::Healthy, "intact"));
    }
    fs::write(target, &fixed.bytes).map_err(|error| error.to_string())?;
    if let Some(frames) = fixed.frames {
        step(&format!(
            "frames: {} whole, {} damaged, {} lost",
            frames.whole, frames.damaged, frames.lost
        ));
    }
    let how = match (fixed.lossless, fixed.description) {
        (true, Description::Stored) => "lossless rewrite",
        (true, Description::Guessed) => "lossless rewrite, size and form of the picture are guessed",
        (true, Description::Reference) => "lossless rewrite with the tables of a reference",
        (false, _) => "lossy rewrite",
    };
    let status = if fixed.verdict == ImageVerdict::Tolerated {
        Status::Repaired
    } else {
        Status::Partial
    };
    Ok(made(status, how, target))
}
