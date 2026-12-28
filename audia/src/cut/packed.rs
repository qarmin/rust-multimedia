//! WAV with sound that is packed for a digital output, of which whole bursts are copied.

use super::{
    Cut, CutOptions,
    select::{Piece, Sink, select},
};
use crate::{
    containers::{
        ContainerFormat,
        blocks::BlockFile,
        resize::copy_with_new_sound,
        wav::bursts::{Bursts, HEADER_BYTES, Packed},
    },
    error::{Error, Result},
    input::Input,
    output::Output,
    problem::Problems,
};

/// Only notes where the packets of the part lie.
#[derive(Default)]
struct Places {
    first: Option<u64>,
    last: u64,
    /// Behind the last one.
    end: u64,
}

impl Sink for Places {
    fn most_hidden(&self) -> u32 {
        0
    }

    fn hides_end(&self) -> bool {
        false
    }

    fn add(&mut self, piece: Piece<'_>) -> Result<()> {
        self.first.get_or_insert(piece.offset);
        self.last = piece.offset;
        self.end = piece.offset + piece.data.len() as u64;
        Ok(())
    }
}

pub(super) fn write(
    (file, packed, bursts): (BlockFile, Packed, Bursts),
    (mut input, start): (Input<'_>, u64),
    mut out: Output<'_>,
    options: &CutOptions,
) -> Result<Cut> {
    let starts = bursts.starts();
    let mut places = Places::default();
    let format = ContainerFormat::Wav;
    let mut demuxer = packed.open(input.lend(), format, bursts, Problems::default())?;
    let part = select(&mut *demuxer, options, &mut places)?;
    drop(demuxer);

    let burst_of = |place: u64| {
        starts
            .get(starts.partition_point(|&start| start <= place).checked_sub(1)?)
            .copied()
    };
    let first = places.first.and_then(burst_of).ok_or_else(super::starts_too_late)?;
    let last = burst_of(places.last).unwrap_or(first);
    let end = (last + packed.distance()).min(packed.sound().end);
    let is_whole =
        places.first == Some(first + HEADER_BYTES as u64) && packed.is_end_of_burst(&mut input, last, places.end)?;
    if !is_whole {
        return Err(Error::unsupported(
            "cutting inside of a burst that holds several frames",
        ));
    }
    let sound = first - file.start..end - file.start;
    copy_with_new_sound(&mut input, start, file, &mut out, |mut old, mut out| {
        out.copy(&mut old, sound)?;
        Ok(None)
    })?;
    out.flush()?;
    Ok(part.report())
}
