//! Copies all whole chunks of AVI, those with pictures too, and writes sizes, lengths and the index anew. Damaged packets of the sound become silent.

use std::{borrow::Cow, collections::BTreeMap, ops::Range};

use super::{
    Change, ChangeKind, Changes, DamagedSound, RepairOptions,
    framed::write_frames,
    in_place::{self, Parts},
    silencer::Silencer,
};
#[cfg(feature = "mp3")]
use crate::{
    codecs::mpeg::{header::FrameHeader, rewrite},
    containers::mpeg::shortened,
};
use crate::{
    containers::{
        self, ContainerFormat,
        avi::{
            self,
            layout::Layout,
            refill::{AviSound, Refill},
            writer::AviWriter,
        },
        pieces::Kind,
    },
    error::{Error, ErrorKind, Result},
    input::Input,
    media::{Packet, Track, Trim},
    output::Output,
};

/// Silent chunks for the first stream of sound, by their length.
struct Silence {
    silent_byte: Option<u8>,
    /// For codecs whose frames are chunks of their own, with the track.
    silencer: Option<(Silencer, Track)>,
    /// A chunk of every length that is there.
    models: BTreeMap<u64, u64>,
    made: BTreeMap<u64, Option<Vec<u8>>>,
}

impl Silence {
    /// Longer chunks hold many frames.
    const MOST_BYTES: u64 = 1 << 16;
    const MOST_MODELS: usize = 1 << 12;

    fn new(input: &mut Input<'_>, start: u64, layout: &Layout) -> Result<Self> {
        let track = match containers::open_with_media(ContainerFormat::Avi, input.lend(), start) {
            Ok((demuxer, _)) => demuxer.tracks().first().cloned(),
            Err(error) if matches!(error.kind(), ErrorKind::Cancelled | ErrorKind::Io) => return Err(error),
            Err(_) => None,
        };
        let silent_byte = track.as_ref().and_then(|track| avi::lost::silent_byte(track.codec));
        let mut models = BTreeMap::new();
        if silent_byte.is_none() {
            for place in layout.sound_places() {
                if models.len() < Self::MOST_MODELS {
                    models.entry(place.end - place.start).or_insert(place.start);
                }
            }
        }
        let silencer = track.and_then(|track| Some((Silencer::new(&track, ContainerFormat::Avi)?, track)));
        Ok(Self {
            silent_byte,
            silencer,
            models,
            made: BTreeMap::new(),
        })
    }

    /// `None` when the codec has no silence of this length.
    fn of(&mut self, input: &mut Input<'_>, bytes: u64) -> Result<Option<&[u8]>> {
        if !self.made.contains_key(&bytes) {
            let silent = self.make(input, bytes)?;
            self.made.insert(bytes, silent);
        }
        Ok(self.made.get(&bytes).and_then(Option::as_deref))
    }

    fn make(&mut self, input: &mut Input<'_>, bytes: u64) -> Result<Option<Vec<u8>>> {
        if bytes > input.size() {
            return Ok(None);
        }
        if let Some(byte) = self.silent_byte {
            return Ok(Some(vec![byte; bytes as usize]));
        }
        // Another length does as well, because frames tell their own.
        let model = self
            .models
            .range(bytes..)
            .next()
            .or_else(|| self.models.iter().next_back());
        let (Some((silencer, track)), Some((&bytes, &place))) = (&mut self.silencer, model) else {
            return Ok(None);
        };
        if bytes > Self::MOST_BYTES {
            return Ok(None);
        }
        let data = input.exactly(place, bytes as usize, "a chunk")?;
        let packet = Packet {
            track: track.id,
            offset: place,
            time: None,
            duration: None,
            trim: Trim::default(),
            new_track: None,
            data: data.into(),
        };
        if !silencer.is_whole(&packet.data) {
            return Ok(None);
        }
        silencer.went_on(&packet);
        Ok(silencer.silence(track, &packet))
    }
}

/// Frames of layer III begin with bytes in front of them, which may be lost.
struct Needs {
    /// `None` for other codecs, whose frames stand alone.
    has_right_checksums: Option<bool>,
    /// Bytes for later frames since the last loss. `None` when nothing was lost shortly before.
    kept: Option<usize>,
}

impl Needs {
    fn new(silencer: Option<&(Silencer, Track)>) -> Self {
        Self {
            has_right_checksums: silencer.and_then(|(silencer, _)| match silencer {
                #[cfg(feature = "mp3")]
                Silencer::Mpeg(decoder) => Some(decoder.trusts_checksums()),
                _ => None,
            }),
            kept: None,
        }
    }

