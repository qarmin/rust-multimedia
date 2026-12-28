mod block;
mod rates;
mod timeline;

use alloc::{boxed::Box, vec::Vec};
use core::time::Duration;
#[cfg(feature = "std")]
use std::path::Path;

pub use self::block::{Block, NativeBlock};
use self::{
    block::{Pending, Piece, Postponed},
    rates::{Made, Rates},
    timeline::{Span, Timeline},
};
use crate::{
    codecs::{self, Decoder},
    containers::{self, Demuxer},
    control::Control,
    error::{Error, ErrorKind, Result},
    media::{Packet, Track},
    problem::{Problem, ProblemKind, Problems},
    samples::{AudioBuffer, AudioSpec, Concealer, MixDown, Mixer, Sample, time_to_samples},
    source::Source,
};

const SILENCE_BLOCK: u64 = 4096;

#[derive(Debug, Clone, Default)]
pub struct ReaderOptions {
    pub control: Control,
    /// [`Track::id`] of the track to read, the first one by default.
    pub track: Option<u32>,
    /// Return the first damage as an error instead of going on with silence in its place.
    pub strict: bool,
    /// Do not cut off the delay and padding of the encoder. Positions, also those of [`AudioReader::seek`], then count from the first sample of the delay, but [`Track::samples`] stays without both. In files of several streams one after another a seek only knows the delay of the first one.
    pub keep_delay: bool,
    /// Makes stereo or mono of the blocks of [`AudioReader::next_block`], and with it of [`crate::decode`]. [`AudioReader::next_native`] always returns all channels.
    pub mix: Option<MixDown>,
    /// Samples per second of the blocks of [`AudioReader::next_block`], made by a [`crate::samples::Resampler`] behind [`Self::mix`] by way of `f32`; `None` keeps those of the file. [`Block::position`] then counts new samples, while [`AudioReader::seek`] and [`AudioReader::track`] go on to speak of those of the file. [`AudioReader::next_native`] always returns the sound of the file, but behind a seek it begins some samples earlier, because the filter needs them.
    pub sample_rate: Option<u32>,
    /// Let the sound go on through short gaps in the blocks of [`AudioReader::next_block`]: its last period is repeated in the place of damaged or missing sound and fades away within 60 ms. Copies of lost sound, which Opus can have in the next packet, are played instead. The damage is noted all the same, and [`AudioReader::next_native`] always returns silence.
    pub conceal: bool,
    /// Leave out the gains with which films in AC-3 and E-AC-3 ask players to make loud sound quieter and quiet sound louder. This also changes the samples of [`AudioReader::next_native`] and hashes of the sound.
    pub full_range: bool,
}

/// Makes a decoder of the application for a track.
type MakeDecoder<'a> = Box<dyn FnMut(&Track) -> Result<Box<dyn Decoder>> + Send + 'a>;

/// Where another decoder comes from when the parameters change on the way.
enum Decoders<'a> {
    Own,
    /// There is only the one of the application.
    Given,
    Made(MakeDecoder<'a>),
}

/// Decodes one track of a file block by block.
///
/// The delay and padding of the encoder are cut off unless [`ReaderOptions::keep_delay`] is set, sound that is damaged or missing is replaced by silence of the same length and noted in [`Self::problems`]. The first third of a damaged frame of AC-3 is played when its own checksum is right. Nothing is appended when a file ends too early.
pub struct AudioReader<'a, S = f32> {
    demuxer: Box<dyn Demuxer + 'a>,
    decoder: Box<dyn Decoder + 'a>,
    decoders: Decoders<'a>,
    track: Track,
    control: Control,
    strict: bool,
    full_range: bool,
    /// The concealer cannot be asked, because it is taken out while blocks are made.
    conceals: bool,
    keeps_delay: bool,
    timeline: Timeline,
    problems: Problems,
    /// Specification of the last decoded sound, before that the announced one.
    spec: AudioSpec,
    pending: Pending,
    postponed: Postponed,
    /// Read before its turn, see [`Self::is_only_late`].
    ahead: Option<Result<Option<Packet<'static>>>>,
    decoded: AudioBuffer,
    silence: AudioBuffer,
    /// Lost sound of which the next packet had a copy.
    copy: AudioBuffer,
    interleaved: Vec<S>,
    mixer: Mixer,
    concealer: Concealer,
    rates: Rates,
    position: u64,
}

