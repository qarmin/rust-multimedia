//! Whether the packets that stay can be decoded from the first one on.

use super::{Answer, Run, stand_ins};
use crate::{
    check,
    codecs::{Missing, Prelude, Restart, Segmenter},
    error::Result,
    media::{Packet, Track},
    repair::{
        RepairOptions,
        salvage::{Beginning, Judgement, name},
    },
};

/// Whether no picture comes out of the packets that stay, which without any settings is no error of any of them.
pub(super) fn shows_nothing(
    track: &Track,
    packets: &[Packet<'_>],
    judgement: &Judgement,
    options: &RepairOptions,
) -> Result<bool> {
    let mut decoder = Run::start(track, options, &Prelude::default())?.decoder;
    let mut kept = 0;
    let mut segmenter = Segmenter::new(track);
    for packet in packets {
        if judgement.fate(packet).is_none() {
            segmenter.observe(packet);
            continue;
        }
        options.control.check()?;
        if kept == 0
            && let Some(settings) = segmenter.known().packet(track)
        {
            let _known = decoder.send(&settings);
        }
        kept += 1;
        let _judged = decoder.send(packet);
        if decoder.skip() {
            return Ok(false);
        }
    }
    let _judged = decoder.flush();
    Ok(kept >= check::LEAST_WITH_A_PICTURE && !decoder.skip())
}

pub(super) fn has_whole_beginning(track: &Track, beginning: &Beginning, options: &RepairOptions) -> Result<bool> {
    let mut run = Run::start(track, options, &Prelude::default())?;
    let packet = Packet {
        track: track.id,
        offset: beginning.offset,
        pts: None,
        dts: None,
        key: true,
        new_config: None,
        data: beginning.data.as_slice().into(),
    };
    Ok(run.accepts(&packet)? == Answer::Good)
}

/// Whether the packets that stay decode without any settings that were lost in front of them.
pub(super) fn stands_alone(
    track: &Track,
    packets: &[Packet<'_>],
    judgement: &Judgement,
    options: &RepairOptions,
) -> Result<bool> {
    let mut run = Run::start(track, options, &Prelude::default())?;
    for packet in packets.iter().filter(|packet| judgement.fate(packet).is_some()) {
        let stand_in = judgement.stand_ins.get(&name(packet));
        let packet = stand_ins::with_data(packet, stand_in.map_or(&packet.data, |data| data));
        if run.accepts(&packet)? != Answer::Good {
            return Ok(false);
        }
    }
    Ok(run.accepts_end()? == Answer::Good)
}

/// The first packet that stays, when it has to take over settings that only the packets lost in front of it had.
pub(super) fn beginning(track: &Track, packets: &[Packet<'_>], judgement: &Judgement) -> Option<Beginning> {
    if !track.codec_config.is_empty() {
        return None;
    }
    let mut segmenter = Segmenter::new(track);
    for packet in packets {
        if judgement.fate(packet).is_none() {
            segmenter.observe(packet);
            continue;
        }
        let settings = segmenter.known().data;
        if settings.is_empty() {
            return None;
        }
        let missing = Missing {
            data: &settings,
            ..Missing::default()
        };
        return Some(Beginning {
            offset: packet.offset,
            data: Restart::new(track).data(packet, missing)?,
        });
    }
    None
}
