use std::{
    error::Error,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

#[cfg(feature = "hardware")]
use vidia::codecs::hardware::Choice;
use vidia::{
    ContainerFormat, Limits, MappedFile, NewFile, Stage, Unit, VideoReader, containers,
    edit::Parts,
    encode::{
        self, DecoderBuffer, EncodedPacket, EncoderConfig, EncoderInfo, Quality, Rate, Sampling, Speed, VideoEncoder,
        mux::{FragmentedMp4, Muxer, MuxerOptions, VideoStream},
    },
    is_windows_pipe,
    media::{Track, VideoCodec},
    pictures::PictureSize,
    transcode::{Deinterlacing, Outcome, Target, TranscodeOptions, transcode},
};

#[cfg(feature = "hardware")]
use crate::decode::hardware_choice;
use crate::{
    container::tell_lost_tracks,
    cropping::{Cropping, parse_cropping, parse_size},
    shaping::Shaping,
    shared::{ReplaceArgs, SelectionArgs, ThreadArgs},
    subtitles::SubtitleArgs,
    watch::Watch,
};

const FALLBACK_FRAME_RATE: f64 = 25.0;
/// Of the work of a whole file, the rest is encoding.
const READ_SHARE: f64 = 0.02;
const SEARCH_SHARE: f64 = 0.03;

#[derive(clap::Args)]
pub(crate) struct Args {
    /// Video to take the pictures from
    input: PathBuf,
    /// New file; its extension chooses the container unless `--container` is given
    #[arg(short, long, required_unless_present = "estimate")]
    output: Option<PathBuf>,
    /// h264, hevc, av1, vp9, vp8, mpeg4, mpeg2, mjpeg or ffv1
    #[arg(long, default_value = "h264")]
    codec: VideoCodec,
    /// mp4, mkv, avi or ivf
    #[arg(long)]
    container: Option<ContainerFormat>,
    /// Write mp4 in fragments and only with the video: what is there can be played while the rest is made, and the output may
    /// be a pipe
    #[arg(long, conflicts_with_all = [
        "file_size", "share", "estimate", "only_smaller", "verify", "never_above_source", "max_frame_rate", "deinterlace",
        "to_standard_range", "keep", "remove",
    ])]
    fragmented: bool,
    /// 1 (smallest) to 100 (best), 75 unless said otherwise; about the same for every codec
    #[arg(long)]
    quality: Option<Quality>,
    /// Kilobits a second for the video; with `--quality` no better than that and no larger than this
    #[arg(long, value_name = "KILOBITS")]
    bitrate: Option<u32>,
    /// Kilobits that a player holds of the video: every picture stays small enough to be there in time when the file comes at
    /// the pace of `--bitrate`
    #[arg(long, value_name = "KILOBITS", requires = "bitrate")]
    decoder_buffer: Option<u32>,
    /// Kilobits a second at which the file comes to the player with that buffer, when that is more than `--bitrate`
    #[arg(long, value_name = "KILOBITS", requires = "decoder_buffer")]
    peak_bitrate: Option<u32>,
    /// Bytes for the new file with its sound and all else, as in 50M or 700k
    #[arg(long, value_name = "BYTES", value_parser = parse_bytes, conflicts_with_all = ["quality", "bitrate"])]
    file_size: Option<u64>,
    /// Bytes for the new video as a share of the old one, as in 0.5
    #[arg(long, value_name = "SHARE", conflicts_with_all = ["quality", "bitrate", "file_size"])]
    share: Option<f32>,
    /// Every sample as it was, which only ffv1 can do
    #[arg(long, conflicts_with_all = ["quality", "bitrate", "file_size", "share"])]
    lossless: bool,
    /// Never use more bits a second than the old video, whatever quality is asked for
    #[arg(long)]
    never_above_source: bool,
    /// fast, balanced or slow; slower makes smaller files of the same quality
    #[arg(long, default_value_t)]
    speed: Speed,
    /// Encode h264, hevc and av1 with the graphics card where it can, and without it where not: faster, with larger files; a name
    /// picks the device or the interface, see `hardware`
    #[cfg(feature = "hardware")]
    #[arg(long, value_name = "NAME", num_args = 0..=1, require_equals = true)]
    hardware: Option<Option<String>>,
    /// Fail where the graphics card refuses instead of encoding without it
    #[cfg(feature = "hardware")]
    #[arg(long, requires = "hardware")]
    only_hardware: bool,
    /// Pictures between two that can be decoded alone
    #[arg(long, default_value_t = EncoderConfig::DEFAULT_KEYFRAME_INTERVAL)]
    keyframe_interval: u32,
    /// Leave out what decades old players and simple hardware cannot show; the files get larger
    #[arg(long)]
    for_old_players: bool,
    /// Keep the colours of 4:2:2 and 4:4:4 as fine as they are, which mjpeg can do; ffv1 always does
    #[arg(long, conflicts_with = "for_old_players")]
    keep_chroma: bool,
    /// Turn high dynamic range into the usual one, for screens and players that show it pale
    #[arg(long)]
    to_standard_range: bool,
    /// Only so many pictures from the start, without the sound
    #[arg(long)]
    frames: Option<u64>,
    /// Largest picture on the screen, as in 1280x720; smaller ones keep their size
    #[arg(long, value_parser = parse_size)]
    within: Option<PictureSize>,
    /// At most so many pictures a second
    #[arg(long)]
    max_frame_rate: Option<f64>,
    /// Make progressive pictures of interlaced ones: where the video is `marked` as such, or `always`
    #[arg(long, value_name = "WHEN", value_parser = parse_deinterlacing, num_args = 0..=1, default_missing_value = MARKED, require_equals = true)]
    deinterlace: Option<Deinterlacing>,
    /// Make a picture of every field instead of one for both: smoother motion with twice as many pictures
    #[arg(long, requires = "deinterlace")]
    picture_per_field: bool,
    /// Take noise out of the pictures first, from 1 (barely seen) to 10 (fine details go with it)
    #[arg(long, value_name = "STRENGTH")]
    noise_reduction: Option<f32>,
    /// Part of the picture to keep, as in 1920x800+0+140: its size and what is left out on the left and at the top;
    /// `black` leaves out black bars, `still` borders that never change
    #[arg(long, value_parser = parse_cropping)]
    crop: Option<Cropping>,
    /// They begin and end with any picture
    #[command(flatten)]
    selection: SelectionArgs,
    #[command(flatten)]
    texts: SubtitleArgs,
    /// Write nothing when the new video is no smaller than the old one
    #[arg(long)]
    only_smaller: bool,
    /// Decode the new file and compare its pictures by number and time with those that went in before it is kept
    #[arg(long)]
    verify: bool,
    /// Write nothing and tell how large the new file would be, from a few short pieces of the video
    #[arg(long, conflicts_with_all = ["frames", "only_smaller", "verify"])]
    estimate: bool,
    #[command(flatten)]
    threads: ThreadArgs,
    #[command(flatten)]
    replace: ReplaceArgs,
}