    fn lose(&mut self) {
        self.kept = self.has_right_checksums.map(|_| 0);
    }

    /// A silent frame for one whose start is lost.
    #[cfg_attr(
        not(feature = "mp3"),
        expect(
            unused_variables,
            clippy::needless_pass_by_ref_mut,
            clippy::unnecessary_wraps,
            clippy::unused_self,
            reason = "frames of other codecs stand alone"
        )
    )]
    fn silence_without_start(&mut self, input: &mut Input<'_>, place: Range<u64>) -> Result<Option<Vec<u8>>> {
        #[cfg(feature = "mp3")]
        if let Some(kept) = self.kept
            && let Some(has_right_checksums) = self.has_right_checksums
        {
            /// Of the field that tells how far back a frame begins.
            const MOST_BACK: usize = 511;
            const MOST_BYTES: u64 = 1 << 12;
            let bytes = place.end - place.start;
            let mut frame = input.take(place.start, bytes.min(MOST_BYTES) as usize, "a chunk")?;
            let header = FrameHeader::parse(&frame);
            let Some(header) = header.filter(|header| header.frame_bytes(None) == usize::try_from(bytes).ok()) else {
                return Ok(None);
            };
            let is_short = rewrite::back(header, &frame) > kept;
            let kept = kept + rewrite::sound_bytes(header, &frame);
            self.kept = (kept < MOST_BACK).then_some(kept);
            if is_short {
                rewrite::silence(header, &mut frame, has_right_checksums);
                return Ok(Some(frame));
            }
        }
        Ok(None)
    }
}

/// New first chunks for streams of MP3 with one frame in each chunk whose first frame tells a length that is not there any more, by their place.
#[cfg(feature = "mp3")]
fn shorter_descriptions(input: &mut Input<'_>, layout: &Layout) -> Result<BTreeMap<u64, Vec<u8>>> {
    const MOST_BYTES: u64 = 1 << 12;
    let mut streams = BTreeMap::<_, Vec<Range<u64>>>::new();
    for chunk in layout.chunks.iter().filter(|chunk| chunk.has_sound()) {
        let place = chunk.place();
        if !place.is_empty() {
            streams.entry(chunk.stream()).or_default().push(place);
        }
    }
    let mut descriptions = BTreeMap::new();
    for places in streams.values() {
        // some programs put zeros in the place of silence in front
        let mut silent = 0;
        while let Some(place) = places.get(silent)
            && input
                .up_to(place.start, FrameHeader::BYTES)?
                .iter()
                .all(|&byte| byte == 0)
        {
            silent += 1;
        }
        let Some((first, others)) = places.get(silent..).and_then(<[_]>::split_first) else {
            continue;
        };
        let bytes = first.end - first.start;
        if bytes > MOST_BYTES {
            continue;
        }
        let frame = input.exactly(first.start, bytes as usize, "a chunk")?;
        let is_one = FrameHeader::parse(frame).is_some_and(|header| header.frame_bytes(None) == Some(frame.len()));
        let sizes = others.iter().map(|place| place.end - place.start);
        if let Some(description) = is_one.then(|| shortened(frame, sizes)).flatten() {
            descriptions.insert(first.start, description);
        }
    }
    Ok(descriptions)
}

