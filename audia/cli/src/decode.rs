use std::{
    borrow::Cow,
    error::Error,
    ffi::OsString,
    fs::{self, File},
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use audia::{
    AudioReader, FileSource, Problems, ReaderOptions, StreamSource,
    containers::wav::WavWriter,
    samples::{AudioSpec, MixDown, Sample},
};

use crate::{
    files::{is_same_file, parse_seconds},
    status::{self, Status},
    stop,
};

/// Stands for standard input or output in the place of a file.
const STANDARD_STREAM: &str = "-";

#[derive(clap::Args)]
pub(crate) struct Args {
    /// `-` for standard input, which can be WAV, AU, FLAC, MPEG audio, AAC in ADTS, AC-3, Ogg, Matroska, MPEG-TS, FLV or MP4 whose description stands in front of its sound
    file: PathBuf,
    /// Where to write, `-` for standard output (only with `--raw`)
    #[arg(long, short)]
    output: PathBuf,
    /// Type of the samples; `native` keeps exactly what the codec holds
    #[arg(long, value_enum, default_value_t)]
    format: Format,
    /// Only interleaved little endian samples, without a WAV header
    #[arg(long)]
    raw: bool,
    /// Overwrite an existing file
    #[arg(long)]
    force: bool,
    /// Track to decode, the first one by default
    #[arg(long)]
    track: Option<u32>,
    /// Seconds to skip at the start
    #[arg(long, value_parser = parse_seconds)]
    start: Option<Duration>,
    /// Seconds to decode
    #[arg(long, value_parser = parse_seconds)]
    duration: Option<Duration>,
    /// Stop at the first damage instead of writing silence in its place
    #[arg(long)]
    strict: bool,
    /// Keep the silence that the encoder added at both ends
    #[arg(long)]
    keep_delay: bool,
    /// Make fewer channels, without the one of low frequencies; `native` samples then become `f32`
    #[arg(long, value_enum)]
    mix: Option<Mix>,
    /// Samples per second of the output; `native` samples then become `f32`
    #[arg(long, value_name = "HZ")]
    rate: Option<u32>,
    /// Let the sound go on through short gaps instead of writing silence; `native` samples then become `f32`
    #[arg(long, conflicts_with = "strict")]
    conceal: bool,
    /// Leave out the gains with which films ask for a smaller range of levels
    #[arg(long)]
    full_range: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
enum Mix {
    Stereo,
    Mono,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
enum Format {
    #[default]
    Native,
    S16,
    S32,
    F32,
}

pub(crate) fn run(args: &Args) -> Result<Status, Box<dyn Error>> {
    let options = ReaderOptions {
        track: args.track,
        strict: args.strict,
        keep_delay: args.keep_delay,
        control: stop::control(),
        mix: args.mix.map(|mix| match mix {
            Mix::Stereo => MixDown::Stereo,
            Mix::Mono => MixDown::Mono,
        }),
        sample_rate: args.rate,
        conceal: args.conceal,
        full_range: args.full_range,
    };
    let mut reader = if args.file == Path::new(STANDARD_STREAM) {
        AudioReader::new(StreamSource::new(io::stdin()), &options)?
    } else {
        AudioReader::new(FileSource::open(&args.file)?, &options)?
    };
    if let Some(start) = args.start {
        reader.seek_to_time(start)?;
    }
    let place = Place::new(args)?;
    let mut output = Output::open(args, place.path())?;
    let left = args.duration.map_or(usize::MAX, |duration| {
        let samples = duration.as_secs_f64() * f64::from(reader.block_spec().sample_rate);
        samples.round() as usize
    });
    let copied = match args.format {
        Format::Native if args.mix.is_none() && args.rate.is_none() && !args.conceal => {
            copy_native(reader, &mut output, left)
        }
        Format::S16 => copy_as(reader.into_samples::<i16>(), &mut output, left),
        Format::S32 => copy_as(reader.into_samples::<i32>(), &mut output, left),
        Format::F32 | Format::Native => copy_as(reader, &mut output, left),
    };
    let problems = place.settle(copied.and_then(|problems| output.finish().map(|()| problems)))?;
    for problem in problems.listed() {
        status::warn(problem);
    }
    Ok(if problems.has_damage() {
        Status::Damaged
    } else {
        Status::Good
    })
}

/// Where the new file is written.
enum Place<'a> {
    /// Standard output or a device, of which nothing can be removed.
    Stream(&'a Path),
    New(&'a Path),
    /// An older file stays until the new one is complete.
    Instead {
        temporary: PathBuf,
        target: PathBuf,
    },
}

impl<'a> Place<'a> {
    fn new(args: &'a Args) -> Result<Self, Box<dyn Error>> {
        let target = args.output.as_path();
        if target == Path::new(STANDARD_STREAM) {
            return Ok(Self::Stream(target));
        }
        if !args.force || !target.exists() {
            return Ok(Self::New(target));
        }
        if is_same_file(&args.file, target) {
            return Err("the output would overwrite the input".into());
        }
        if !target.is_file() {
            return Ok(Self::Stream(target));
        }
        // The file itself is replaced, not a link to it.
        let target = target.canonicalize()?;
        let mut name = target.file_name().map(OsString::from).unwrap_or_default();
        name.push(format!(".{}.tmp", std::process::id()));
        Ok(Self::Instead {
            temporary: target.with_file_name(name),
            target,
        })
    }

    fn path(&self) -> &Path {
        match self {
            Self::Stream(path) | Self::New(path) => path,
            Self::Instead { temporary, .. } => temporary,
        }
    }

    /// Keeps the new file only when it is complete.
    fn settle<T>(&self, mut result: Result<T, Box<dyn Error>>) -> Result<T, Box<dyn Error>> {
        if let Self::Instead { temporary, target } = self
            && result.is_ok()
            && let Err(error) = fs::rename(temporary, target)
        {
            result = Err(format!("cannot replace {target:?}: {error}").into());
        }
        if result.is_err() && !matches!(self, Self::Stream(_)) {
            // The first error matters more.
            drop(fs::remove_file(self.path()));
        }
        result
    }
}

enum Output {
    Raw(Box<dyn Write>),
    /// The header needs to know the sound, so the writer waits for the first block.
    NewWav(Option<BufWriter<File>>),
    Wav(WavWriter<BufWriter<File>>),
}

impl Output {
    fn open(args: &Args, path: &Path) -> Result<Self, Box<dyn Error>> {
        if args.output == Path::new(STANDARD_STREAM) {
            if !args.raw {
                return Err("standard output takes only raw samples, add --raw".into());
            }
            return Ok(Self::Raw(Box::new(BufWriter::new(io::stdout().lock()))));
        }
        let file = if args.force {
            File::create(path)
        } else {
            File::create_new(path)
        };
        let file = file.map_err(|error| format!("cannot create {:?}: {error}", args.output))?;
        let file = BufWriter::new(file);
        Ok(if args.raw {
            Self::Raw(Box::new(file))
        } else {
            Self::NewWav(Some(file))
        })
    }

    /// Writes the header of a WAV file unless it is there.
    fn start(&mut self, spec: AudioSpec, samples: Option<u64>) -> audia::Result<()> {
        if let Self::NewWav(file) = self
            && let Some(file) = file.take()
        {
            *self = Self::Wav(WavWriter::with_length(file, spec, samples)?);
        }
        Ok(())
    }

    fn finish(self) -> Result<(), Box<dyn Error>> {
        match self {
            Self::Raw(mut out) => out.flush()?,
            Self::Wav(writer) => writer.finish().map(drop)?,
            Self::NewWav(_) => {}
        }
        Ok(())
    }
}

fn copy_native(mut reader: AudioReader<'_>, output: &mut Output, mut left: usize) -> Result<Problems, Box<dyn Error>> {
    let len = reader.track().samples;
    let mut bytes = Vec::new();
    while left > 0
        && let Some(block) = reader.next_native()?
    {
        // After a seek the sound may be another one than that of the start.
        output.start(block.samples.spec(), len)?;
        let mut samples = Cow::Borrowed(block.samples);
        if left < samples.len() {
            let unwanted = samples.len() - left;
            samples.to_mut().trim(0, unwanted);
        }
        left -= samples.len();
        match output {
            Output::Wav(writer) => writer.write_native(&samples)?,
            Output::Raw(out) => {
                bytes.clear();
                samples.write_bytes(&mut bytes);
                out.write_all(&bytes)?;
            }
            Output::NewWav(_) => {}
        }
    }
    output.start(reader.track().spec(), len)?;
    Ok(reader.problems().clone())
}

fn copy_as<S: Sample>(
    mut reader: AudioReader<'_, S>,
    output: &mut Output,
    mut left: usize,
) -> Result<Problems, Box<dyn Error>> {
    let spec = AudioSpec {
        format: S::FORMAT,
        ..reader.block_spec()
    };
    let old_rate = u64::from(reader.track().sample_rate);
    let len = reader
        .track()
        .samples
        .map(|samples| samples.saturating_mul(u64::from(spec.sample_rate)).div_ceil(old_rate));
    let mut bytes = Vec::new();
    while left > 0
        && let Some(block) = reader.next_block()?
    {
        let spec = AudioSpec {
            format: S::FORMAT,
            ..block.spec
        };
        output.start(spec, len)?;
        let channels = usize::from(block.spec.channels.count());
        let wanted = left.saturating_mul(channels);
        let samples = block.samples.get(..wanted).unwrap_or(block.samples);
        left -= samples.len() / channels;
        match output {
            Output::Wav(writer) => {
                writer.check_spec(spec)?;
                writer.write_samples(samples)?;
            }
            Output::Raw(out) => {
                bytes.clear();
                for sample in samples {
                    sample.write_le_bytes(&mut bytes);
                }
                out.write_all(&bytes)?;
            }
            Output::NewWav(_) => {}
        }
    }
    output.start(spec, len)?;
    Ok(reader.problems().clone())
}
