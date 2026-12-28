//! Finds out how AAC is coded when its description is lost or does not tell of HE-AAC.

use alloc::{borrow::Cow, vec::Vec};

use super::{AAC_SAMPLES, MEASURED, TIME_UNITS, tag::Sound, usual_step};
use crate::{
    codecs::{
        self,
        aac::probe::{Probe, Start},
    },
    containers::listed::Entry,
    error::Result,
    input::Input,
    media::{Packet, TimeBase, Track, Trim},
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
            let packet = packet_of(input, &track, entry)?;
            good += usize::from(decoder.decode(&packet, &mut samples).is_ok());
        }
        if good > best.0 {
            best = (good, Some(config.to_vec()));
        }
    }
    Ok(best.1)
}

fn packet_of<'i>(input: &'i mut Input<'_>, track: &Track, entry: &Entry) -> Result<Packet<'i>> {
    Ok(Packet {
        track: track.id,
        offset: entry.offset,
        time: None,
        duration: None,
        trim: Trim::default(),
        new_track: None,
        data: Cow::Borrowed(input.exactly(entry.offset, entry.bytes as usize, "a packet")?),
    })
}

/// Gives HE-AAC the rate and the channels of its output, before any time is counted in samples.
pub(super) fn correct_output(input: &mut Input<'_>, track: &mut Track, entries: &[Entry]) -> Result<()> {
    let output = match Probe::start(track) {
        Start::Plain => None,
        Start::Known(rate, channels) => Some((rate, channels)),
        Start::Open(mut probe) => {
            for entry in entries {
                match packet_of(input, track, entry) {
                    Ok(packet) => {
                        if !probe.look(&packet) {
                            break;
                        }
                    }
                    // It is found again when the file is read.
                    Err(error) if error.is_damage() => break,
                    Err(error) => return Err(error),
                }
            }
            probe.finish(track)
        }
    };
    if let Some((rate, channels)) = output {
        (track.sample_rate, track.channels) = (rate, channels);
        track.time_base = TimeBase::of_samples(rate);
    }
    Ok(())
}