const fn bits_of(kilobits: u32) -> u32 {
    kilobits.saturating_mul(1000)
}

impl Args {
    fn output(&self) -> Result<&Path, Box<dyn Error>> {
        Ok(self.output.as_deref().ok_or("--output is missing")?)
    }

    /// Nothing but the video goes by it when only pictures are encoded.
    fn rate(&self) -> Rate {
        let quality = self.quality.unwrap_or_default();
        match self.bitrate.map(bits_of) {
            _ if self.lossless => Rate::Lossless,
            None => Rate::Quality(quality),
            Some(max_bitrate) if self.quality.is_some() => Rate::Capped { quality, max_bitrate },
            Some(bits) => Rate::Bitrate(bits),
        }
    }

    fn decoder_buffer(&self) -> Option<DecoderBuffer> {
        Some(DecoderBuffer {
            bits: bits_of(self.decoder_buffer?),
            bits_per_second: bits_of(self.peak_bitrate.or(self.bitrate)?),
        })
    }

    #[cfg(feature = "hardware")]
    fn hardware(&self) -> Option<Choice> {
        let name = self.hardware.as_ref()?;
        Some(hardware_choice(name.as_deref(), self.only_hardware))
    }

    /// The first given option that nobody obeys when only pictures are encoded.
    fn only_for_whole_files(&self) -> Option<&'static str> {
        let options = [
            ("--file-size", self.file_size.is_some()),
            ("--share", self.share.is_some()),
            ("--estimate", self.estimate),
            ("--to-standard-range", self.to_standard_range),
            ("--deinterlace", self.deinterlace.is_some()),
            ("--max-frame-rate", self.max_frame_rate.is_some()),
            ("--never-above-source", self.never_above_source),
            ("--only-smaller", self.only_smaller),
            ("--verify", self.verify),
            ("a choice of parts", self.selection.parts() != Parts::All),
        ];
        options
            .into_iter()
            .find_map(|(name, is_given)| is_given.then_some(name))
            .or_else(|| self.texts.given())
    }

    fn target(&self) -> Target {
        let size = self.file_size.map(Target::FileSize);
        size.or(self.share.map(Target::ShareOfSource))
            .unwrap_or_else(|| self.rate().into())
    }
}

