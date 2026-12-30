//! Time scales and durations. The same time is told by the headers of the movie, of the track and of its media, by the table of durations and
//! by the edits, so a damaged one of them stands out.

use super::{
    super::{
        boxes::{FourCc, be32, kind},
        sample_entry::{HANDLER_SOUND, HANDLER_VIDEO},
    },
    Damage, Node,
    tables::differs_in_a_byte,
};

const TABLES: [FourCc; 3] = [kind::MDIA, kind::MINF, kind::STBL];
const DEFAULT_SCALE: u32 = 1000;
/// Two durations that differ by a larger part are not the same.
const TOLERANCE: f64 = 0.005;

/// Where a header of version 0 or 1 has a field.
const fn place(versions: [usize; 2], version: u8) -> usize {
    if version == 0 { versions[0] } else { versions[1] }
}

const SCALE_AT: [usize; 2] = [12, 20];
const TICKS_AT: [usize; 2] = [16, 24];
const TRACK_TICKS_AT: [usize; 2] = [20, 28];

fn version(header: &Node<'_>) -> u8 {
    header.bytes().first().copied().unwrap_or(0)
}

fn scale(header: &Node<'_>) -> Option<u32> {
    header.field(place(SCALE_AT, version(header)))
}

/// `None` also when it is not known.
fn ticks(header: &Node<'_>, places: [usize; 2]) -> Option<u64> {
    let at = place(places, version(header));
    let ticks = if version(header) == 0 {
        header.field(at).filter(|&ticks| ticks != u32::MAX).map(u64::from)
    } else {
        let bytes = header.bytes().get(at..)?.first_chunk()?;
        Some(u64::from_be_bytes(*bytes)).filter(|&ticks| ticks != u64::MAX)
    };
    ticks.filter(|&ticks| ticks > 0)
}

fn set_ticks(header: &mut Node<'_>, places: [usize; 2], ticks: u64) {
    let at = place(places, version(header));
    if version(header) == 0 {
        header.set(at, &u32::try_from(ticks).unwrap_or(u32::MAX).to_be_bytes());
    } else {
        header.set(at, &ticks.to_be_bytes());
    }
}

fn seconds(ticks: u64, scale: u32) -> f64 {
    ticks as f64 / f64::from(scale.max(1))
}

/// Whether two durations are the same but for rounding to ticks of a coarse clock.
fn is_near(a: f64, b: f64, coarse: u32) -> bool {
    (a - b).abs() <= a.max(b) * TOLERANCE + 2.0 / f64::from(coarse.max(1))
}

/// All values that damage of a single byte may have made this one from.
fn variants(value: u32) -> impl Iterator<Item = u32> {
    let bytes = value.to_be_bytes();
    let all = (0..4).flat_map(move |place| {
        (0..=u8::MAX).map(move |byte| {
            let mut bytes = bytes;
            if let Some(changed) = bytes.get_mut(place) {
                *changed = byte;
            }
            u32::from_be_bytes(bytes)
        })
    });
    all.filter(move |&variant| variant != value && variant > 0)
}

/// Whether so many ticks a second make a rate of pictures that cameras and programs use.
fn is_usual_rate(scale: u32, ticks: u32) -> bool {
    const HIGHEST: f64 = 480.0;
    /// Every whole number up to here is a likely rate, above only the multiples of some.
    const COMMON: f64 = 60.0;
    const STEPS: [u32; 3] = [10, 12, 25];
    const NTSC: f64 = 1001.0 / 1000.0;
    const PRECISION: f64 = 2e-4;
    let rate = f64::from(scale) / f64::from(ticks.max(1));
    [rate, rate * 2.0, rate * NTSC, 1.0 / rate]
        .into_iter()
        .map(|rate| (rate, rate.round() as u32))
        .filter(|(rate, _)| (0.99..=HIGHEST).contains(rate))
        .filter(|&(rate, whole)| rate <= COMMON + 1.0 || STEPS.iter().any(|&step| whole.is_multiple_of(step)))
        .any(|(rate, whole)| (rate - f64::from(whole)).abs() < rate * PRECISION)
}

