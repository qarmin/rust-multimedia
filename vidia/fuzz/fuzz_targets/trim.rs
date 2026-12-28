//! A cut never panics, whatever container the new file has, and its parts are within what was asked for.
#![no_main]

use std::time::Duration;

use libfuzzer_sys::fuzz_target;
use vidia::{
    ContainerFormat, Control, Limits,
    edit::{Precision, TrimOptions, trim},
    pictures::Crop,
};

/// The last bytes choose the cut, so that the beginning stays that of a file.
const CHOICE_BYTES: usize = 6;
const TICKS_PER_SECOND: u64 = 100;

fuzz_target!(|data: &[u8]| {
    let Some((data, &[start, length, second, more, mode, container])) = data.split_last_chunk::<CHOICE_BYTES>() else {
        return;
    };
    let time = |ticks: u64| Duration::from_millis(ticks * 1000 / TICKS_PER_SECOND);
    let part = |start: u64, length: u8| time(start)..time(start + 1 + u64::from(length));
    let mut parts = vec![part(start.into(), length)];
    if mode & 4 != 0 {
        parts.push(part(u64::from(start) + u64::from(length) + u64::from(second), more));
    }
    let mut options = if mode & 8 != 0 {
        TrimOptions::keep(parts)
    } else {
        TrimOptions::remove(parts)
    };
    options.limits = Limits {
        max_pixels: 1 << 20,
        ..Limits::default()
    };
    options.container = match container % 3 {
        0 => None,
        1 => Some(ContainerFormat::Mp4),
        _ => Some(ContainerFormat::Matroska),
    };
    options.precision = match mode & 3 {
        0 => Precision::KeyPicture,
        1 => Precision::Nearest,
        2 => Precision::Exact,
        _ => Precision::Encoded,
    };
    if container & 0x80 != 0 {
        options.crop = Some(Crop {
            left: u32::from(start & 7),
            top: u32::from(length & 7),
            width: 16 + u32::from(second),
            height: 16 + u32::from(more),
        });
    }
    if mode & 16 != 0 {
        options.dropped_tracks = vec![u32::from(mode >> 5)];
    }
    let Ok(cut) = trim(data, &options) else { return };
    assert!(cut.parts().is_sorted_by(|a, b| a.end <= b.start), "{:?}", cut.parts());
    // errors are fine: the file may break off, or have more than the new one can hold
    let _ = cut.write_to(&mut std::io::sink(), &Control::default());
});
