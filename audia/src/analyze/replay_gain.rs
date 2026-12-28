//! The measured gain as fields of tags.

use super::{Album, Analysis, Loudness};
use crate::{
    media::Codec,
    tags::{TagEdit, TagKey},
};

const TRACK_GAIN: &str = "REPLAYGAIN_TRACK_GAIN";
const TRACK_PEAK: &str = "REPLAYGAIN_TRACK_PEAK";
const ALBUM_GAIN: &str = "REPLAYGAIN_ALBUM_GAIN";
const ALBUM_PEAK: &str = "REPLAYGAIN_ALBUM_PEAK";
/// The fields of Opus, which RFC 7845 asks for instead of the others.
const OPUS_TRACK_GAIN: &str = "R128_TRACK_GAIN";
const OPUS_ALBUM_GAIN: &str = "R128_ALBUM_GAIN";
/// What the gains of Opus bring all music to, in LUFS.
const OPUS_LEVEL: f32 = -23.0;
/// They are whole numbers of this part of a decibel.
const OPUS_STEPS: f32 = 256.0;

/// The change of tags that writes the gain and the highest peak of a file. Without an album the fields of one are removed, because they told about an older measurement, and so is the gain of silence, which has none.
pub fn replay_gain_edit(track: &Analysis, album: Option<&Album>) -> TagEdit {
    let is_opus = track.codec == Some(Codec::Opus);
    let album_loudness = album.map(|album| album.loudness);
    let (opus, others) = (
        [
            (OPUS_TRACK_GAIN, opus_gain(&track.loudness)),
            (OPUS_ALBUM_GAIN, album_loudness.as_ref().and_then(opus_gain)),
        ],
        [
            (TRACK_GAIN, gain(&track.loudness)),
            (TRACK_PEAK, Some(peak(track.true_peak))),
            (ALBUM_GAIN, album_loudness.as_ref().and_then(gain)),
            (ALBUM_PEAK, album.map(|album| peak(album.true_peak))),
        ],
    );
    let opus = opus.into_iter().map(|(name, value)| (name, value.filter(|_| is_opus)));
    let others = others
        .into_iter()
        .map(|(name, value)| (name, value.filter(|_| !is_opus)));
    opus.chain(others).fold(TagEdit::default(), |edit, (name, value)| {
        edit.set_all(TagKey::Custom(name.to_string()), value.into_iter().collect())
    })
}

fn gain(loudness: &Loudness) -> Option<String> {
    loudness.replay_gain().map(|gain| format!("{gain:.2} dB"))
}

fn opus_gain(loudness: &Loudness) -> Option<String> {
    let gain = OPUS_LEVEL - loudness.integrated?;
    Some(((gain * OPUS_STEPS).round() as i16).to_string())
}

fn peak(peak: f32) -> String {
    format!("{peak:.6}")
}