#[cfg(feature = "std")]
impl AudioReader<'static> {
    /// Reads the first track of a file as `f32`; [`Self::into_samples`] changes the type.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::new(crate::FileSource::open(path)?, &ReaderOptions::default())
    }
}

impl<'a> AudioReader<'a> {
    pub fn new(source: impl Source + 'a, options: &ReaderOptions) -> Result<Self> {
        Self::with_demuxer(containers::open(source, &options.control)?, options)
    }

    pub fn with_demuxer(demuxer: Box<dyn Demuxer + 'a>, options: &ReaderOptions) -> Result<Self> {
        let track = choose_track(&*demuxer, options.track)?;
        let decoder = codecs::open(&track, &options.control)?;
        Self::assemble(demuxer, decoder, track, options)
    }

    /// Uses a decoder that is not part of the library. When the parameters change on the way, as in chained Ogg, reading ends with an error; [`Self::with_decoders`] goes on.
    pub fn with_decoder(
        demuxer: Box<dyn Demuxer + 'a>,
        decoder: Box<dyn Decoder + 'a>,
        options: &ReaderOptions,
    ) -> Result<Self> {
        let track = choose_track(&*demuxer, options.track)?;
        Ok(Self {
            decoders: Decoders::Given,
            ..Self::assemble(demuxer, decoder, track, options)?
        })
    }

    /// Uses decoders that `make` makes, one for the track and another one whenever its parameters change. It may call [`codecs::open`] for the codecs that it leaves to the library.
    pub fn with_decoders(
        demuxer: Box<dyn Demuxer + 'a>,
        mut make: impl FnMut(&Track) -> Result<Box<dyn Decoder>> + Send + 'a,
        options: &ReaderOptions,
    ) -> Result<Self> {
        let track = choose_track(&*demuxer, options.track)?;
        let decoder = make(&track)?;
        Ok(Self {
            decoders: Decoders::Made(Box::new(make)),
            ..Self::assemble(demuxer, decoder, track, options)?
        })
    }

