use std::{
    error::Error,
    io::{self, BufWriter, Write},
    path::PathBuf,
    process::ExitCode,
    time::Duration,
};

use md5::{Digest, Md5};
use widoe::{
    Cancel, ContainerFormat, Existing, Limits, MappedFile, NewFile, Stage, Unit, VideoPackets, VideoReader,
    codecs::{self, VideoDecoder},
    containers,
    media::{Chroma, Frame, TimeBase, Track},
};

use crate::{pictures, shared::parse_time, watch::Watch};

const JPEG_QUALITY: u8 = 90;

#[derive(clap::Args)]
pub(crate) struct Args {
    file: PathBuf,
    /// Write all frames as a Y4M file instead of printing digests
    #[arg(long, conflicts_with = "png")]
    y4m: Option<PathBuf>,
    /// Write one frame as a picture (PNG, JPEG or PPM by its extension), turned upright, the one shown at `--at`
    #[arg(long)]
    png: Option<PathBuf>,
    /// Time of the frame, as in 90 or 1:30, written with `--png`
    #[arg(long, default_value = "0", value_parser = parse_time, requires = "png")]
    at: Duration,
    /// Decoding threads, for codecs that can use them; errors may then name a later packet
    #[arg(long, default_value_t = 1)]
    threads: usize,
    /// Decode with the graphics card where it can, and without it where not; a name picks the device or the interface, see
    /// `hardware`
    #[cfg(feature = "hardware")]
    #[arg(long, value_name = "NAME", num_args = 0..=1, require_equals = true, conflicts_with = "png")]
    hardware: Option<Option<String>>,
    /// Fail where the graphics card refuses instead of going on without it
    #[cfg(feature = "hardware")]
    #[arg(long, requires = "hardware")]
    only_hardware: bool,
    /// Replace the output if it exists
    #[arg(long)]
    force: bool,
}

/// Size, layout and depth.
type Shape = (u32, u32, Chroma, u8);

enum Output {
    Digests(BufWriter<io::StdoutLock<'static>>),
    Y4m {
        file: Box<NewFile>,
        /// Of the frames the last header is about.
        shape: Option<Shape>,
        fps: f64,
    },
}

impl Output {
    fn write(&mut self, frame: &Frame, base: TimeBase) -> io::Result<()> {
        match self {
            Self::Digests(out) => {
                let digest = u128::from_be_bytes(Md5::digest(frame.to_bytes()).into());
                let seconds = frame.pts.map_or(f64::NAN, |pts| base.seconds(pts));
                writeln!(out, "{seconds:.6}\t{}x{}\t{digest:032x}", frame.width, frame.height)
            }
            Self::Y4m { file, shape, fps } => {
                // the format has no way to change midway, another header at least keeps the frames readable
                let own = (frame.width, frame.height, frame.chroma, frame.bit_depth);
                if shape.replace(own) != Some(own) {
                    write_y4m_header(file, frame, *fps)?;
                }
                writeln!(file, "FRAME")?;
                file.write_all(&frame.to_bytes())
            }
        }
    }
}

pub(crate) fn run(args: &Args) -> Result<ExitCode, Box<dyn Error>> {
    let watch = Watch::start();
    let cancel = watch.control.flag();
    let data = MappedFile::open(&args.file)?;
    let existing = if args.force { Existing::Replace } else { Existing::Keep };
    if let Some(png) = &args.png {
        let mut reader = VideoReader::open(&data, Limits::default(), cancel)?;
        reader.set_threads(args.threads);
        let image = reader.thumbnail(args.at.as_secs_f64(), u32::MAX, u32::MAX)?;
        pictures::write(png, &image.ok_or("no frame was decoded")?, JPEG_QUALITY, existing)?;
        return Ok(ExitCode::SUCCESS);
    }
    let format = ContainerFormat::detect(&data).ok_or(widoe::Error::UnknownFormat)?;
    let demuxer = containers::open(&data, Limits::default(), cancel)?;
    let tracks = &demuxer.info().tracks;
    let track = tracks.iter().find(|track| track.video().is_some()).cloned();
    let track = track.ok_or("the file has no video track")?;
    let mut packets = VideoPackets::new(demuxer, &track, format, cancel);
    let mut opened = Opened::new(args, &track, watch.control.flag())?;
    let decoder = opened.decoder();
    decoder.set_threads(args.threads);
    let meter = watch
        .control
        .stage(Stage::Decoding, Unit::Bytes, data.len() as u64, 1.0);

    let mut output = match &args.y4m {
        Some(path) => Output::Y4m {
            file: Box::new(NewFile::create(path, existing)?),
            shape: None,
            fps: track.frame_rate().unwrap_or(25.0),
        },
        None => Output::Digests(BufWriter::new(io::stdout().lock())),
    };
    let mut failures = 0_u64;
    loop {
        meter.check()?;
        let packet = match packets.next_packet() {
            Ok(packet) => packet,
            Err(error) => {
                failures += 1;
                warn(&watch, &error);
                continue;
            }
        };
        let result = match &packet {
            Some(packet) => decoder.send(packet),
            None => decoder.flush(),
        };
        if let Err(error) = result {
            meter.check()?;
            #[cfg(feature = "hardware")]
            if args.only_hardware && matches!(error, widoe::Error::Unsupported(_)) {
                return Err(error.into());
            }
            failures += 1;
            warn(&watch, &error);
            while let Some(error) = decoder.next_error() {
                failures += 1;
                warn(&watch, &error);
            }
        }
        if let Some(packet) = &packet {
            meter.reach(packet.offset);
        }
        while let Some(frame) = decoder.receive() {
            output.write(&frame, track.time_base)?;
        }
        if packet.is_none() {
            break;
        }
    }
    if let Output::Y4m { file, .. } = output {
        file.commit()?;
    }
    #[cfg(feature = "hardware")]
    opened.tell_who_decoded(&watch);
    Ok(if failures == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

#[expect(
    clippy::print_stderr,
    reason = "decoding goes on after an error, which is reported here"
)]
fn warn(watch: &Watch, error: &widoe::Error) {
    let _quiet = watch.pause();
    eprintln!("warning: {error}");
}

enum Opened {
    Software(Box<dyn VideoDecoder + Send>),
    #[cfg(feature = "hardware")]
    Hardware(Box<codecs::hardware::HardwareDecoder>),
}

impl Opened {
    #[cfg_attr(not(feature = "hardware"), expect(unused_variables, reason = "nothing to choose"))]
    fn new(args: &Args, track: &Track, cancel: &Cancel) -> widoe::Result<Self> {
        let limits = Limits::default();
        #[cfg(feature = "hardware")]
        if let Some(name) = &args.hardware {
            let choice = hardware_choice(name.as_deref(), args.only_hardware);
            let decoder = codecs::hardware::open(track, limits, cancel, &choice)?;
            return Ok(Self::Hardware(Box::new(decoder)));
        }
        codecs::open(track, limits, cancel).map(Self::Software)
    }

