//! Files whose start or description of the tracks is lost.

use super::write_new;
use crate::{
    containers::matroska::{MatroskaDemuxer, chain, headless::Headless},
    error::{Error, Result},
    input::Input,
    output::Output,
    repair::{Changes, RepairOptions},
};

/// Whether the file still tells what its tracks are.
pub(in crate::repair) fn is_described(input: &mut Input<'_>, start: u64) -> Result<bool> {
    match MatroskaDemuxer::open(input.lend(), start) {
        Err(error) if error.is_damage() => Ok(false),
        Err(error) => Err(error),
        Ok(_) => Ok(true),
    }
}

/// Like [`write`] for a file whose start or description of the tracks is lost. The packets have to tell how they are coded.
pub(in crate::repair) fn write_headless(
    mut input: Input<'_>,
    start: u64,
    out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let missing = || Error::damaged("the file has no block of sound", start);
    let from = chain::find_blocks(&mut input, start)?.ok_or_else(missing)?;
    let Headless { file, others } = Headless::new(input, from)?;
    let old_place = file.old_place();
    let mut of_rest = Changes::default();
    let input = Input::new(Box::new(file), options.control.clone());
    let mut demuxer = MatroskaDemuxer::open(input, 0)?;
    demuxer.pass_over(others);
    write_new((demuxer, false), out, options, &mut of_rest)?;
    changes.append_moved(of_rest, old_place);
    Ok(())
}
