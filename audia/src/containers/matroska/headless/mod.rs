//! Makes a new start for a file that has lost its own, or the description of its tracks.

mod guess;
mod survey;

use alloc::{collections::BTreeMap, vec, vec::Vec};

use self::{guess::Guess, survey::Survey};
use super::{
    encode::{element, id_bytes, uint},
    ids::{
        AUDIO, CHANNELS, CLUSTER, CODEC, CODEC_PRIVATE, INFO, SAMPLE_RATE, SEGMENT, TIMESTAMP, TIMESTAMP_SCALE, TRACK,
        TRACK_NUMBER, TRACK_TYPE, TRACKS,
    },
    open::DEFAULT_SCALE,
    writer::header_of_file,
};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::{
    containers::prefixed::Prefixed,
    error::{Error, Result},
    input::Input,
};

const TRACK_UID: u32 = 0x73c5;
const SOUND: u64 = 2;
/// The body of an element goes up to the next one of its kind or the end.
const UNKNOWN_SIZE: u8 = 0xff;
/// Other lengths of a tick are only believed when the usual one is far off.
const TOLERANCE: f64 = 0.05;

pub(crate) struct Headless<'a> {
    pub(crate) file: Prefixed<'a>,
    /// Numbers of the tracks whose packets do not tell what they are.
    pub(crate) others: Vec<u64>,
}

impl<'a> Headless<'a> {
    /// `from` is the place of the first cluster or block, see [`super::chain::find_blocks`].
    pub(crate) fn new(mut input: Input<'a>, from: u64) -> Result<Self> {
        let survey = Survey::new(&mut input, from)?;
        let mut sound = BTreeMap::new();
        for (&number, packets) in &survey.tracks {
            if let Some(guess) = guess::guess(&mut input, packets)? {
                sound.insert(number, guess);
            }
        }
        if sound.is_empty() {
            let what = "the start of the file is missing, and the sound does not tell how it is coded";
            return Err(Error::damaged(what, 0));
        }
        let mut start = header_of_file(false);
        start.extend(id_bytes(SEGMENT));
        start.push(UNKNOWN_SIZE);
        start.extend(element(INFO, &uint(TIMESTAMP_SCALE, scale_of(&sound))));
        let tracks: Vec<_> = sound.iter().map(|(&number, guess)| describe(number, guess)).collect();
        start.extend(element(TRACKS, &tracks.concat()));
        if survey.is_cluster_lost {
            start.extend(id_bytes(CLUSTER));
            start.push(UNKNOWN_SIZE);
            start.extend(uint(TIMESTAMP, time_of_lost_cluster(&survey, &sound)));
        }
        Ok(Self {
            file: Prefixed::new(start, input, from),
            others: survey
                .tracks
                .into_keys()
                .filter(|track| !sound.contains_key(track))
                .collect(),
        })
    }
}

fn describe(number: u64, guess: &Guess) -> Vec<u8> {
    let rate = f64::from(guess.sample_rate).to_be_bytes();
    let audio = [element(SAMPLE_RATE, &rate), uint(CHANNELS, u64::from(guess.channels))];
    let mut fields = vec![
        uint(TRACK_NUMBER, number),
        uint(TRACK_UID, number),
        uint(TRACK_TYPE, SOUND),
        element(CODEC, guess.codec),
    ];
    if !guess.config.is_empty() {
        fields.push(element(CODEC_PRIVATE, &guess.config));
    }
    fields.push(element(AUDIO, &audio.concat()));
    element(TRACK, &fields.concat())
}

/// Nanoseconds of a tick.
fn scale_of(sound: &BTreeMap<u64, Guess>) -> u64 {
    let measured = sound.values().find_map(|guess| guess.scale);
    let is_unusual = |scale: &f64| (scale / DEFAULT_SCALE as f64 - 1.0).abs() > TOLERANCE;
    measured
        .filter(is_unusual)
        .map_or(DEFAULT_SCALE, |scale| (scale.round() as u64).max(1))
}

/// The next cluster begins where this one ends.
fn time_of_lost_cluster(survey: &Survey, sound: &BTreeMap<u64, Guess>) -> u64 {
    let time = sound.iter().find_map(|(number, guess)| {
        let next = *survey.next.get(number)?;
        let last = *survey.last.get(number)?;
        Some(next.saturating_sub(last).saturating_sub(guess.step?.round() as i64))
    });
    time.and_then(|time| u64::try_from(time).ok()).unwrap_or(0)
}