pub(super) fn new_movie_header() -> Node<'static> {
    const LENGTH: usize = 100;
    const ONE: u32 = 1 << 16;
    let mut header = Node::leaf(kind::MVHD, vec![0; LENGTH]);
    header.set(place(SCALE_AT, 0), &DEFAULT_SCALE.to_be_bytes());
    header.set(20, &ONE.to_be_bytes());
    header.set(24, &[1, 0]);
    write_matrix(&mut header, 36);
    header.set(96, &u32::MAX.to_be_bytes());
    header
}

fn write_matrix(header: &mut Node<'_>, at: usize) {
    const ONE: u32 = 1 << 16;
    const LAST: u32 = 1 << 30;
    for (place, value) in [(0, ONE), (16, ONE), (32, LAST)] {
        header.set(at + place, &value.to_be_bytes());
    }
}

/// `tkhd` of a track that lost it; the turning of the picture is lost with it.
fn new_track_header(track: &Node<'_>, id: u32) -> Node<'static> {
    const LENGTH: usize = 84;
    const SHOWN: [u8; 4] = [0, 0, 0, 7];
    const SIZE_IN_ENTRY: usize = 8 + 8 + 24;
    let mut header = Node::leaf(kind::TKHD, vec![0; LENGTH]);
    header.set(0, &SHOWN);
    header.set(12, &id.to_be_bytes());
    write_matrix(&mut header, 40);
    let size = track
        .at(&TABLES)
        .and_then(|tables| tables.child(kind::STSD)?.field(SIZE_IN_ENTRY));
    if let Some(size) = size.filter(|_| handler(track) == Some(HANDLER_VIDEO)) {
        header.set(76, &(size & 0xFFFF_0000).to_be_bytes());
        header.set(80, &(size << 16).to_be_bytes());
    } else {
        header.set(36, &[1, 0]);
    }
    header
}

fn handler(track: &Node<'_>) -> Option<FourCc> {
    let hdlr = track.at(&[kind::MDIA, kind::HDLR])?;
    hdlr.bytes().get(8..)?.first_chunk().copied()
}

/// What the tables say about the times of a track.
struct Timing {
    /// Runs of samples and how long each of them lasts.
    runs: Vec<(u32, u32)>,
    is_video: bool,
    /// Of the sound, as its description tells.
    sample_rate: Option<u32>,
}

impl Timing {
    fn read(track: &Node<'_>) -> Option<Self> {
        const RATE_IN_ENTRY: usize = 8 + 8 + 24;
        let tables = track.at(&TABLES)?;
        let (runs, _) = tables.child(kind::STTS)?.bytes().get(8..)?.as_chunks::<8>();
        let field = |run: &[u8; 8], at| be32(run, at).unwrap_or(0);
        let handler = handler(track);
        let rate = tables.child(kind::STSD)?.field(RATE_IN_ENTRY).map(|fixed| fixed >> 16);
        Some(Self {
            runs: runs.iter().map(|run| (field(run, 0), field(run, 4))).collect(),
            is_video: handler == Some(HANDLER_VIDEO),
            sample_rate: rate.filter(|&rate| rate > 0 && handler == Some(HANDLER_SOUND)),
        })
    }

    fn ticks(&self) -> u64 {
        let all = self
            .runs
            .iter()
            .map(|&(count, ticks)| u64::from(count) * u64::from(ticks));
        all.fold(0, u64::saturating_add)
    }

    /// The duration that most samples have, `None` when they are too few to tell.
    fn usual_ticks(&self) -> Option<u32> {
        const LEAST_SAMPLES: u32 = 3;
        let samples: u64 = self.runs.iter().map(|&(count, _)| u64::from(count)).sum();
        let is_most = |count: u32| count >= LEAST_SAMPLES && u64::from(count) >= samples / 2;
        let most = self.runs.iter().max_by_key(|(count, _)| *count);
        most.filter(|(count, _)| is_most(*count)).map(|&(_, ticks)| ticks)
    }

    fn is_usual(&self, scale: u32) -> bool {
        match self.sample_rate {
            Some(rate) => scale == rate,
            None => self.is_video && self.usual_ticks().is_some_and(|ticks| is_usual_rate(scale, ticks)),
        }
    }
}

pub(super) fn mend(movie: &mut Node<'_>, damage: &mut Damage) {
    add_track_headers(movie, damage);
    // the times of fragments stand elsewhere
    if movie.child(kind::MVEX).is_some() {
        return;
    }
    mend_movie_scale(movie, damage);
    let Some(movie_scale) = movie.child(kind::MVHD).and_then(scale) else {
        return;
    };
    for track in movie.children_mut().iter_mut().filter(|node| node.kind == kind::TRAK) {
        add_media_header(track, movie_scale, damage);
        mend_media_scale(track, movie_scale, damage);
        mend_durations(track, movie_scale, damage);
        mend_edit(track, movie_scale, damage);
    }
}

fn add_track_headers(movie: &mut Node<'_>, damage: &mut Damage) {
    let id_of = |track: &Node<'_>| {
        let header = track.child(kind::TKHD)?;
        header.field(place([12, 20], version(header)))
    };
    let mut used: Vec<_> = movie.children().iter().filter_map(id_of).collect();
    let movie_scale = movie.child(kind::MVHD).and_then(scale).unwrap_or(DEFAULT_SCALE);
    for (number, track) in movie
        .children_mut()
        .iter_mut()
        .filter(|node| node.kind == kind::TRAK)
        .enumerate()
    {
        // QuickTime files have tracks of empty boxes
        let is_empty = track.at(&TABLES).is_none_or(|tables| tables.children().is_empty());
        if track.child(kind::TKHD).is_some() || is_empty {
            continue;
        }
        let place_of_track = number as u32 + 1;
        let id = [place_of_track]
            .into_iter()
            .chain(1..=used.len() as u32 + 1)
            .find(|id| !used.contains(id));
        let id = id.unwrap_or(place_of_track);
        used.push(id);
        let mut header = new_track_header(track, id);
        let media = track.at(&[kind::MDIA, kind::MDHD]);
        let length = media.and_then(|media| Some(seconds(ticks(media, TICKS_AT)?, scale(media)?)));
        let length = length.map_or(0, |length| (length * f64::from(movie_scale)).round() as u64);
        set_ticks(&mut header, TRACK_TICKS_AT, length);
        track.put_in_front(header);
        damage.note("moov box: a track without a header");
    }
}

