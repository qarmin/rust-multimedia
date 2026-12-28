use std::{
    error::Error,
    io::{self, Write},
    ops::Deref,
    path::PathBuf,
    process::ExitCode,
    time::Duration,
};

use serde_json::json;
use vidia::{
    MappedFile,
    edit::{JoinOptions, join},
};

use crate::{shared::ReplaceArgs, watch::Watch};

const READ_SHARE: f64 = 0.3;

/// Puts files with the same tracks and settings behind one another without encoding anything again
#[derive(clap::Args)]
pub(crate) struct Args {
    #[arg(required = true)]
    inputs: Vec<PathBuf>,
    #[arg(short, long)]
    output: PathBuf,
    #[command(flatten)]
    replace: ReplaceArgs,
    #[arg(long)]
    json: bool,
}

pub(crate) fn run(args: &Args) -> Result<ExitCode, Box<dyn Error>> {
    let watch = Watch::start();
    let files = args.inputs.iter().map(MappedFile::open);
    let files = files.collect::<Result<Vec<_>, _>>()?;
    let files: Vec<&[u8]> = files.iter().map(Deref::deref).collect();
    let options = JoinOptions {
        control: watch.control.part(READ_SHARE),
        ..JoinOptions::default()
    };
    let joined = join(&files, &options)?;
    joined.save(
        &args.output,
        args.replace.existing(),
        &watch.control.part(1.0 - READ_SHARE),
    )?;
    let _quiet = watch.pause();
    let mut out = io::stdout().lock();
    let starts = joined.starts();
    if args.json {
        let starts: Vec<_> = starts.iter().map(Duration::as_secs_f64).collect();
        let duration = joined.duration().as_secs_f64();
        writeln!(
            out,
            "{}",
            json!({ "output": args.output, "starts": starts, "duration": duration })
        )?;
    } else {
        for (start, input) in starts.iter().zip(&args.inputs) {
            writeln!(out, "{:.3} s: {}", start.as_secs_f64(), input.display())?;
        }
    }
    Ok(ExitCode::SUCCESS)
}
