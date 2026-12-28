//! MPEG-TS: its sound is cut like a bare file of its codec and gets packets and tables of its own.

use super::{Cut, CutOptions};
use crate::{
    containers::{
        mpeg_ts::{TsFile, TsWriter},
        pieces::Kind,
    },
    error::Result,
    input::Input,
    output::Output,
};

pub(super) fn write(mut input: Input<'_>, start: u64, out: Output<'_>, options: &CutOptions) -> Result<Cut> {
    let file = TsFile::read_track(&mut input, start, options.track.unwrap_or(0))?;
    let codec = file.codec();
    let [input, old] = input.share();
    let place = file.places();
    let sound = file.sound(input);
    let mut writer = TsWriter::with_one(out, old, file)?;
    let output = Output::new(&mut writer, options.control.cancel.clone());
    let cut = write_sound(codec, sound, output, options).map_err(|error| match error.offset() {
        Some(offset) => error.at_offset(place(offset)),
        None => error,
    })?;
    writer.finish()?;
    Ok(cut)
}

/// `sound` has nothing but the chosen track.
pub(super) fn write_sound(codec: Kind, sound: Input<'_>, out: Output<'_>, options: &CutOptions) -> Result<Cut> {
    let options = &CutOptions {
        track: None,
        ..options.clone()
    };
    match codec {
        #[cfg(feature = "mp3")]
        Kind::Mpeg => super::mpeg::write(sound, 0, out, options, super::mpeg::NewDescription::Never),
        #[cfg(feature = "aac")]
        Kind::Adts => super::bare::write_adts(sound, 0, out, options),
        #[cfg(feature = "ac3")]
        Kind::Ac3 => super::bare::write_ac3(sound, 0, out, options),
        #[cfg(feature = "dts")]
        Kind::Dts => super::dts::write(sound, 0, out, options),
        #[cfg(all(feature = "truehd", feature = "mpegps"))]
        Kind::TrueHd => super::bare::write_truehd(sound, 0, out, options),
        #[cfg(feature = "aac")]
        Kind::Latm => super::ts_packets::write(sound, codec, out, options),
        #[cfg(feature = "opus")]
        Kind::Opus(_) => super::ts_packets::write(sound, codec, out, options),
        #[cfg(feature = "pcm")]
        Kind::BluRayPcm | Kind::StudioPcm => super::ts_packets::write(sound, codec, out, options),
        #[cfg(not(all(
            feature = "mp3",
            feature = "aac",
            feature = "ac3",
            feature = "dts",
            feature = "opus",
            feature = "pcm",
            any(feature = "truehd", not(feature = "mpegps"))
        )))]
        _ => {
            let _ = (sound, out, options);
            Err(crate::error::Error::unsupported(
                "the codec of the sound is not part of this build",
            ))
        }
    }
}
