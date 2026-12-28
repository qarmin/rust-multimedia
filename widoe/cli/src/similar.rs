#![expect(
    clippy::indexing_slicing,
    reason = "a key of a JSON object is assigned, never an index"
)]

use std::{
    error::Error,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Mutex, PoisonError},
};

use serde_json::{Value, json};
use widoe::{
    ContainerFormat, MappedFile, Stage, Unit,
    similar::{ClipOptions, CompareOptions, Group, Match, Relation, Signature, SignatureOptions, find_similar},
};

use crate::{shared::ThreadArgs, watch::Watch, with_causes};

/// How much of the time goes into reading the files, the rest into comparing them.
const SIGNING_SHARE: f64 = 0.95;

/// Exit code 0 also when nothing similar was found; files that cannot be read are listed on standard error
#[derive(clap::Args)]
pub(crate) struct Args {
    /// Files, or directories searched with all their subdirectories
    #[arg(required = true)]
    paths: Vec<PathBuf>,
    /// One JSON object for each group and line
    #[arg(long)]
    json: bool,
    /// Largest share of differing picture details, from 0 to 0.5
    #[arg(long, default_value_t = CompareOptions::default().tolerance)]
    tolerance: f32,
    /// Also find clips cut out of longer videos, which takes several times longer
    #[arg(long)]
    clips: bool,
    /// Share of the pictures of a clip that the longer video has to have, from 0 to 1
    #[arg(long, requires = "clips", default_value_t = ClipOptions::default().min_match)]
    clip_match: f32,
    /// Compare black bars as well instead of leaving them out
    #[arg(long)]
    keep_bars: bool,
    /// Also find videos mirrored left to right
    #[arg(long)]
    mirrored: bool,
    /// Look at fewer and shorter stretches of each video, for less than half of the time
    #[arg(long)]
    quick: bool,
    #[command(flatten)]
    threads: ThreadArgs,
}

pub(crate) fn run(args: &Args) -> Result<ExitCode, Box<dyn Error>> {
    let watch = Watch::start();
    let mut files = Vec::new();
    for path in &args.paths {
        collect(path, &mut files)?;
    }
    files.sort();
    files.dedup();
    let threads = args.threads.get();
    let options = SignatureOptions {
        clips: args.clips,
        ignore_bars: !args.keep_bars,
        threads: threads.clone(),
        ..if args.quick {
            SignatureOptions::quick()
        } else {
            SignatureOptions::default()
        }
    };
    let (files, signatures): (Vec<_>, Vec<_>) = sign_all(&files, &options, &watch).into_iter().unzip();
    watch.control.check()?;
    let compare = CompareOptions {
        tolerance: args.tolerance,
        clips: args.clips.then(|| ClipOptions {
            min_match: args.clip_match,
            ..ClipOptions::default()
        }),
        mirrored: args.mirrored,
        ..CompareOptions::default()
    };
    let groups = find_similar(
        &signatures,
        &compare,
        &threads,
        &watch.control.part(1.0 - SIGNING_SHARE),
    )?;
    let _quiet = watch.pause();
    let mut out = io::stdout().lock();
    for group in &groups {
        if args.json {
            writeln!(out, "{}", to_json(group, &files, &signatures))?;
        } else {
            write_text(&mut out, group, &files, &signatures)?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Adds the file, or all videos below the directory.
fn collect(path: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    if !path.is_dir() {
        files.push(path.to_owned());
        return Ok(());
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            collect(&path, files)?;
        } else if kind.is_file() && MappedFile::open(&path).is_ok_and(|data| ContainerFormat::detect(&data).is_some()) {
            files.push(path);
        }
    }
    Ok(())
}

#[expect(clippy::print_stderr, reason = "files that cannot be read are reported here")]
fn sign_all(files: &[PathBuf], options: &SignatureOptions, watch: &Watch) -> Vec<(PathBuf, Signature)> {
    let control = watch.control.part(SIGNING_SHARE);
    let meter = control.stage(Stage::Files, Unit::Files, files.len() as u64, 0.0);
    let signed = Mutex::new(Vec::new());
    options.threads.run(files.iter().enumerate(), |(index, path)| {
        if control.is_cancelled() {
            return;
        }
        let options = SignatureOptions {
            control: control.item(1.0 / files.len() as f64),
            ..options.clone()
        };
        match Signature::from_path(path, &options) {
            Ok(signature) => {
                let mut signed = signed.lock().unwrap_or_else(PoisonError::into_inner);
                signed.push((index, path.clone(), signature));
            }
            Err(widoe::Error::Cancelled) => return,
            Err(error) => {
                let _quiet = watch.pause();
                eprintln!("warning: {}: {}", path.display(), with_causes(&error));
            }
        }
        meter.add(1);
    });
    let mut signed = signed.into_inner().unwrap_or_else(PoisonError::into_inner);
    signed.sort_by_key(|(index, ..)| *index);
    signed
        .into_iter()
        .map(|(_, path, signature)| (path, signature))
        .collect()
}

fn describe(path: Option<&PathBuf>, signature: Option<&Signature>) -> Value {
    json!({
        "path": path,
        "duration": signature.map(|signature| signature.duration.as_secs_f64()),
        "width": signature.map(|signature| signature.width),
        "height": signature.map(|signature| signature.height),
    })
}

const fn relation_name(found: &Match) -> (&'static str, Option<f64>) {
    match found.relation {
        Relation::Same => ("same", None),
        Relation::ClipOf { start } => ("clip of the reference", Some(start.as_secs_f64())),
        Relation::Contains { start } => ("contains the reference", Some(start.as_secs_f64())),
    }
}

fn to_json(group: &Group, files: &[PathBuf], signatures: &[Signature]) -> Value {
    let members = group.members.iter().map(|member| {
        let mut description = describe(files.get(member.index), signatures.get(member.index));
        let (relation, start) = relation_name(&member.found);
        description["relation"] = json!(relation);
        description["start"] = json!(start);
        description["similarity"] = json!(member.found.similarity);
        description["mirrored"] = json!(member.found.mirrored);
        description
    });
    json!({
        "reference": describe(files.get(group.reference), signatures.get(group.reference)),
        "members": members.collect::<Vec<_>>(),
    })
}

fn write_text(out: &mut impl Write, group: &Group, files: &[PathBuf], signatures: &[Signature]) -> io::Result<()> {
    let line = |index: usize| {
        let path = files
            .get(index)
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        let details = signatures.get(index).map(|signature| {
            let Signature {
                width,
                height,
                duration,
                ..
            } = signature;
            format!("{width}x{height}, {:.1} s", duration.as_secs_f64())
        });
        format!("{path} ({})", details.unwrap_or_default())
    };
    writeln!(out, "{}", line(group.reference))?;
    for member in &group.members {
        let (relation, start) = relation_name(&member.found);
        let start = start.map(|start| format!(" from {start:.1} s")).unwrap_or_default();
        let mirrored = if member.found.mirrored { ", mirrored" } else { "" };
        let percent = member.found.similarity * 100.0;
        writeln!(
            out,
            "  {}: {relation}{start}, {percent:.0}%{mirrored}",
            line(member.index)
        )?;
    }
    writeln!(out)
}
