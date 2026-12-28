//! The video on its way from the decoder, which has a thread of its own, through the encoder to the new file.

use std::{
    borrow::Cow,
    collections::{HashMap, VecDeque},
    sync::mpsc::{Receiver, SyncSender, sync_channel},
    thread::Scope,
};

use super::{
    Place, Source, Summary, TranscodeOptions, Transcoding, Written,
    encoder::{Encoding, Step},
    messages::Messages,
    shape::{Shape, Shaper},
    start_for, ticks_of,
    whole::WholePictures,
};
use crate::{
    VideoReader,
    codecs::{
        light::LightUnits,
        registered::{self, Message, MessageKind},
    },
    containers::rewrite::{Details, NewPacket, NewVideo},
    control::Meter,
    encode::{self, EncodedPacket, EncoderConfig, EncoderInfo, VideoEncoder},
    error::{Error, Result},
    media::{Frame, HdrInfo, Matrix, PixelAspect, VideoCodec},
};

/// Pictures that may wait for the encoder.
const WAITING: usize = 4;

/// A decoded picture in its final shape.
pub(super) struct Picture {
    /// Ticks in the new file.
    time: i64,
    frame: Frame,
    aspect: PixelAspect,
    /// Bits of a sample before that.
    old_bit_depth: u8,
    lost_dynamic_range: bool,
    messages: Vec<Message>,
}

pub(super) enum Decoded {
    Picture(Box<Picture>),
    End { skipped_packets: u64 },
}

type Channel = Receiver<Result<Decoded>>;

/// Chooses pictures of a video that has too many of them.
pub(super) struct Thinning {
    /// So many a second stay.
    rate: f64,
    /// Seconds by which containers round.
    tolerance: f64,
    last: Option<i64>,
}

impl Thinning {
    pub(super) fn new(source: &Source, most: Option<f64>) -> Option<Self> {
        /// Rates that are as good as the same.
        const NEARLY: f64 = 1.01;
        const COARSEST_CLOCK: f64 = 0.001;
        let rate = most.filter(|&most| most > 0.0 && source.rate() > most * NEARLY)?;
        Some(Self {
            rate,
            tolerance: source.track.time_base.seconds(1).max(COARSEST_CLOCK),
            last: None,
        })
    }

    /// The first picture in each stretch of time stays.
    pub(super) fn keeps(&mut self, seconds: f64) -> bool {
        let stretch = ((seconds + self.tolerance) * self.rate).floor() as i64;
        let is_new = self.last.is_none_or(|last| stretch > last);
        if is_new {
            self.last = Some(stretch);
        }
        is_new
    }
}

/// All that is read of the old video.
pub(super) struct Input<'d> {
    pub(super) reader: VideoReader<'d>,
    pub(super) messages: Option<Messages<'d>>,
    pub(super) whole_pictures: Option<WholePictures<'d>>,
}

struct Decoding<'d> {
    input: Input<'d>,
    source: &'d Source,
    shaper: Shaper,
    thinning: Option<Thinning>,
    /// Pictures read so far.
    count: usize,
    /// Read already to see whether another one comes at the same time.
    following: Option<(i64, Frame)>,
    last: Option<i64>,
    out: SyncSender<Result<Decoded>>,
}

/// Starts a thread that decodes the pictures of these places.
pub(super) fn decode<'scope, 'env: 'scope>(
    scope: &'scope Scope<'scope, 'env>,
    input: Input<'env>,
    options: &'env TranscodeOptions,
    source: &'env Source,
    places: &[Place],
    shape: Shape,
) -> Channel {
    let orientation = source.track.video().map(|video| video.orientation).unwrap_or_default();
    let (out, pictures) = sync_channel(WAITING);
    let mut decoding = Decoding {
        input,
        source,
        shaper: Shaper::new(shape, orientation),
        thinning: Thinning::new(source, options.max_frame_rate),
        count: 0,
        following: None,
        last: None,
        out,
    };
    let places = places.to_vec();
    scope.spawn(move || {
        let result = decoding.read(&places);
        let skipped_packets = decoding.input.reader.skipped_packets();
        // nobody listens any more when the encoder has failed
        let _is_gone = match result {
            Ok(false) => return,
            Ok(true) => decoding.out.send(Ok(Decoded::End { skipped_packets })),
            Err(error) => decoding.out.send(Err(error)),
        };
    });
    pictures
}

