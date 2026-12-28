//! Finds out how AAC is coded when its description is lost.

use std::borrow::Cow;

use super::{AAC_SAMPLES, MEASURED, TIME_UNITS, tag::Sound, usual_step};
use crate::{
    codecs,
    containers::listed::Entry,
    error::Result,
    input::Input,
    media::{Packet, Trim},
    samples::AudioBuffer,
};

/// The description under which the first packets make most sense. Their times tell the sample rate.
pub(super) fn guess_config(input: &mut Input<'_>, sound: Sound, entries: &[Entry]) -> Result<Option<Vec<u8>>> {
    /// Of a sample rate. Two of the usual ones differ by 8 % at least.
    const TOLERANCE: f64 = 0.03;
    let rate = usual_step(entries).map(|(_, mean)| AAC_SAMPLES as f64 * f64::from(TIME_UNITS) / mean);
    let mut samples = AudioBuffer::default();
    let mut best = (0, None);
    for (config, parsed) in codecs::aac::AacConfig::usual() {
        let is_likely = |rate: f64| (rate / f64::from(parsed.sample_rate) - 1.0).abs() < TOLERANCE;
        if !rate.is_none_or(is_likely) {
            continue;
        }
        let track = sound.track(config.to_vec(), &[]);
        let mut decoder = codecs::open(&track, input.control())?;
        let mut good = 0;
        for entry in entries.iter().take(MEASURED) {
            let data = input.exactly(entry.offset, entry.bytes as usize, "a packet")?;
            let packet = Packet {
                track: track.id,
                offset: entry.offset,
                time: None,
                duration: None,
                trim: Trim::default(),
                new_track: None,
                data: Cow::Borrowed(data),
            };
            good += usize::from(decoder.decode(&packet, &mut samples).is_ok());
        }
        if good > best.0 {
            best = (good, Some(config.to_vec()));
        }
    }
    Ok(best.1)
}
