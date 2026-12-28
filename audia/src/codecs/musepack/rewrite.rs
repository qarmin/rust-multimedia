//! Packets of version 8 that are written anew: silent ones, and the start of others.

use alloc::{boxed::Box, vec::Vec};

use super::{
    checked,
    frame::{Bands, Noise},
    header::Form,
    sv8,
    tables::BANDS,
};
use crate::{
    bits::{BitReader, BitWriter},
    control::Cancel,
    error::{Error, Result},
};

/// The code of a value in a table, and its length.
pub(super) fn code_of(table: &[u16], value: u8) -> (u32, u32) {
    let mut place = 0_u32;
    for &entry in table {
        let [length, found] = entry.to_be_bytes();
        let length = u32::from(length);
        if found == value {
            return (place >> (16 - length), length);
        }
        place += 1 << (16 - length);
    }
    (0, 0)
}

/// Frames without a band that has sound.
pub(crate) fn silent_packet(form: Form, frames: u64, cancel: &Cancel) -> Result<Vec<u8>> {
    // As a number below this one is read, whose lowest values may have a bit less.
    let counts = u32::from(form.highest_band) + 2;
    let bits = (counts - 1).ilog2();
    let has_short_codes = (2 << bits) > counts;
    let mut writer = BitWriter::default();
    writer.push(0, bits + u32::from(!has_short_codes));
    let (same, length) = code_of(&BANDS, 0);
    for frame in 1..frames {
        cancel.check_step(frame as usize)?;
        writer.push(same, length);
    }
    Ok(writer.bytes)
}

/// Only the first frames of a packet, byte for byte as they are.
pub(crate) fn first_frames(form: Form, data: &[u8], frames: u64, offset: u64, cancel: &Cancel) -> Result<Vec<u8>> {
    let form = checked(form)?;
    let mut reader = BitReader::new(data);
    let mut state = sv8::Packet::default();
    let mut noise = Noise::new(None);
    let mut bands = Box::<Bands>::default();
    for _ in 0..frames {
        cancel.check()?;
        state
            .read(&mut reader, form, &mut noise, &mut bands)
            .map_err(|fault| Error::damaged(fault, offset))?;
        if reader.is_overrun() {
            return Err(Error::damaged("a packet of Musepack is too short", offset));
        }
    }
    let bits = reader.position();
    let mut kept = data.get(..bits.div_ceil(8)).unwrap_or(data).to_vec();
    if let Some(last) = kept.last_mut()
        && !bits.is_multiple_of(8)
    {
        *last &= 0xff << (8 - bits % 8);
    }
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silent_frames_can_be_read() {
        let cancel = Cancel::default();
        // Some of these numbers of bands have shorter codes, others not.
        for highest_band in 0..31 {
            let form = Form {
                sample_rate: 44_100,
                channels: 2,
                highest_band,
                may_join: true,
            };
            let packet = silent_packet(form, 64, &cancel).unwrap();
            let whole = first_frames(form, &packet, 64, 0, &cancel).unwrap();
            assert_eq!(whole, packet, "{highest_band}");
            assert_eq!(first_frames(form, &packet, 1, 0, &cancel).unwrap().len(), 1);
        }
    }
}