/// How long a track lasts, as its own boxes tell in different ways.
struct Lengths {
    /// In ticks of its media. The header counts what the pictures wait for as well, and the edits leave it out.
    media: Vec<u64>,
    /// In ticks of the movie.
    shown: u64,
}

impl Lengths {
    fn read(track: &Node<'_>) -> Option<Self> {
        const FIRST_START: [usize; 2] = [12, 20];
        let header = track.at(&[kind::MDIA, kind::MDHD])?;
        let total = Timing::read(track).map(|timing| timing.ticks());
        let edits = track.at(&[kind::EDTS, kind::ELST]);
        let hidden = edits
            .and_then(|edits| edits.field(place(FIRST_START, version(edits))))
            .unwrap_or(0);
        let whole = [ticks(header, TICKS_AT), total]
            .into_iter()
            .flatten()
            .filter(|&ticks| ticks > 0);
        let media: Vec<_> = whole
            .flat_map(|whole| [Some(whole), whole.checked_sub(u64::from(hidden))])
            .flatten()
            .collect();
        Some(Self {
            media,
            shown: ticks(track.child(kind::TKHD)?, TRACK_TICKS_AT)?,
        })
    }

    fn agree(&self, media_scale: u32, movie_scale: u32) -> bool {
        let shown = seconds(self.shown, movie_scale);
        let mut media = self.media.iter().map(|&ticks| seconds(ticks, media_scale));
        media.any(|media| is_near(media, shown, movie_scale))
    }
}

fn media_scale(track: &Node<'_>) -> Option<u32> {
    track.at(&[kind::MDIA, kind::MDHD]).and_then(scale)
}