pub(super) fn write(
    mut input: Input<'_>,
    start: u64,
    mut out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let mut layout = Layout::read(&mut input, start)?;
    if layout.chunks.is_empty() {
        return Err(Error::new(ErrorKind::Damaged, "no chunk of the file is whole"));
    }
    let parts = if layout.has_one_sound() {
        Parts::Joined
    } else {
        Parts::Apart
    };
    let is_whole = layout.damage.is_empty() && layout.has_right_size;
    if options.damaged_sound == DamagedSound::Silence && layout.has_one_sound() {
        let first = options.pass(&mut input, 0, 2);
        if is_whole && in_place::write_if_enough(ContainerFormat::Avi, &mut input, start, &mut out, &first, changes)? {
            return Ok(());
        }
        let sound = AviSound::read(&mut input, start, &layout)?;
        if let Some(sound) = sound.filter(|sound| !matches!(sound.kind(), Kind::Dts)) {
            let options = options.pass(&mut input, 1, 2);
            return write_stream(&sound, layout, input, start, out, &options, changes);
        }
    }
    if is_whole {
        return in_place::write((ContainerFormat::Avi, parts), input, start, out, options, changes);
    }
    let mut input = in_place::patched((ContainerFormat::Avi, parts), input, start, options, changes)?;
    let mut silence = Silence::new(&mut input, start, &layout)?;
    let can_silence = options.damaged_sound == DamagedSound::Silence && layout.has_one_sound();
    if can_silence {
        layout.insert_lost(&mut input, |input, bytes| Ok(silence.of(input, bytes)?.is_some()))?;
    }
    let kind = if layout.chunks.iter().any(|chunk| chunk.lost_bytes().is_some()) {
        ChangeKind::ForeignBytesRemoved
    } else {
        ChangeKind::Removed
    };
    for &place in &layout.damage {
        changes.push(Change::new(kind, Some(place)));
    }
    if !layout.has_right_size {
        changes.push(Change::new(ChangeKind::SizesCorrected, Some(start)));
    }
    changes.push(Change::new(ChangeKind::TablesRewritten, None));
    let mut writer = AviWriter::new(out, &layout.updated_descriptions())?;
    writer.copy_all(&mut input, &layout.front)?;
    writer.begin_movie()?;
    #[cfg(feature = "mp3")]
    let mut descriptions = shorter_descriptions(&mut input, &layout)?;
    let mut needs = Needs::new(silence.silencer.as_ref());
    let mut damage = layout.damage.iter().peekable();
    for &chunk in &layout.chunks {
        options.control.cancel.check()?;
        let place = chunk.place();
        #[cfg(feature = "mp3")]
        if let Some(description) = descriptions.remove(&place.start).filter(|_| chunk.has_sound()) {
            writer.replace_chunk(chunk, &description)?;
            continue;
        }
        let silent = if let Some(bytes) = chunk.lost_bytes() {
            needs.lose();
            silence.of(&mut input, bytes)?.map(Cow::Borrowed)
        } else {
            while damage.next_if(|&&damage| damage < place.start).is_some() {
                needs.lose();
            }
            let silent = if chunk.has_sound() && can_silence {
                needs.silence_without_start(&mut input, place.clone())?
            } else {
                None
            };
            if silent.is_none() {
                writer.copy_chunk(&mut input, chunk)?;
                continue;
            }
            silent.map(Cow::Owned)
        };
        if let Some(silent) = silent {
            changes.push(Change::new(ChangeKind::Silenced, Some(place.start)));
            writer.replace_chunk(chunk, &silent)?;
        }
    }
    writer.end_movie()?;
    writer.copy_all(&mut input, &layout.behind)?;
    let mut out = writer.finish(0)?;
    let size = input.size();
    out.copy(&mut input, layout.end..size)?;
    out.flush()
}

/// Repairs sound whose frames go on from chunk to chunk like a bare file and fills the chunks with it anew.
fn write_stream(
    sound: &AviSound,
    mut layout: Layout,
    mut input: Input<'_>,
    start: u64,
    out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    layout.insert_lost(&mut input, |_, _| Ok(true))?;
    for &place in &layout.damage {
        changes.push(Change::new(ChangeKind::ForeignBytesRemoved, Some(place)));
    }
    if !layout.has_right_size {
        changes.push(Change::new(ChangeKind::SizesCorrected, Some(start)));
    }
    changes.push(Change::new(ChangeKind::TablesRewritten, None));
    // Pictures would no longer fit to a shorter sound.
    let can_trim = !layout.has_pictures();
    let options = RepairOptions {
        trim_start: options.trim_start && can_trim,
        trim_end: options.trim_end && can_trim,
        ..options.clone()
    };
    let [input, mut old] = input.share();
    let mut writer = AviWriter::new(out, &layout.updated_descriptions())?;
    writer.copy_all(&mut old, &layout.front)?;
    writer.begin_movie()?;
    let mut refill = Refill::new(writer, old, &layout, sound);
    let mut of_sound = Changes::default();
    let output = Output::new(&mut refill, options.control.cancel.clone());
    write_frames(sound.kind(), sound.sound(input), output, &options, &mut of_sound)?;
    changes.append_moved(of_sound, sound.places());
    let (mut writer, mut old) = refill.finish()?;
    writer.end_movie()?;
    writer.copy_all(&mut old, &layout.behind)?;
    let mut out = writer.finish(0)?;
    let size = old.size();
    out.copy(&mut old, layout.end..size)?;
    out.flush()
}
