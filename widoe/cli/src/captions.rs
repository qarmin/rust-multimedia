use std::{error::Error, path::PathBuf, process::ExitCode};

use widoe::{
    MappedFile,
    captions::{CaptionChannel, CaptionOptions, captions},
};

use crate::{shared::ReplaceArgs, subtitles::write_subtitles, watch::Watch};

/// Writes the closed captions (CEA-608) in the pictures of the first video track as subtitles
#[derive(clap::Args)]
pub(crate) struct Args {
    input: PathBuf,
    /// File for the subtitles, SRT unless it ends with .vtt; by default they are printed
    #[arg(short, long)]
    output: Option<PathBuf>,
    /// Which captions, `1` are those in the language of the program and `3` often have another one
    #[arg(long, value_enum, default_value = "1")]
    channel: Channel,
    #[command(flatten)]
    replace: ReplaceArgs,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum Channel {
    #[value(name = "1")]
    First,
    #[value(name = "2")]
    Second,
    #[value(name = "3")]
    Third,
    #[value(name = "4")]
    Fourth,
}

impl From<Channel> for CaptionChannel {
    fn from(channel: Channel) -> Self {
        match channel {
            Channel::First => Self::First,
            Channel::Second => Self::Second,
            Channel::Third => Self::Third,
            Channel::Fourth => Self::Fourth,
        }
    }
}

pub(crate) fn run(args: &Args) -> Result<ExitCode, Box<dyn Error>> {
    let watch = Watch::start();
    let file = MappedFile::open(&args.input)?;
    let options = CaptionOptions {
        channel: args.channel.into(),
        control: watch.control.clone(),
        ..CaptionOptions::default()
    };
    let found = captions(&file, &options)?;
    let _quiet = watch.pause();
    if found.is_empty() {
        return Err(format!("no captions in {}", args.input.display()).into());
    }
    write_subtitles(&found, args.output.as_deref(), args.replace.existing())?;
    Ok(ExitCode::SUCCESS)
}
