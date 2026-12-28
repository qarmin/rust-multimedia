use std::{
    error::Error,
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
};

use serde_json::{Value, json};
use widoe::{
    MappedFile,
    quality::{Pairing, Qualities, Quality, QualityOptions, QualityReport, compare_videos},
};

use crate::{shared::ThreadArgs, watch::Watch};

/// Tells by PSNR and SSIM how far a video is from its original, picture by picture
#[derive(clap::Args)]
pub(crate) struct Args {
    original: PathBuf,
    other: PathBuf,
    /// Compare pictures with the same number, not those shown at the same time
    #[arg(long)]
    by_order: bool,
    /// Bring the pictures of the other video to the size of the original first
    #[arg(long)]
    scale: bool,
    /// Also the values of every single picture
    #[arg(long)]
    pictures: bool,
    #[arg(long)]
    json: bool,
    #[command(flatten)]
    threads: ThreadArgs,
}

pub(crate) fn run(args: &Args) -> Result<ExitCode, Box<dyn Error>> {
    let watch = Watch::start();
    let (original, other) = (MappedFile::open(&args.original)?, MappedFile::open(&args.other)?);
    let options = QualityOptions {
        pairing: if args.by_order { Pairing::Order } else { Pairing::Time },
        evens_sizes: args.scale,
        threads: args.threads.get(),
        control: watch.control.clone(),
        ..QualityOptions::default()
    };
    let mut pictures = Vec::new();
    let report = compare_videos(&original, &other, &options, |time, qualities| {
        if args.pictures {
            pictures.push((time, *qualities));
        }
    })?;
    if report.pictures == 0 {
        return Err("no pictures could be compared".into());
    }
    let _quiet = watch.pause();
    let mut out = io::stdout().lock();
    if args.json {
        writeln!(out, "{}", to_json(&report, &pictures))?;
        return Ok(ExitCode::SUCCESS);
    }
    for (time, qualities) in &pictures {
        writeln!(out, "{time:.3} s: {}", describe(qualities))?;
    }
    writeln!(out, "all: {}", describe(&report.quality))?;
    if let Some((time, qualities)) = &report.worst {
        writeln!(out, "worst picture at {time:.3} s: {}", describe(qualities))?;
    }
    writeln!(
        out,
        "{} pictures compared, {} only in the original, {} only in the other",
        report.pictures, report.only_in_first, report.only_in_second
    )?;
    if report.skipped_packets > 0 {
        writeln!(out, "{} packets could not be decoded", report.skipped_packets)?;
    }
    Ok(ExitCode::SUCCESS)
}

/// The values of all samples and in brackets those of the planes.
fn describe(qualities: &Qualities) -> String {
    let Some(all) = qualities.all else {
        return "nothing to compare".to_owned();
    };
    let planes: Vec<Quality> = qualities.planes.into_iter().flatten().collect();
    let list = |text: fn(&Quality) -> String| planes.iter().map(text).collect::<Vec<_>>().join(", ");
    format!(
        "PSNR {} dB ({}), SSIM {} ({})",
        decibels(&all),
        list(decibels),
        similarity(&all),
        list(similarity)
    )
}

fn decibels(quality: &Quality) -> String {
    format!("{:.2}", quality.psnr)
}

fn similarity(quality: &Quality) -> String {
    format!("{:.5}", quality.ssim)
}

/// JSON has no infinity, so the PSNR of equal samples is `null`.
fn quality_to_json(quality: Quality) -> Value {
    json!({ "psnr": quality.psnr, "ssim": quality.ssim })
}

fn qualities_to_json(qualities: &Qualities) -> Value {
    json!({
        "all": qualities.all.map(quality_to_json),
        "planes": qualities.planes.map(|plane| plane.map(quality_to_json)),
    })
}

fn picture_to_json((time, qualities): &(f64, Qualities)) -> Value {
    json!({ "time": time, "quality": qualities_to_json(qualities) })
}

fn to_json(report: &QualityReport, pictures: &[(f64, Qualities)]) -> Value {
    let mut value = json!({
        "pictures": report.pictures,
        "only_in_original": report.only_in_first,
        "only_in_other": report.only_in_second,
        "skipped_packets": report.skipped_packets,
        "quality": qualities_to_json(&report.quality),
        "worst": report.worst.as_ref().map(picture_to_json),
    });
    if let Some(fields) = value.as_object_mut().filter(|_| !pictures.is_empty()) {
        fields.insert("each".to_owned(), pictures.iter().map(picture_to_json).collect());
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_in_a_line() {
        let quality = |psnr| Some(Quality { psnr, ssim: 0.5 });
        let qualities = Qualities {
            planes: [quality(30.126), quality(f64::INFINITY), None],
            all: quality(31.0),
        };
        assert_eq!(
            describe(&qualities),
            "PSNR 31.00 dB (30.13, inf), SSIM 0.50000 (0.50000, 0.50000)"
        );
        assert!(qualities_to_json(&qualities)["planes"][1]["psnr"].is_null());
    }
}
