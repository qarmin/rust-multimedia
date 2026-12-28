mod timeline;

use std::{path::Path, time::Duration};

use self::timeline::{Span, Timeline};
use crate::{
    codecs::{self, Decoder},
    containers::{self, Demuxer},
    control::Control,
    error::{Error, ErrorKind, Result},
    media::Track,
    problem::{Problem, ProblemKind, Problems},
    samples::{AudioBuffer, AudioSpec, Sample, time_to_samples},
    source::{FileSource, Source},
};

const SILENCE_BLOCK: u64 = 4096;

#[derive(Debug, Clone, Default)]
pub struct ReaderOptions {
    pub control: Control,
    /// [`Track::id`] of the track to read, the first one by default.
    pub track: Option<u32>,
    /// Return the first damage as an error instead of going on with silence in its place.
    pub strict: bool,
}

/// Decodes one track of a file block by block.
///
/// The delay and padding of the encoder are cut off, sound that is damaged or missing is replaced by silence of the same length and noted in [`Self::problems`]. Nothing is appended when a file ends too early.
pub struct AudioReader<'a, S = f32> {
    demuxer: Box<dyn Demuxer + 'a>,
    decoder: Box<dyn Decoder + 'a>,
    decoder_is_own: bool,
    track: Track,
    control: Control,
    strict: bool,
    timeline: Timeline,
    problems: Problems,
    /// Specification of the last decoded sound, before that the announced one.
    spec: AudioSpec,
    pending: Pending,
    decoded: AudioBuffer,
    silence: AudioBuffer,
    interleaved: Vec<S>,
    position: u64,
}

/// Sound that is ready to be handed out: silence, then the decoded packet.
#[derive(Debug, Clone, Copy, Default)]
struct Pending {
    silence: u64,
    decoded: bool,
}

/// Interleaved samples of all channels.
#[derive(Debug, Clone, Copy)]
pub struct Block<'r, S = f32> {
    pub samples: &'r [S],
    pub spec: AudioSpec,
    /// Samples of one channel in front of this block.
    pub position: u64,
}

impl<S> Block<'_, S> {
    pub fn time(&self) -> Duration {
        self.spec.time_of(self.position)
    }
}

/// Samples as the codec produced them.
#[derive(Debug, Clone, Copy)]
pub struct NativeBlock<'r> {
    pub samples: &'r AudioBuffer,
    /// Samples of one channel in front of this block.
    pub position: u64,
}

impl NativeBlock<'_> {
    pub fn time(&self) -> Duration {
        self.samples.spec().time_of(self.position)
    }
}

impl AudioReader<'static> {
    /// Reads the first track of a file as `f32`; [`Self::into_samples`] changes the type.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::new(FileSource::open(path)?, &ReaderOptions::default())
    }
}

impl<'a> AudioReader<'a> {
    pub fn new(source: impl Source + 'a, options: &ReaderOptions) -> Result<Self> {
        Self::with_demuxer(containers::open(source, &options.control)?, options)
    }

    pub fn with_demuxer(demuxer: Box<dyn Demuxer + 'a>, options: &ReaderOptions) -> Result<Self> {
        let track = choose_track(&*demuxer, options.track)?;
        let decoder = codecs::open(&track, &options.control)?;
        Ok(Self::assemble(demuxer, decoder, track, options))
    }

    /// Uses a decoder that is not part of the library.
    pub fn with_decoder(
        demuxer: Box<dyn Demuxer + 'a>,
        decoder: Box<dyn Decoder + 'a>,
        options: &ReaderOptions,
    ) -> Result<Self> {
        let track = choose_track(&*demuxer, options.track)?;
        Ok(Self {
            decoder_is_own: false,
            ..Self::assemble(demuxer, decoder, track, options)
        })
    }