fn mend_movie_scale(movie: &mut Node<'_>, damage: &mut Damage) {
    const USUAL_STEP: u32 = 100;
    let Some(told) = movie.child(kind::MVHD).and_then(scale) else {
        return;
    };
    let tracks = movie
        .children()
        .iter()
        .filter_map(|track| Lengths::read(track).zip(media_scale(track)));
    let tracks: Vec<_> = tracks.collect();
    let agrees = |scale: u32| {
        tracks
            .iter()
            .filter(|(lengths, media)| lengths.agree(*media, scale))
            .count()
    };
    let is_usual = |scale: &u32| scale.is_multiple_of(USUAL_STEP);
    if tracks.is_empty() || agrees(told) > 0 || is_usual(&told) && told > 0 {
        return;
    }
    let right = variants(told)
        .filter(is_usual)
        .find(|&scale| agrees(scale) == tracks.len());
    if let Some((right, header)) = right.zip(movie.child_mut(kind::MVHD)) {
        header.set(place(SCALE_AT, version(header)), &right.to_be_bytes());
        damage.note("mvhd box: a wrong time scale");
    }
}

/// `mdhd` of a track that lost it, from how long the track lasts.
fn add_media_header(track: &mut Node<'_>, movie_scale: u32, damage: &mut Damage) {
    const LENGTH: usize = 24;
    /// `und`
    const NO_LANGUAGE: [u8; 2] = [0x55, 0xC4];
    if track.at(&[kind::MDIA, kind::MDHD]).is_some() {
        return;
    }
    let Some(timing) = Timing::read(track) else { return };
    let shown = track.child(kind::TKHD).and_then(|header| ticks(header, TRACK_TICKS_AT));
    let guessed = shown
        .map(|shown| timing.ticks() as f64 / seconds(shown, movie_scale))
        .map(|scale| scale.round() as u32);
    let near = guessed.and_then(|guessed| {
        let reach = guessed / 100;
        let near = guessed.saturating_sub(reach)..=guessed.saturating_add(reach);
        near.filter(|&scale| timing.is_usual(scale))
            .min_by_key(|scale| scale.abs_diff(guessed))
    });
    let Some(scale) = timing.sample_rate.or(near).or(guessed).filter(|&scale| scale > 0) else {
        return;
    };
    let mut header = Node::leaf(kind::MDHD, vec![0; LENGTH]);
    header.set(place(SCALE_AT, 0), &scale.to_be_bytes());
    header.set(20, &NO_LANGUAGE);
    set_ticks(&mut header, TICKS_AT, timing.ticks());
    if let Some(mdia) = track.child_mut(kind::MDIA) {
        mdia.put_in_front(header);
        damage.note("moov box: a track without a time scale");
    }
}

fn mend_media_scale(track: &mut Node<'_>, movie_scale: u32, damage: &mut Damage) {
    let found = || {
        let timing = Timing::read(track)?;
        let lengths = Lengths::read(track)?;
        let told = media_scale(track)?;
        let agrees = |scale: u32| lengths.agree(scale, movie_scale);
        // else a duration is wrong and not the scale
        let (least, most) = (lengths.media.iter().min()?, lengths.media.iter().max()?);
        if most - least > most / 4 {
            return None;
        }
        if agrees(told) || timing.is_usual(told) {
            return None;
        }
        variants(told)
            .filter(|&scale| agrees(scale))
            .find(|&scale| timing.is_usual(scale))
    };
    let Some(right) = found() else { return };
    if let Some(media) = track.at_mut(&[kind::MDIA, kind::MDHD]) {
        media.set(place(SCALE_AT, version(media)), &right.to_be_bytes());
        damage.note("mdhd box: a wrong time scale");
    }
}