    fn decoder(&mut self) -> &mut dyn VideoDecoder {
        match self {
            Self::Software(decoder) => &mut **decoder,
            #[cfg(feature = "hardware")]
            Self::Hardware(decoder) => &mut **decoder,
        }
    }

    /// The graphics card may refuse at any time, so this is known at the end.
    #[cfg(feature = "hardware")]
    #[expect(clippy::print_stderr, reason = "the frames go to stdout")]
    fn tell_who_decoded(&self, watch: &Watch) {
        if let Self::Hardware(decoder) = self {
            let _quiet = watch.pause();
            match (decoder.backend(), decoder.refusal()) {
                (Some(backend), _) => {
                    for reason in decoder.passed_over() {
                        eprintln!("not used: {reason}");
                    }
                    eprintln!("decoded with {backend}");
                }
                (None, Some(reason)) => eprintln!("decoded without the graphics card: {reason}"),
                (None, None) => {}
            }
        }
    }
}

/// What `--hardware` with an optional name and `--only-hardware` ask for.
#[cfg(feature = "hardware")]
pub(crate) fn hardware_choice(name: Option<&str>, without_software: bool) -> codecs::hardware::Choice {
    codecs::hardware::Choice {
        without_software,
        ..name.map(codecs::hardware::Choice::of_name).unwrap_or_default()
    }
}

fn write_y4m_header(file: &mut impl Write, frame: &Frame, fps: f64) -> io::Result<()> {
    const RATE_SCALE: f64 = 1000.0;
    let layout = match frame.chroma {
        Chroma::Monochrome => "mono",
        Chroma::Yuv420 => "420",
        Chroma::Yuv422 => "422",
        Chroma::Yuv440 => "440",
        Chroma::Yuv444 => "444",
        Chroma::Yuv411 => "411",
        Chroma::Yuv410 => "410",
    };
    let depth = match (frame.bit_depth, frame.chroma) {
        (8, _) => String::new(),
        (depth, Chroma::Monochrome) => depth.to_string(),
        (depth, _) => format!("p{depth}"),
    };
    let (width, height) = (frame.width, frame.height);
    let rate = (fps * RATE_SCALE).round();
    writeln!(
        file,
        "YUV4MPEG2 W{width} H{height} F{rate}:{RATE_SCALE} C{layout}{depth}"
    )
}