impl Decoding<'_> {
    /// Returns whether anybody wanted all of them.
    fn read(&mut self, places: &[Place]) -> Result<bool> {
        let mut kept = None;
        for place in places {
            if !self.source.has_decoding_times
                && self.source.times.first().is_some_and(|&first| place.old.start > first)
            {
                let base = self.source.track.time_base;
                self.following = None;
                self.input
                    .reader
                    .seek(start_for(place.old.start, &self.source.entries, base))?;
            }
            if let Some(messages) = &mut self.input.messages {
                messages.begin_at(place.old.start)?;
            }
            if let Some(whole_pictures) = &mut self.input.whole_pictures {
                whole_pictures.begin_at(place.old.start)?;
            }
            loop {
                let next = match kept.take() {
                    Some(next) => Some(next),
                    None => self.next()?,
                };
                let Some((old, frame)) = next else { break };
                if old >= place.old.end {
                    kept = self.source.has_decoding_times.then_some((old, frame));
                    break;
                }
                let time = old - place.old.start + place.start;
                if old < place.old.start || self.last.is_some_and(|last| time <= last) {
                    continue;
                }
                let second = self.source.second_field(old, place);
                let second = second.map(|second| second - place.old.start + place.start);
                self.last = Some(second.unwrap_or(time));
                let is_first_kept = self.keeps(time);
                let second = second.filter(|&second| self.keeps(second));
                if !is_first_kept && second.is_none() {
                    continue;
                }
                let aspect = self.source.track.video().map(|video| video.pixel_aspect_of(&frame));
                let aspect = aspect.unwrap_or(PixelAspect::SQUARE);
                let is_whole = match &mut self.input.whole_pictures {
                    Some(whole_pictures) => whole_pictures.has(old)?,
                    None => false,
                };
                let first = self.shaper.apply(&frame, aspect, is_whole)?;
                let first = is_first_kept.then_some((time, first));
                let second = match second {
                    Some(time) => self.shaper.second_field(aspect)?.map(|second| (time, second)),
                    None => None,
                };
                let mut messages = match &mut self.input.messages {
                    Some(messages) => messages.take(old)?,
                    None => Vec::new(),
                };
                for (time, new) in [first, second].into_iter().flatten() {
                    let lost_dynamic_range = frame.color.is_high_dynamic_range() && !new.color.is_high_dynamic_range();
                    if lost_dynamic_range {
                        messages.retain(|message| message.kind != MessageKind::ChangingLight);
                    }
                    let picture = Picture {
                        time,
                        old_bit_depth: frame.bit_depth,
                        lost_dynamic_range,
                        frame: new,
                        aspect,
                        messages: std::mem::take(&mut messages),
                    };
                    if self.out.send(Ok(Decoded::Picture(Box::new(picture)))).is_err() {
                        return Ok(false);
                    }
                }
            }
        }
        Ok(true)
    }

    /// Whether there are not too many pictures a second at this time in the new file.
    fn keeps(&mut self, time: i64) -> bool {
        let seconds = self.source.track.time_base.seconds(time);
        self.thinning.as_mut().is_none_or(|thinning| thinning.keeps(seconds))
    }

    /// The next picture that is seen, with its time in the old file.
    fn next(&mut self) -> Result<Option<(i64, Frame)>> {
        let mut picture = match self.following.take() {
            Some(following) => Some(following),
            None => self.read_one()?,
        };
        if self.source.leaves_out {
            while let Some(time) = picture.as_ref().map(|(time, _)| *time) {
                let following = self.read_one()?;
                if following.as_ref().is_none_or(|(next, _)| *next != time) {
                    self.following = following;
                    break;
                }
                picture = following;
            }
        }
        Ok(picture)
    }

    fn read_one(&mut self) -> Result<Option<(i64, Frame)>> {
        let Some((seconds, frame)) = self.input.reader.next_frame()? else {
            return Ok(None);
        };
        let counted = self.source.times.get(self.count).copied();
        self.count += 1;
        let told = ticks_of(self.source.track.time_base, seconds);
        let time = counted.filter(|_| self.source.has_decoding_times).unwrap_or(told);
        Ok(Some((time, frame)))
    }
}