const MARKED: &str = "marked";

fn parse_deinterlacing(text: &str) -> Result<Deinterlacing, String> {
    match text {
        MARKED => Ok(Deinterlacing::WhereMarked),
        "always" => Ok(Deinterlacing::Always),
        _ => Err(format!("expected {MARKED} or always")),
    }
}

/// A number of bytes, thousands of them with `k`, millions with `M` and so on.
fn parse_bytes(text: &str) -> Result<u64, String> {
    const UNITS: [(char, f64); 3] = [('k', 1e3), ('m', 1e6), ('g', 1e9)];
    let unit = UNITS
        .into_iter()
        .find_map(|(name, size)| Some((text.strip_suffix([name, name.to_ascii_uppercase()])?, size)));
    let (number, size) = unit.unwrap_or((text, 1.0));
    let number = number
        .parse()
        .ok()
        .filter(|number: &f64| number.is_finite() && *number > 0.0);
    let bytes = number.map(|number| (number * size) as u64);
    bytes.ok_or_else(|| "expected a size like 700k, 50M or 1.5G".to_owned())
}

/// Whether both paths lead to one file, also over links; an output that does not exist yet is none of them.
fn is_same_file(input: &Path, output: &Path) -> bool {
    if is_windows_pipe(output) {
        return false;
    }
    match (input.canonicalize(), output.canonicalize()) {
        (Ok(input), Ok(output)) => input == output,
        _ => false,
    }
}

fn open_encoder(args: &Args, config: EncoderConfig) -> vidia::Result<Box<dyn VideoEncoder + Send>> {
    #[cfg(feature = "hardware")]
    if let Some(choice) = args.hardware() {
        return Ok(Box::new(encode::hardware::open(args.codec, config, &choice)?));
    }
    encode::open(args.codec, config)
}

/// Pictures that will be encoded, as far as anyone can tell before.
fn expected_pictures(reader: &mut VideoReader<'_>, rate: f64, limit: Option<u64>) -> vidia::Result<u64> {
    let extent = reader.extent()?;
    let pictures = ((extent.end - extent.start) * rate).round() as u64;
    Ok(limit.map_or(pictures, |limit| pictures.min(limit)))
}

