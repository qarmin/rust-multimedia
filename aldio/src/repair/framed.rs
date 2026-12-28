//! Sound in a container that is repaired like a bare file, because its frames tell their length themselves.

use super::{Changes, RepairOptions};
use crate::{containers::pieces::Kind, error::Result, input::Input, output::Output};

/// Repairs the sound of a container like a bare file of its codec.
pub(super) fn write_frames(
    kind: Kind,
    input: Input<'_>,
    out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    match kind {
        #[cfg(feature = "mp3")]
        Kind::Mpeg => super::mpeg::write(input, 0, out, options, changes),
        #[cfg(feature = "aac")]
        Kind::Adts => super::adts::write(input, 0, out, options, changes),
        #[cfg(feature = "ac3")]
        Kind::Ac3 => super::bare::write_ac3(input, 0, out, options, changes),
        #[cfg(feature = "dts")]
        Kind::Dts => super::dts::write(input, 0, out, options, changes),
        #[cfg(all(feature = "truehd", feature = "mpegps"))]
        Kind::TrueHd => super::bare::write_truehd(input, 0, out, options, changes),
        #[cfg(all(feature = "aac", feature = "mpegts"))]
        Kind::Latm => super::ts_packets::write(input, kind, out, options, changes),
        #[cfg(all(feature = "opus", feature = "mpegts"))]
        Kind::Opus(_) => super::ts_packets::write(input, kind, out, options, changes),
        #[cfg(all(feature = "pcm", feature = "mpegts"))]
        Kind::BluRayPcm | Kind::StudioPcm => super::ts_packets::write(input, kind, out, options, changes),
        #[cfg(not(all(
            feature = "mp3",
            feature = "aac",
            feature = "ac3",
            feature = "dts",
            any(all(feature = "opus", feature = "pcm"), not(feature = "mpegts")),
            any(feature = "truehd", not(feature = "mpegps"))
        )))]
        _ => {
            drop((input, out));
            let _ = (options, changes);
            Err(crate::Error::unsupported(
                "the codec of the sound is not part of this build",
            ))
        }
    }
}

/// Repairs WAV with frames of MPEG audio, AC-3, DTS or AAC in ADTS. Returns the input when the file has something else.
#[cfg(feature = "wav")]
pub(super) fn write_wav<'a>(
    mut input: Input<'a>,
    start: u64,
    out: &mut Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<Option<Input<'a>>> {
    use super::{Change, ChangeKind};
    use crate::containers::{resize::copy_with_new_sound, wav};

    let Some((kind, file)) = wav::read_framed(&mut input, start)? else {
        return Ok(Some(input));
    };
    let place = file.start;
    let mut of_sound = Changes::default();
    copy_with_new_sound(&mut input, start, file, out, |sound, out| {
        write_frames(kind, sound, out, options, &mut of_sound).map(|()| None)
    })?;
    if of_sound.count() == 0 {
        of_sound.push(Change::new(ChangeKind::SizesCorrected, Some(0)));
    }
    changes.append_moved(of_sound, |offset| place + offset);
    out.flush()?;
    Ok(None)
}
