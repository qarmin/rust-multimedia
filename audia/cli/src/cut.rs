use std::{
    error::Error,
    io::{self, Write},
    path::PathBuf,
    time::Duration,
};

use audia::cut::{Cut, CutOptions, cut_file};
use serde_json::json;

use crate::{
    files::{is_same_file, parse_seconds, replace},
    status::Status,
    stop,
};

/// Packets are copied and never encoded again. Where the format allows it the part begins and ends at the exact sample, otherwise it is a little longer; what was written is printed.
#[derive(clap::Args)]
pub(crate) struct Args {
    file: PathBuf,
    /// Where to write, in the format of the original
    #[arg(long, short)]
    output: PathBuf,
    /// Seconds to leave out at the start
    #[arg(long, value_parser = parse_seconds)]
    start: Option<Duration>,
    /// Second at which the part ends, by default the end of the sound
    #[arg(long, value_parser = parse_seconds)]
    end: Option<Duration>,
    /// Length of the part in seconds
    #[arg(long, value_parser = parse_seconds, conflicts_with = "end")]
    duration: Option<Duration>,
    /// Track to copy, the first one by default
    #[arg(long)]
    track: Option<u32>,
    /// Replace an existing file, but never the original
    #[arg(long)]
    force: bool,
    /// Print one JSON object
    #[arg(long)]
    json: bool,
}

pub(crate) fn run(args: &Args) -> Result<Status, Box<dyn Error>> {
    let start = args.start.unwrap_or_default();
    let end = args
        .duration
        .map(|duration| start.saturating_add(duration))
        .or(args.end);
    let options = CutOptions {
        control: stop::control(),
        start,
        end,
        track: args.track,
    };
    if is_same_file(&args.file, &args.output) {
        return Err("the output would overwrite the input".into());
    }
    let cut = if args.force {
        replace(&args.output, |target| cut_file(&args.file, target, &options), |_| true)?
    } else {
        cut_file(&args.file, &args.output, &options)?
    };
    show(args, &cut)?;
    Ok(Status::Good)
}

fn show(args: &Args, cut: &Cut) -> io::Result<()> {
    let mut out = io::stdout().lock();
    let (start, end) = (cut.start_time().as_secs_f64(), cut.end_time().as_secs_f64());
    if args.json {
        let shown = json!({
            "path": args.file,
            "output": args.output,
            "sample_rate": cut.sample_rate,
            "wanted_start_sample": cut.wanted_start,
            "wanted_end_sample": cut.wanted_end,
            "start_sample": cut.start,
            "end_sample": cut.end,
            "start": start,
            "end": end,
            "unsettled_samples": cut.unsettled,
            "packets": cut.packets,
            "is_exact": cut.is_exact(),
        });
        return writeln!(out, "{shown}");
    }
    writeln!(
        out,
        "{}: {start:.6} s to {end:.6} s, {} samples, written to {}",
        args.file.display(),
        cut.end - cut.start,
        args.output.display()
    )?;
    let (before, behind) = (
        cut.wanted_start.saturating_sub(cut.start),
        cut.end.saturating_sub(cut.wanted_end),
    );
    if before > 0 || behind > 0 {
        writeln!(
            out,
            "  the format cannot be cut everywhere: {before} samples more at the start, {behind} at the end"
        )?;
    }
    if cut.unsettled > 0 {
        writeln!(
            out,
            "  the first {} samples may differ from the original, because they depend on sound that was left out",
            cut.unsettled
        )?;
    }
    Ok(())
}