    fn assemble(
        demuxer: Box<dyn Demuxer + 'a>,
        mut decoder: Box<dyn Decoder + 'a>,
        track: Track,
        options: &ReaderOptions,
    ) -> Result<Self> {
        decoder.set_full_range(options.full_range);
        let max_silence = time_to_samples(options.control.limits.max_silence, track.sample_rate);
        Ok(Self {
            demuxer,
            decoder,
            decoders: Decoders::Own,
            spec: track.spec(),
            track,
            control: options.control.clone(),
            strict: options.strict,
            full_range: options.full_range,
            conceals: options.conceal,
            keeps_delay: options.keep_delay,
            timeline: Timeline::new(max_silence, options.keep_delay),
            problems: Problems::default(),
            pending: Pending::default(),
            postponed: Postponed::default(),
            ahead: None,
            decoded: AudioBuffer::default(),
            silence: AudioBuffer::default(),
            copy: AudioBuffer::default(),
            interleaved: Vec::new(),
            mixer: Mixer::new(options.mix.clone()),
            concealer: Concealer::new(options.conceal),
            rates: Rates::new(options.sample_rate)?,
            position: 0,
        })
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
            decoders: self.decoders,
            track: self.track,
            control: self.control,
            strict: self.strict,
            full_range: self.full_range,
            conceals: self.conceals,
            keeps_delay: self.keeps_delay,
            timeline: self.timeline,
            problems: self.problems,
            spec: self.spec,
            pending: self.pending,
            postponed: self.postponed,
            ahead: self.ahead,
            decoded: self.decoded,
            silence: self.silence,
            copy: self.copy,
            interleaved: Vec::new(),
            mixer: self.mixer,
            concealer: self.concealer,
            rates: self.rates,
            position: self.position,
        }
    }

    /// The track that is read, as described at the current place.
    pub const fn track(&self) -> &Track {
        &self.track
    }

    /// What the blocks of [`Self::next_block`] are like at the current place, after mixing and at the wanted sample rate.
    pub fn block_spec(&self) -> AudioSpec {
        self.rates.spec_of(self.mixer.spec_of(self.spec))
    }

    /// Damage found so far.
    pub fn problems(&mut self) -> &Problems {
        self.problems.append(&mut self.demuxer.take_problems());
        &self.problems
    }

    /// The next interleaved samples, `None` at the end. Blocks are never empty, and each one may have another specification.
    pub fn next_block(&mut self) -> Result<Option<Block<'_, S>>> {
        if self.rates.is_wanted() {
            return self.next_resampled();
        }
        let mut interleaved = core::mem::take(&mut self.interleaved);
        interleaved.clear();
        let mut mixer = core::mem::take(&mut self.mixer);
        let mut concealer = core::mem::take(&mut self.concealer);
        let block = self.next_piece(true).and_then(|piece| {
            let Some(Piece { block, is_lost }) = piece else {
                return Ok(None);
            };
            let samples = mixer.mix(block.samples)?;
            samples.interleave(&mut interleaved);
            concealer.pass(&mut interleaved, samples.spec(), is_lost);
            Ok(Some((samples.spec(), block.position)))
        });
        self.interleaved = interleaved;
        self.mixer = mixer;
        self.concealer = concealer;
        Ok(block?.map(|(spec, position)| Block {
            samples: &self.interleaved,
            spec,
            position,
        }))
    }

    fn next_resampled(&mut self) -> Result<Option<Block<'_, S>>> {
        let mut rates = core::mem::take(&mut self.rates);
        let mut mixer = core::mem::take(&mut self.mixer);
        let mut concealer = core::mem::take(&mut self.concealer);
        let made = self.resample(&mut rates, &mut mixer, &mut concealer);
        self.rates = rates;
        self.mixer = mixer;
        self.concealer = concealer;
        let Some(Made {
            samples,
            spec,
            position,
        }) = made?
        else {
            return Ok(None);
        };
        self.interleaved.clear();
        self.interleaved.extend(samples.into_iter().map(S::from_f32));
        Ok(Some(Block {
            samples: &self.interleaved,
            spec,
            position,
        }))
    }

    fn resample(&mut self, rates: &mut Rates, mixer: &mut Mixer, concealer: &mut Concealer) -> Result<Option<Made>> {
        loop {
            if let Some(made) = rates.next_ready() {
                return Ok(Some(made));
            }
            if let Some(Piece { block, is_lost }) = self.next_piece(true)? {
                rates.push(mixer.mix(block.samples)?, block.position, concealer, is_lost)?;
            } else if !rates.finish() {
                return Ok(None);
            }
        }
    }

    /// Like [`Self::next_block`], but exactly what the codec produced.
    pub fn next_native(&mut self) -> Result<Option<NativeBlock<'_>>> {
        Ok(self.next_piece(false)?.map(|piece| piece.block))
    }

    /// Without `with_copies` there is silence in their place too.
    fn next_piece(&mut self, with_copies: bool) -> Result<Option<Piece<'_>>> {
        // Silence in the place of missing sound may last for hours without any packet.
        self.control.cancel.check()?;
        while self.pending.is_empty() {
            if !self.read_packet()? {
                return Ok(None);
            }
        }
        let position = self.position;
        if self.pending.silence == 0 && self.pending.copy && !with_copies {
            self.pending.silence = self.copy.len() as u64;
            self.pending.copy = false;
        }
        let is_lost = self.pending.silence > 0;
        let samples = if is_lost {
            let len = self.pending.silence.min(SILENCE_BLOCK);
            self.pending.silence -= len;
            self.silence.fill_silence(self.spec, len as usize);
            &self.silence
        } else if self.pending.copy {
            self.pending.copy = false;
            &self.copy
        } else {
            self.pending.decoded = false;
            &self.decoded
        };
        self.position += samples.len() as u64;
        Ok(Some(Piece {
            block: NativeBlock { samples, position },
            is_lost,
        }))
    }

    /// Goes to an exact sample of the file; the next block starts with it, or with the first one behind it at another sample rate. Places behind the end are the end.
    pub fn seek(&mut self, sample: u64) -> Result<()> {
        let sample = self.rates.seek(sample, self.track.sample_rate);
        let samples = self
            .track
            .samples
            .filter(|_| !self.keeps_delay && self.demuxer.format().tells_exact_length());
        // Only the first packet tells how long the delay is.
        while self.timeline.delay().is_none() && self.read_packet()? {}
        let delay = self.timeline.delay().unwrap_or(0);
        let target = sample.min(samples.unwrap_or(u64::MAX)).min(i64::MAX as u64);
        // Before 0 come packets that only prepare the decoder.
        let start = (target.cast_signed() - i64::from(self.decoder.preroll())).saturating_sub(delay);
        let time = self.track.time_base.ticks_of_samples(start, self.track.sample_rate);
        self.demuxer.seek(self.track.id, time)?;
        self.decoder.reset();
        self.concealer.reset();
        self.timeline.seek(target);
        self.pending = Pending::default();
        self.postponed = Postponed::default();
        self.ahead = None;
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
        let source_size = self.demuxer.source_size();
        let format = self.demuxer.format();
        let mut packet = match self.ahead.take().unwrap_or_else(|| self.demuxer.next_packet()) {
            Ok(Some(packet)) if packet.track == self.track.id => packet,
            Ok(Some(_)) => return Ok(true),
            Ok(None) => {
                self.collect_container_problems()?;
                return Ok(self.hand_over_postponed());
            }
            Err(error) => {
                self.decoder.reset();
                let problem = Problem::of_container(&error);
                return note_damage(&mut self.problems, error, problem, self.strict);
            }
        };
        if packet.new_track.is_some() && self.postponed.silence > 0 {
            // That silence counts in samples of the old rate.
            self.ahead = Some(Ok(Some(packet.into_owned())));
            return Ok(self.hand_over_postponed());
        }
        if let Some(track) = &packet.new_track {
            self.decoder = match &mut self.decoders {
                Decoders::Own => codecs::open(track, &self.control)?,
                Decoders::Given => {
                    let what = "changing parameters with a single decoder of the application";
                    return Err(Error::unsupported(what).at_offset(packet.offset));
                }
                Decoders::Made(make) => make(track)?,
            };
            self.decoder.set_full_range(self.full_range);
            self.timeline.change_rate(self.track.sample_rate, track.sample_rate);
            self.track = (**track).clone();
            // Silence in the place of a damaged packet already has the new form.
            self.spec = self.track.spec();
        }

        let base = self.track.time_base;
        let rate = self.track.sample_rate;
        let expected_len = packet.duration.map_or(0, |ticks| {
            base.to_samples(i64::try_from(ticks).unwrap_or(i64::MAX), rate)
        });
        let wavering = format.wavering(self.track.codec, expected_len.unsigned_abs(), rate);
        let tolerance = tolerance(&self.track);
        let mut span = Span {
            time: packet.time.map(|time| base.to_samples(time, rate)),
            len: 0,
            trim: packet.trim,
            tolerance: tolerance.max(wavering),
            may_be_early: tolerance.max(wavering) > 0,
        };
        if self.timeline.is_missing_before(span) {
            packet = packet.into_owned();
            let end = span.time.unwrap_or(0).saturating_add(expected_len);
            if self.is_only_late(span, end)? {
                span.time = None;
            }
        }
        let time = packet.time.map(|time| base.to_time(time, rate));
        let packet_end = span.time.map(|time| time.saturating_add(expected_len));
        let is_after_loss = self.postponed.silence > 0 || self.timeline.is_missing_before(span);
        let has_copy = self.conceals
            && is_after_loss
            // What is wrong with the packet comes to light when it is decoded.
            && self.decoder.recover(&packet, &mut self.copy).unwrap_or(false);
        let result = match packet_end.map_or(0, |end| self.timeline.unwanted_behind(end)) {
            0 => self.decoder.decode(&packet, &mut self.decoded),
            ahead => self.decoder.prepare(&packet, &mut self.decoded, ahead),
        };
        let end = packet.offset.saturating_add(packet.data.len() as u64);
        self.control.report(end, source_size);

        match result {
            Ok(()) => {
                self.spec = self.decoded.spec();
                span.len = self.decoded.len();
                self.hand_over_decoded(span, has_copy);
            }
            Err(error) => {
                let error = error.or_at_time(time);
                let problem = Problem::new(ProblemKind::Sound, &error).in_track(self.track.id);
                note_damage(&mut self.problems, error, problem, self.strict)?;
                span.len = usize::try_from(expected_len).unwrap_or(0);
                // The concealer needs to know where sound is lost, which a part of a packet does not tell.
                let is_saved = !self.conceals && self.decoder.salvage(&packet, &mut self.decoded);
                if is_saved && self.decoded.len() == span.len {
                    self.spec = self.decoded.spec();
                    self.hand_over_decoded(span, has_copy);
                } else {
                    self.hand_over_silence(span);
                }
            }
        }
        Ok(true)
    }

    /// Whether the packet behind a gap has a wrong time: then the one that follows it goes on where there would be no gap. Reads that one.
    fn is_only_late(&mut self, span: Span, end: i64) -> Result<bool> {
        let gap = self.timeline.missing_before(span);
        let next = loop {
            self.control.cancel.check()?;
            match self.demuxer.next_packet() {
                Ok(Some(packet)) if packet.track != self.track.id => {}
                Ok(packet) => break Ok(packet.map(Packet::into_owned)),
                Err(error) => break Err(error),
            }
        };
        let time = match &next {
            Ok(Some(packet)) if packet.new_track.is_none() => packet.time,
            _ => None,
        };
        self.ahead = Some(next);
        let rate = self.track.sample_rate;
        let middle = end.saturating_sub_unsigned(gap / 2);
        Ok(time.is_some_and(|time| self.track.time_base.to_samples(time, rate) < middle))
    }

    fn hand_over_decoded(&mut self, span: Span, has_copy: bool) {
        let placement = self.timeline.place(span);
        self.decoded.trim(placement.drop_start, placement.drop_end);
        self.postponed.add(placement.silence, placement.position);
        let Postponed { silence, position } = core::mem::take(&mut self.postponed);
        let copied = if has_copy {
            let len = self.copy.len();
            self.copy.trim(len.saturating_sub(silence as usize), 0);
            self.copy.len()
        } else {
            0
        };
        self.pending = Pending {
            silence: silence - copied as u64,
            copy: copied > 0,
            decoded: !self.decoded.is_empty(),
        };
        self.go_to(position);
    }

    fn hand_over_silence(&mut self, span: Span) {
        let span = Span {
            len: span.len.min(self.timeline.silence_left()),
            ..span
        };
        let placement = self.timeline.place(span);
        let lost = span.len - (placement.drop_start + placement.drop_end).min(span.len);
        self.timeline.use_silence(lost as u64);
        self.postponed.add(placement.silence + lost as u64, placement.position);
        // The next packet may have a copy of the sound.
        if !self.conceals {
            self.hand_over_postponed();
        }
    }

    /// False when no silence waits.
    fn hand_over_postponed(&mut self) -> bool {
        let Postponed { silence, position } = core::mem::take(&mut self.postponed);
        self.pending = Pending {
            silence,
            ..Pending::default()
        };
        self.go_to(position);
        silence > 0
    }

    fn go_to(&mut self, position: u64) {
        if !self.pending.is_empty() {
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