/// Takes pictures and gives packets for the new file.
pub(super) struct Feed<'f> {
    codec: VideoCodec,
    pictures: Channel,
    encoding: Encoding,
    video: NewVideo,
    /// In the old video and in the new one.
    bit_depths: (u8, u8),
    lost_dynamic_range: bool,
    refusal: Option<String>,
    source: &'f Source,
    meter: &'f Meter,
    /// Of all pictures so far, in ticks of the new file.
    times: Vec<i64>,
    ready: VecDeque<EncodedPacket>,
    /// The encoder got all pictures.
    has_all: bool,
    is_over: bool,
    skipped_packets: u64,
    bytes: u64,
    /// Bytes that the target allows.
    most: Option<u64>,
    /// More bytes than that are too many.
    limit: Option<u64>,
    /// What the stream itself tells about the light, in every key picture.
    light: Option<LightUnits>,
    /// Of pictures that the encoder has not given back yet, by their number.
    messages: HashMap<i64, Vec<Message>>,
}

fn open_encoder(options: &TranscodeOptions, config: EncoderConfig) -> Result<Box<dyn VideoEncoder + Send>> {
    #[cfg(feature = "encode-hardware")]
    if let Some(choice) = &options.hardware {
        return Ok(Box::new(encode::hardware::open(options.codec, config, choice)?));
    }
    encode::open(options.codec, config)
}

#[cfg_attr(
    not(feature = "encode-hardware"),
    expect(unused_variables, reason = "nothing to choose")
)]
const fn asks_for_driver(options: &TranscodeOptions) -> bool {
    #[cfg(feature = "encode-hardware")]
    return options.hardware.is_some();
    #[cfg(not(feature = "encode-hardware"))]
    false
}

impl<'f> Feed<'f> {
    /// `None` when there is no picture.
    pub(super) fn start(
        pictures: Channel,
        job: &'f Transcoding<'_>,
        threads: usize,
        meter: &'f Meter,
    ) -> Result<Option<Self>> {
        let (options, source) = (&job.options, &job.source);
        let first = match pictures.recv() {
            Ok(Ok(Decoded::Picture(first))) => *first,
            Ok(Err(error)) => return Err(error),
            _ => return Ok(None),
        };
        let mut config = EncoderConfig::new(first.frame.width, first.frame.height, 1);
        config.bit_depth = first.frame.bit_depth;
        config.sampling = encode::sampling_of(first.frame.chroma);
        config.is_rgb = first.frame.color.matrix == Matrix::Identity;
        config.has_alpha =
            EncoderInfo::of(options.codec).is_some_and(|info| info.keeps_alpha(&first.frame, options.for_old_players));
        config.frame_duration = encode::frame_duration(job.makeup.rate_of_pictures().unwrap_or_else(|| source.rate()));
        config.rate = job.rate.with_share(job.correction);
        config.decoder_buffer = options.decoder_buffer;
        config.speed = options.speed;
        config.keyframe_interval = options.keyframe_interval;
        config.threads = threads;
        config.for_old_players = options.for_old_players;
        config.reorder = true;
        let color = first.frame.color;
        let bit_depths = (first.old_bit_depth, first.frame.bit_depth);
        let mut encoding = Encoding::start(open_encoder(options, config)?, asks_for_driver(options))?;
        encoding.send(Some(first.frame));
        let (settings, refusal) = loop {
            meter.check()?;
            match encoding.next().transpose()? {
                Some(Step::Settings { config, refusal }) => break (config, refusal),
                Some(_) => return Err(Error::Unsupported("a stream without settings".to_owned())),
                None => {}
            }
        };
        if refusal.is_some() {
            encoding.leave_alone();
        }
        let described = encode::describe(options.codec, &config, settings)?;
        let hdr = if first.lost_dynamic_range {
            HdrInfo::default()
        } else {
            source.hdr
        };
        Ok(Some(Self {
            codec: options.codec,
            messages: HashMap::from([(0, first.messages)]),
            light: LightUnits::new(options.codec, &described.config, hdr),
            pictures,
            encoding,
            bit_depths,
            lost_dynamic_range: first.lost_dynamic_range,
            refusal,
            video: NewVideo {
                track: source.track.id,
                width: config.width,
                height: config.height,
                pixel_aspect: first.aspect,
                color: Some(color),
                hdr,
                scanning: source.fields_left(options.crop.is_some(), config.height),
                has_new_rate: source.multiple() > 1 || Thinning::new(source, options.max_frame_rate).is_some(),
                config: described.config,
                matroska_id: described.matroska_id,
                mp4_entry: Some(described.mp4_entry),
            },
            source,
            meter,
            times: vec![first.time],
            ready: VecDeque::new(),
            has_all: false,
            is_over: false,
            skipped_packets: 0,
            bytes: 0,
            most: job.rate.bits_per_second().map(|bits| job.makeup.bytes(bits)),
            limit: options.only_smaller.then_some(source.bytes),
        }))
    }

    pub(super) const fn description(&self) -> &NewVideo {
        &self.video
    }

