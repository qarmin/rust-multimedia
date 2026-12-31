//! The description of a stream of MPEG-4 in a new file.

use super::assembly::write_full_box;

// `objectTypeIndication`, ISO/IEC 14496-1 section 7.2.6.6
pub(super) const AAC: u8 = 0x40;
pub(super) const MPEG4_VIDEO: u8 = 0x20;
pub(super) const MPEG1: u8 = 0x6B;
pub(super) const MPEG2: u8 = 0x69;

fn write_descriptor(out: &mut Vec<u8>, tag: u8, content: &[u8]) {
    const GROUPS: [u32; 3] = [21, 14, 7];
    const MORE: u32 = 0x80;
    const VALUE: u32 = 0x7F;
    let length = content.len() as u32;
    out.push(tag);
    out.extend(GROUPS.map(|shift| (length >> shift & VALUE | MORE) as u8));
    out.push((length & VALUE) as u8);
    out.extend_from_slice(content);
}

/// `esds` of ISO/IEC 14496-14 section 5.6.
pub(super) fn write_stream(out: &mut Vec<u8>, object_type: u8, config: &[u8]) {
    const STREAM: u8 = 3;
    const DECODER: u8 = 4;
    const SETTINGS: u8 = 5;
    const SYNC: u8 = 6;
    const PREDEFINED_FOR_MP4: u8 = 2;
    /// With the reserved bit behind it.
    const PICTURES: u8 = 4 << 2 | 1;
    const SOUND: u8 = 5 << 2 | 1;
    /// The buffer and the two bit rates.
    const UNKNOWN: [u8; 11] = [0; 11];
    let kind = if object_type == MPEG4_VIDEO { PICTURES } else { SOUND };
    let mut decoder = vec![object_type, kind];
    decoder.extend(UNKNOWN);
    if !config.is_empty() {
        write_descriptor(&mut decoder, SETTINGS, config);
    }
    // no number and no flags
    let mut stream = vec![0; 3];
    write_descriptor(&mut stream, DECODER, &decoder);
    write_descriptor(&mut stream, SYNC, &[PREDEFINED_FOR_MP4]);
    write_full_box(out, *b"esds", 0, |out| write_descriptor(out, STREAM, &stream));
}