enum Output<'f> {
    Whole(Muxer<&'f mut NewFile>),
    Fragmented(FragmentedMp4<&'f mut NewFile>),
}

impl<'f> Output<'f> {
    fn new(
        args: &Args,
        container: ContainerFormat,
        file: &'f mut NewFile,
        stream: &VideoStream,
    ) -> vidia::Result<Self> {
        if args.fragmented {
            FragmentedMp4::new(file, stream, &MuxerOptions::default()).map(Self::Fragmented)
        } else {
            Muxer::new(container, file, stream).map(Self::Whole)
        }
    }

    fn write(&mut self, packet: &EncodedPacket) -> io::Result<()> {
        match self {
            Self::Whole(muxer) => muxer.write(packet),
            Self::Fragmented(muxer) => muxer.write(packet),
        }
    }

    fn finish(self) -> io::Result<()> {
        match self {
            Self::Whole(muxer) => muxer.finish().map(drop),
            Self::Fragmented(muxer) => muxer.finish().map(drop),
        }
    }
}

fn io_error(error: std::io::Error) -> Box<dyn Error> {
    error.into()
}

/// Whether a file of it can be written with a new video and the sound of the old one.
const fn keeps_tracks(container: ContainerFormat) -> bool {
    matches!(container, ContainerFormat::Mp4 | ContainerFormat::Matroska)
}

/// Everything but the video goes into the new file as it is; of files of other containers only the sound does.
fn encode_file(
    args: &Args,
    container: ContainerFormat,
    data: &[u8],
    watch: &Watch,
) -> Result<ExitCode, Box<dyn Error>> {
    let mut options = TranscodeOptions::new(args.codec);
    options.container = Some(container);
    options.control = watch.control.part(READ_SHARE);
    options.target = args.target();
    options.never_above_source = args.never_above_source;
    options.decoder_buffer = args.decoder_buffer();
    options.speed = args.speed;
    #[cfg(feature = "hardware")]
    {
        options.hardware = args.hardware();
    }
    options.keyframe_interval = args.keyframe_interval;
    options.threads = args.threads.get();
    options.for_old_players = args.for_old_players;
    options.keeps_chroma = args.keep_chroma;
    options.to_standard_range = args.to_standard_range;
    if let Some(crop) = args.crop {
        options.crop = crop.find(data, options.threads.clone(), &watch.control.part(SEARCH_SHARE))?;
    }
    options.size = args.within.unwrap_or_default();
    options.deinterlacing = args.deinterlace.unwrap_or_default();
    options.picture_per_field = args.picture_per_field;
    options.max_frame_rate = args.max_frame_rate;
    options.noise_reduction = args.noise_reduction;
    options.parts = args.selection.parts();
    options.dropped_tracks = args.selection.dropped_tracks(data)?;
    options.subtitles = args.texts.find(data, watch)?;
    options.only_smaller = args.only_smaller;
    options.verify = args.verify;
    let job = transcode(data, &options)?;
    let encoding = watch.control.part(1.0 - READ_SHARE - SEARCH_SHARE);
    if args.estimate {
        let estimate = job.estimate(&encoding)?;
        let _quiet = watch.pause();
        writeln!(
            io::stderr(),
            "about {} bytes, of them {} of video instead of {}",
            estimate.file_bytes,
            estimate.new_video_bytes,
            estimate.old_video_bytes
        )?;
        return Ok(ExitCode::SUCCESS);
    }
    let outcome = job.save(args.output()?, args.replace.existing(), &encoding)?;
    let _quiet = watch.pause();
    let mut err = io::stderr();
    tell_lost_tracks(job.lost_tracks())?;
    match outcome {
        Outcome::Written(summary) => {
            writeln!(
                err,
                "{} pictures of {}x{}, {} bytes of video instead of {}",
                summary.pictures, summary.width, summary.height, summary.new_video_bytes, summary.old_video_bytes
            )?;
            if job.is_deinterlaced() {
                writeln!(err, "interlaced pictures became progressive")?;
            }
            if let Some(reason) = &summary.hardware_refusal {
                writeln!(err, "encoded without the graphics card: {reason}")?;
            }
            if summary.lost_dynamic_range {
                writeln!(err, "high dynamic range became the usual one")?;
            }
            if summary.bit_depth < summary.old_bit_depth {
                let (old, new) = (summary.old_bit_depth, summary.bit_depth);
                writeln!(err, "samples of {old} bits became {new}, smooth areas may show steps")?;
            }
            if summary.misses_target() {
                writeln!(err, "{} cannot make this video as small as it should be", args.codec)?;
            }
        }
        Outcome::NotSmaller => writeln!(err, "the new video would be no smaller, nothing was written")?,
    }
    Ok(ExitCode::SUCCESS)
}

pub(crate) fn run(args: &Args) -> Result<ExitCode, Box<dyn Error>> {
    let container = args
        .container
        .or_else(|| ContainerFormat::of_path(args.output.as_ref()?))
        .or(args.fragmented.then_some(ContainerFormat::Mp4))
        // without a new file it only has to take whatever is in the old one
        .or(args.output.is_none().then_some(ContainerFormat::Matroska))
        .ok_or("cannot tell the container from the extension, use --container")?;
    if args
        .output
        .as_ref()
        .is_some_and(|output| is_same_file(&args.input, output))
    {
        return Err("the output is the input file, which would be lost".into());
    }
    if args.fragmented && container != ContainerFormat::Mp4 {
        return Err("--fragmented is only for mp4".into());
    }
    let watch = Watch::start();
    let data = MappedFile::open(&args.input)?;
    if args.frames.is_none() && !args.fragmented && keeps_tracks(container) {
        return encode_file(args, container, &data, &watch);
    }
    encode_video(args, container, &data, watch)
}

/// Only the video, into any container that can hold it.
fn encode_video(
    args: &Args,
    container: ContainerFormat,
    data: &[u8],
    watch: Watch,
) -> Result<ExitCode, Box<dyn Error>> {
    if let Some(option) = args.only_for_whole_files() {
        return Err(format!("{option} needs a whole file that is written into mp4 or mkv").into());
    }
    let cancel = watch.control.flag();
    let rate = containers::open(data, Limits::default(), cancel)?
        .info()
        .tracks
        .iter()
        .find_map(Track::frame_rate)
        .unwrap_or(FALLBACK_FRAME_RATE);
    let search = watch.control.part(SEARCH_SHARE);
    let crop = args.crop.map(|crop| crop.find(data, args.threads.get(), &search));
    let mut shaping = Shaping::new(
        crop.transpose()?.flatten(),
        args.within.unwrap_or_default(),
        args.noise_reduction,
    );
    let mut reader = VideoReader::open(data, Limits::default(), cancel)?;
    let track = reader.track().clone();
    let pictures = expected_pictures(&mut reader, rate, args.frames)?;
    let meter = watch
        .control
        .stage(Stage::Encoding, Unit::Pictures, pictures, 1.0 - SEARCH_SHARE);
    let mut encoder: Option<Box<dyn VideoEncoder + Send>> = None;
    let mut output = NewFile::create(args.output()?, args.replace.existing())?;
    let mut target = Some(&mut output);
    let mut muxer: Option<Output<'_>> = None;
    let info = EncoderInfo::of(args.codec);
    let mut kind = None;
    let mut count = 0_u64;
    let mut size = 0_u64;
    while args.frames.is_none_or(|limit| count < limit) {
        let Some((_, frame)) = reader.next_frame()? else { break };
        let (depth, sampling, is_rgb) = *kind.get_or_insert_with(|| {
            info.as_ref()
                .map_or((frame.bit_depth, Sampling::Yuv420, false), |info| {
                    (
                        info.bit_depth_for(frame.bit_depth, args.for_old_players),
                        info.sampling_for(frame.chroma, args.keep_chroma, args.for_old_players),
                        info.keeps_rgb(&frame, args.for_old_players),
                    )
                })
        });
        let mut frame = if is_rgb {
            encode::to_bit_depth(&frame, depth)
        } else {
            encode::to_sampling(&frame, depth, sampling)
        };
        frame = shaping
            .apply(frame, &track)
            .ok_or("the crop lies outside of the picture")?;
        if info.as_ref().is_some_and(|info| info.needs_even_size) {
            frame = encode::crop_to_even(&frame);
        }
        if encoder.is_none() {
            let mut config = EncoderConfig::new(frame.width, frame.height, 1);
            config.bit_depth = depth;
            config.sampling = sampling;
            config.is_rgb = is_rgb;
            config.has_alpha = info
                .as_ref()
                .is_some_and(|info| info.keeps_alpha(&frame, args.for_old_players));
            config.frame_duration = encode::frame_duration(rate);
            config.rate = args.rate();
            config.decoder_buffer = args.decoder_buffer();
            config.speed = args.speed;
            config.threads = args.threads.count();
            config.keyframe_interval = args.keyframe_interval;
            config.for_old_players = args.for_old_players;
            config.reorder = keeps_tracks(container);
            encoder = Some(open_encoder(args, config)?);
        }
        let encoder = encoder.as_mut().ok_or("no encoder")?;
        encoder.send(&frame)?;
        if muxer.is_none() {
            if let Some(reason) = encoder.refusal() {
                let _quiet = watch.pause();
                writeln!(io::stderr(), "encoding without the graphics card: {reason}")?;
            }
            let stream = VideoStream {
                codec: args.codec,
                width: frame.width,
                height: frame.height,
                frame_duration: encode::frame_duration(rate),
                codec_config: encoder.codec_config(),
            };
            let output = target.take().ok_or("two muxers")?;
            muxer = Some(Output::new(args, container, output, &stream)?);
        }
        let muxer = muxer.as_mut().ok_or("no muxer")?;
        while let Some(packet) = encoder.receive() {
            size += packet.data.len() as u64;
            muxer.write(&packet).map_err(io_error)?;
        }
        count += 1;
        meter.add(1);
        meter.check()?;
    }
    let (Some(mut encoder), Some(mut muxer)) = (encoder, muxer) else {
        return Err("the video has no pictures".into());
    };
    encoder.flush()?;
    while let Some(packet) = encoder.receive() {
        size += packet.data.len() as u64;
        muxer.write(&packet).map_err(io_error)?;
    }
    muxer.finish().map_err(io_error)?;
    output.commit()?;
    drop(watch);
    writeln!(io::stderr(), "{count} pictures, {size} bytes of video")?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_have_units() {
        let sizes = ["700k", "1.5G", "12", "50M"].map(|text| parse_bytes(text).unwrap());
        assert_eq!(sizes, [700_000, 1_500_000_000, 12, 50_000_000]);
        assert!(
            ["", "M", "-3k", "0", "nan"]
                .iter()
                .all(|text| parse_bytes(text).is_err())
        );
    }

    #[test]
    fn the_input_is_recognised_as_the_output() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let (file, other) = (root.join("Cargo.toml"), root.join("src/encode.rs"));
        assert!(is_same_file(&file, &file));
        assert!(is_same_file(&file, &root.join("src/../Cargo.toml")));
        assert!(!is_same_file(&file, &other));
        assert!(!is_same_file(&file, &root.join("missing.mp4")));
    }
}