    fn assemble(
        demuxer: Box<dyn Demuxer + 'a>,
        decoder: Box<dyn Decoder + 'a>,
        track: Track,
        options: &ReaderOptions,
    ) -> Self {
        let max_silence = time_to_samples(options.control.limits.max_silence, track.sample_rate);
        Self {
            demuxer,
            decoder,
            decoder_is_own: true,
            spec: track.spec(),
            track,
            control: options.control.clone(),
            strict: options.strict,
            timeline: Timeline::new(max_silence),
            problems: Problems::default(),
            pending: Pending::default(),
            decoded: AudioBuffer::default(),
            silence: AudioBuffer::default(),
            interleaved: Vec::new(),
            position: 0,
        }
    }
}

pub(crate) fn choose_track(demuxer: &dyn Demuxer, id: Option<u32>) -> Result<Track> {
    let mut tracks = demuxer.tracks().iter();
    let track = tracks.find(|track| id.is_none_or(|id| id == track.id));
    track
        .cloned()
        .ok_or_else(|| Error::new(ErrorKind::InvalidRequest, "the file has no such track of sound"))
}

impl<'a, S: Sample> AudioReader<'a, S> {
    /// Changes the type of the samples that [`Self::next_block`] returns.
    pub fn into_samples<T: Sample>(self) -> AudioReader<'a, T> {
        AudioReader {
            demuxer: self.demuxer,
            decoder: self.decoder,
            decoder_is_own: self.decoder_is_own,
            track: self.track,
            control: self.control,
            strict: self.strict,
            timeline: self.timeline,
            problems: self.problems,
            spec: self.spec,
            pending: self.pending,
            decoded: self.decoded,
            silence: self.silence,
            interleaved: Vec::new(),
            position: self.position,
        }
    }

    /// The track that is read, as described at the current place.
    pub const fn track(&self) -> &Track {
        &self.track
    }

    /// Damage found so far.
    pub fn problems(&mut self) -> &Problems {
        self.problems.append(&mut self.demuxer.take_problems());
        &self.problems
    }

    /// The next interleaved samples, `None` at the end. Blocks are never empty, and each one may have another specification.
    pub fn next_block(&mut self) -> Result<Option<Block<'_, S>>> {
        let mut interleaved = std::mem::take(&mut self.interleaved);
        interleaved.clear();
        let block = self.next_native()?.map(|block| {
            block.samples.interleave(&mut interleaved);
            (block.samples.spec(), block.position)
        });
        self.interleaved = interleaved;
        Ok(block.map(|(spec, position)| Block {
            samples: &self.interleaved,
            spec,
            position,
        }))
    }

    /// Like [`Self::next_block`], but exactly what the codec produced.
    pub fn next_native(&mut self) -> Result<Option<NativeBlock<'_>>> {
        // Silence in the place of missing sound may last for hours without any packet.
        self.control.cancel.check()?;
        while self.pending.silence == 0 && !self.pending.decoded {
            if !self.read_packet()? {
                return Ok(None);
            }
        }
        let position = self.position;
        let samples = if self.pending.silence > 0 {
            let len = self.pending.silence.min(SILENCE_BLOCK);
            self.pending.silence -= len;
            self.silence.fill_silence(self.spec, len as usize);
            &self.silence
        } else {
            self.pending.decoded = false;
            &self.decoded
        };
        self.position += samples.len() as u64;
        Ok(Some(NativeBlock { samples, position }))
    }

    /// Goes to an exact sample; the next block starts with it. Places behind the end are the end.
    pub fn seek(&mut self, sample: u64) -> Result<()> {
        let samples = self
            .track
            .samples
            .filter(|_| self.demuxer.format().tells_exact_length());
        let target = sample.min(samples.unwrap_or(u64::MAX)).min(i64::MAX as u64);
        // Before 0 come packets that only prepare the decoder.
        let start = target.cast_signed() - i64::from(self.decoder.preroll());
        let time = self.track.time_base.ticks_of_samples(start, self.track.sample_rate);
        self.demuxer.seek(self.track.id, time)?;
        self.decoder.reset();
        self.timeline.seek(target);
        self.pending = Pending::default();
        self.position = target;
        Ok(())
    }

    /// Goes to the sample nearest to a time.
    pub fn seek_to_time(&mut self, time: Duration) -> Result<()> {
        self.seek(time_to_samples(time, self.track.sample_rate))
    }

    /// Decodes one packet into `pending`; false at the end.
    fn read_packet(&mut self) -> Result<bool> {
        self.control.cancel.check()?;
        self.collect_container_problems()?;
        let packet = match self.demuxer.next_packet() {
            Ok(Some(packet)) if packet.track == self.track.id => packet,
            Ok(Some(_)) => return Ok(true),
            Ok(None) => {
                self.collect_container_problems()?;
                return Ok(false);
            }
            Err(error) => {
                self.decoder.reset();
                let problem = Problem::of_container(&error);
                return note_damage(&mut self.problems, error, problem, self.strict);
            }
        };
        if let Some(track) = &packet.new_track {
            if !self.decoder_is_own {
                let what = "changing parameters with a decoder of the application";
                return Err(Error::unsupported(what).at_offset(packet.offset));
            }
            self.decoder = codecs::open(track, &self.control)?;
            self.timeline.change_rate(self.track.sample_rate, track.sample_rate);
            self.track = (**track).clone();
        }

        let base = self.track.time_base;
        let rate = self.track.sample_rate;
        let mut span = Span {
            time: packet.time.map(|time| base.to_samples(time, rate)),
            len: 0,
            trim: packet.trim,
            tolerance: tolerance(&self.track),
        };
        let expected_len = packet.duration.map_or(0, |ticks| {
            base.to_samples(i64::try_from(ticks).unwrap_or(i64::MAX), rate)
        });
        let time = packet.time.map(|time| base.to_time(time, rate));
        let result = self.decoder.decode(&packet, &mut self.decoded);
        let end = packet.offset.saturating_add(packet.data.len() as u64);
        self.control.report(end, self.demuxer.source_size());

        match result {
            Ok(()) => {
                self.spec = self.decoded.spec();
                span.len = self.decoded.len();
                self.hand_over_decoded(span);
            }
            Err(error) => {
                let error = error.or_at_time(time);
                let problem = Problem::new(ProblemKind::Sound, &error).in_track(self.track.id);
                note_damage(&mut self.problems, error, problem, self.strict)?;
                span.len = usize::try_from(expected_len).unwrap_or(0);
                self.hand_over_silence(span);
            }
        }
        Ok(true)
    }

    fn hand_over_decoded(&mut self, span: Span) {
        let placement = self.timeline.place(span);
        self.decoded.trim(placement.drop_start, placement.drop_end);
        self.pending = Pending {
            silence: placement.silence,
            decoded: !self.decoded.is_empty(),
        };
        self.go_to(placement.position);
    }

    fn hand_over_silence(&mut self, span: Span) {
        let span = Span {
            len: span.len.min(self.timeline.silence_left()),
            ..span
        };
        let placement = self.timeline.place(span);
        let lost = span.len - (placement.drop_start + placement.drop_end).min(span.len);
        self.timeline.use_silence(lost as u64);
        self.pending = Pending {
            silence: placement.silence + lost as u64,
            decoded: false,
        };
        self.go_to(placement.position);
    }

    fn go_to(&mut self, position: u64) {
        if self.pending.silence > 0 || self.pending.decoded {
            self.position = position;
        }
    }

    fn collect_container_problems(&mut self) -> Result<()> {
        let mut found = self.demuxer.take_problems();
        let first = found
            .listed()
            .first()
            .filter(|_| self.strict)
            .map(|problem| Error::damaged(problem.message.clone(), problem.offset.unwrap_or_default()));
        self.problems.append(&mut found);
        first.map_or(Ok(()), Err)
    }
}

/// Times in units longer than a sample are rounded, maybe twice on their way into the file.
fn tolerance(track: &Track) -> u64 {
    match track.time_base.to_samples(1, track.sample_rate).unsigned_abs() {
        0 | 1 => 0,
        samples_per_tick => 2 * samples_per_tick,
    }
}

/// Notes damage and says to go on; everything else, and all damage in strict mode, stays an error.
fn note_damage(problems: &mut Problems, error: Error, problem: Problem, strict: bool) -> Result<bool> {
    if strict || !error.is_damage() {
        return Err(error);
    }
    problems.push(problem);
    Ok(true)
}
