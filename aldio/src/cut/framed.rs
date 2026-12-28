//! WAV with frames that tell their length themselves, whose sound is cut like a bare file.

use super::{Cut, CutOptions};
use crate::{
    containers::{blocks::BlockFile, pieces::Kind, resize::copy_with_new_sound},
    error::Result,
    input::Input,
    output::Output,
};

pub(super) fn write(
    kind: Kind,
    file: BlockFile,
    (mut input, start): (Input<'_>, u64),
    mut out: Output<'_>,
    options: &CutOptions,
) -> Result<Cut> {
    let mut cut = None;
    copy_with_new_sound(&mut input, start, file, &mut out, |sound, out| {
        let done = match kind {
            #[cfg(feature = "mp3")]
            Kind::Mpeg => super::mpeg::write(sound, 0, out, options, super::mpeg::NewDescription::Unusual)?,
            #[cfg(feature = "aac")]
            Kind::Adts => super::bare::write_adts(sound, 0, out, options)?,
            #[cfg(all(feature = "aac", feature = "mpegts"))]
            Kind::Latm => super::ts_packets::write(sound, kind, out, options)?,
            #[cfg(feature = "ac3")]
            Kind::Ac3 => super::bare::write_ac3(sound, 0, out, options)?,
            #[cfg(feature = "dts")]
            Kind::Dts => super::dts::write(sound, 0, out, options)?,
            #[cfg(not(all(
                feature = "mp3",
                feature = "aac",
                feature = "ac3",
                feature = "dts",
                not(feature = "mpegts")
            )))]
            _ => {
                let what = "the codec of the sound is not part of this build";
                return Err(crate::Error::unsupported(what));
            }
        };
        Ok(Some(cut.insert(done).samples()))
    })?;
    out.flush()?;
    cut.ok_or_else(super::starts_too_late)
}