    pub(super) fn is_too_large(&self) -> bool {
        self.limit.is_some_and(|limit| self.bytes >= limit)
    }

    pub(super) fn written(&self) -> Written {
        let base = self.source.track.time_base;
        Written {
            summary: self.summary(),
            times: self.times.iter().map(|&time| base.seconds(time)).collect(),
        }
    }

    fn summary(&self) -> Summary {
        Summary {
            pictures: self.times.len() as u64,
            skipped_packets: self.skipped_packets,
            old_video_bytes: self.source.bytes,
            new_video_bytes: self.bytes,
            max_video_bytes: self.most,
            width: self.video.width,
            height: self.video.height,
            old_bit_depth: self.bit_depths.0,
            bit_depth: self.bit_depths.1,
            lost_dynamic_range: self.lost_dynamic_range,
            hardware_refusal: self.refusal.clone(),
        }
    }

    fn take(&mut self, step: Step) {
        match step {
            Step::Packet(mut packet) => {
                if let Some(light) = self.light.as_ref().filter(|_| packet.key) {
                    packet.data = light.put_into(&packet.data);
                }
                let messages = self.messages.remove(&packet.pts).unwrap_or_default();
                packet.data = registered::put_into(self.codec, &self.video.config, &messages, packet.data);
                self.bytes += packet.data.len() as u64;
                self.meter.add(1);
                self.ready.push_back(packet);
            }
            Step::End => self.is_over = true,
            Step::Settings { .. } => {}
        }
    }

    /// Gives the encoder the next picture, or waits a moment for it.
    fn advance(&mut self) -> Result<()> {
        self.meter.check()?;
        while let Some(step) = self.encoding.try_next() {
            self.take(step?);
        }
        if self.is_over {
            return self.within_limit();
        }
        if !self.encoding.takes_more() || self.has_all {
            if let Some(step) = self.encoding.next() {
                self.take(step?);
            }
        } else {
            self.forward()?;
        }
        self.within_limit()
    }

    /// Too many bytes are told apart from a real error by `is_too_large`.
    fn within_limit(&self) -> Result<()> {
        if self.is_too_large() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }

    fn forward(&mut self) -> Result<()> {
        match self.pictures.recv() {
            Ok(Ok(Decoded::Picture(picture))) => {
                if !picture.messages.is_empty() {
                    self.messages.insert(self.times.len() as i64, picture.messages);
                }
                self.times.push(picture.time);
                self.encoding.send(Some(picture.frame));
            }
            Ok(Ok(Decoded::End { skipped_packets })) => {
                self.skipped_packets = skipped_packets;
                self.has_all = true;
                self.encoding.send(None);
            }
            Ok(Err(error)) => return Err(error),
            // the thread has ended without a word, which is a bug
            Err(_) => return Err(Error::Unsupported("decoding after a failure".to_owned())),
        }
        Ok(())
    }

    /// Ticks for the number of a picture; decoding begins before the first one is shown.
    fn time_of(&self, number: i64) -> i64 {
        let first = self.times.first().copied().unwrap_or(0);
        usize::try_from(number).map_or_else(
            |_| first.saturating_add(number.saturating_mul(self.source.new_step())),
            |number| self.times.get(number).copied().unwrap_or(first),
        )
    }

    /// The next packet when it is decoded no later than this time in seconds.
    pub(super) fn next_before(&mut self, end: f64) -> Result<Option<NewPacket<'static>>> {
        // the last packet has to be known as such
        while self.ready.len() < 2 && !self.is_over {
            self.advance()?;
        }
        let Some(packet) = self.ready.front() else {
            return Ok(None);
        };
        let (pts, dts) = (self.time_of(packet.pts), self.time_of(packet.dts));
        if self.source.track.time_base.seconds(dts) > end {
            return Ok(None);
        }
        let Some(packet) = self.ready.pop_front() else {
            return Ok(None);
        };
        let next = usize::try_from(packet.pts + 1)
            .ok()
            .and_then(|next| self.times.get(next));
        let after = next
            .copied()
            .unwrap_or_else(|| pts.saturating_add(self.source.new_step()));
        Ok(Some(NewPacket {
            track: self.video.track,
            key: packet.key,
            pts: Some(pts),
            dts: Some(dts),
            config: None,
            data: Cow::Owned(packet.data),
            details: Details {
                end: self.ready.is_empty().then_some(after),
                extras: Vec::new(),
            },
            unwanted: (0, 0),
            is_spliced: false,
        }))
    }
}
