use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};

use clap::{Args, ValueEnum};
use imagia::{Decode, Description, Error, FillMode, Format, RepairOptions};

use crate::error::{CliError, Result};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum FillArg {
    Zeros,
    Gray,
    PreviousRow,
    Transparent,
}

impl From<FillArg> for FillMode {
    fn from(fill: FillArg) -> Self {
        match fill {
            FillArg::Zeros => Self::Zeros,
            FillArg::Gray => Self::Gray,
            FillArg::PreviousRow => Self::PreviousRow,
            FillArg::Transparent => Self::Transparent,
        }
    }
}

#[derive(Debug, Clone, Args)]
pub struct RepairArgs {
    pub input: PathBuf,
    pub output: PathBuf,
    /// What replaces the rows that could not be read
    #[arg(long, value_enum, default_value = "gray")]
    fill: FillArg,
    /// Format of the input when its start is destroyed (extension such as png, tga, qoi); without it the extension of the input is taken when nothing in the file tells the format
    #[arg(long)]
    format: Option<String>,
    /// Healthy picture of the same camera and settings, for a JPEG file whose start is lost; may be given several times
    #[arg(long)]
    reference: Vec<PathBuf>,
}

fn read(path: &Path) -> Result<Vec<u8>> {
    std::fs::read(path).map_err(|source| CliError::Read {
        path: path.to_path_buf(),
        source,
    })
}

pub fn run(args: &RepairArgs) -> Result<()> {
    let bytes = read(&args.input)?;
    let references = args
        .reference
        .iter()
        .map(|path| read(path))
        .collect::<Result<Vec<_>>>()?;
    let references: Vec<&[u8]> = references.iter().map(Vec::as_slice).collect();
    let options = RepairOptions {
        fill: args.fill.into(),
        references: &references,
    };
    let mut decode = Decode::new(&bytes);
    if let Some(ext) = &args.format {
        let format = Format::from_extension(ext).ok_or_else(|| CliError::UnknownExtension { ext: ext.clone() })?;
        decode = decode.format(format);
    }
    let extension = args.input.extension().and_then(OsStr::to_str);
    let fixed = match (
        decode.clone().repair_with(&options),
        extension.and_then(Format::from_extension),
    ) {
        (Err(Error::UnknownFormat), Some(expected)) => decode.format(expected).repair_with(&options),
        (repaired, _) => repaired,
    }
    .map_err(CliError::Decode)?;
    std::fs::write(&args.output, &fixed.bytes).map_err(|source| CliError::Write {
        path: args.output.clone(),
        source,
    })?;
    let recovered = fixed.extent.map_or_else(
        || "unknown share".to_owned(),
        |e| format!("{:.0} % of the rows", e.fraction() * 100.0),
    );
    eprintln!(
        "{}: {:?}, {recovered}, {}",
        args.input.display(),
        fixed.verdict,
        if fixed.lossless {
            "lossless rewrite"
        } else {
            "lossy rewrite"
        }
    );
    match fixed.description {
        Description::Stored => {}
        Description::Guessed => {
            eprintln!("the size and the form of the picture are guessed, the file no longer has them");
        }
        Description::Reference => {
            eprintln!("size and tables come from the reference, brightness and colours are a guess");
        }
    }
    Ok(())
}