/// Corrects the length of the samples of one run when that makes all of them last as long as the header of the track says.
fn mend_durations(track: &mut Node<'_>, movie_scale: u32, damage: &mut Damage) {
    /// Part of the whole duration from which on a difference is no sloppiness of a muxer.
    const LEAST_ERROR: f64 = 0.05;
    let found = || {
        let timing = Timing::read(track)?;
        let header = track.at(&[kind::MDIA, kind::MDHD])?;
        let (scale, announced) = (scale(header)?, ticks(header, TICKS_AT)?);
        let shown = seconds(ticks(track.child(kind::TKHD)?, TRACK_TICKS_AT)?, movie_scale);
        timing.usual_ticks()?;
        let total = timing.ticks();
        let is_off = |right: f64| (seconds(total, scale) - right).abs() > right * LEAST_ERROR;
        if !is_off(shown) || !is_off(seconds(announced, scale)) {
            return None;
        }
        let runs = || timing.runs.iter().enumerate();
        let longest = runs().max_by_key(|(_, (count, ticks))| u64::from(*count) * u64::from(*ticks))?;
        let most = runs().max_by_key(|(_, (count, _))| *count)?;
        [longest, most].into_iter().find_map(|(run, &(count, told))| {
            let others = total.checked_sub(u64::from(count) * u64::from(told))?;
            let is_right = |&right: &u32| {
                let total = others.saturating_add(u64::from(count) * u64::from(right));
                let is_near = is_near(seconds(total, scale), shown, movie_scale);
                (is_near || total == announced) && (!timing.is_video || most.0 != run || is_usual_rate(scale, right))
            };
            Some((run, variants(told).find(is_right)?))
        })
    };
    let Some((run, right)) = found() else { return };
    if let Some(times) = track.at_mut(&TABLES).and_then(|tables| tables.child_mut(kind::STTS)) {
        times.set(8 + run * 8 + 4, &right.to_be_bytes());
        damage.note("sample table: samples of a wrong duration");
    }
}

/// The least time from decoding a picture until it is shown.
fn first_shown(track: &Node<'_>) -> Option<u32> {
    let (runs, _) = track.at(&TABLES)?.child(kind::CTTS)?.bytes().get(8..)?.as_chunks::<8>();
    runs.first().and_then(|run| be32(run, 4))
}

/// Corrects the only edit when it hides the whole track or shows far less than the header of the track says.
fn mend_edit(track: &mut Node<'_>, movie_scale: u32, damage: &mut Damage) {
    const ONE_EDIT: u32 = 1;
    const FRONT: usize = 8;
    let found = || {
        let edits = track.at(&[kind::EDTS, kind::ELST])?;
        let media = track.at(&[kind::MDIA, kind::MDHD])?;
        let (media_scale, whole) = (scale(media)?, ticks(media, TICKS_AT)?);
        let shown = ticks(track.child(kind::TKHD)?, TRACK_TICKS_AT)?;
        if edits.field(4) != Some(ONE_EDIT) {
            return None;
        }
        let wide = version(edits) == 1;
        let field = |number: usize| {
            if wide {
                // only the low half: a file that needs the other one is hardly ever seen
                (edits.field(FRONT + number * 8) == Some(0)).then(|| edits.field(FRONT + number * 8 + 4))?
            } else {
                edits.field(FRONT + number * 4)
            }
        };
        let at = |number: usize| FRONT + if wide { number * 8 + 4 } else { number * 4 };
        let length = seconds(shown, movie_scale);
        let total = Timing::read(track)?.ticks();
        let is_whole = |from: u32| {
            let rest = total.max(whole).saturating_sub(u64::from(from));
            is_near(seconds(rest, media_scale), length, movie_scale)
        };
        // a little less is how a program leaves out the last picture
        let is_far = |told: u32| u64::from(told).abs_diff(shown) > shown / 4;
        if let Some(told) = field(0)
            && is_far(told)
            && let Ok(right) = u32::try_from(shown)
            && differs_in_a_byte(told, right)
        {
            return Some((at(0), right));
        }
        let first = first_shown(track).unwrap_or(0);
        let end = total.max(whole).saturating_add(u64::from(first));
        let from = field(1).filter(|&from| u64::from(from) >= end && from != u32::MAX)?;
        let first = Some(first).filter(|&first| differs_in_a_byte(first, from));
        let likely = || variants(from).filter(|&right| is_whole(right)).min();
        let is_video = handler(track) == Some(HANDLER_VIDEO);
        Some((at(1), first.or_else(likely).or(is_video.then_some(0))?))
    };
    let Some((at, right)) = found() else { return };
    if let Some(edits) = track.at_mut(&[kind::EDTS, kind::ELST]) {
        edits.set(at, &right.to_be_bytes());
        damage.note("elst box: an edit that hides the track");
    }
}
