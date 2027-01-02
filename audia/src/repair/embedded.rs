//! A file that is whole but stands behind bytes that belong to nothing, as after a failed copy. Only a repair looks for it: what is inside of another known file, such as an archive or a photo, is no sound file.

use super::RepairOptions;
use crate::{
    check::{CheckOptions, Verdict, check},
    containers::{self, DETECT_BYTES},
    control::{Cancel, Stage},
    error::Result,
    input::Input,
    source::Source,
};

/// How far the start of the file is looked for.
const SEARCHED_BYTES: u64 = 1 << 24;
const SCAN_BYTES: usize = 1 << 16;
/// Places that look like a start and are read.
const MOST_TRIED: usize = 8;
/// Enough to tell the start of a file from other bytes.
const START_BYTES: usize = 12;
const LONGEST_FILE_TYPE: u32 = 1 << 10;

/// A source from one of its bytes on.
pub(super) struct Rest<'s> {
    source: &'s mut dyn Source,
    start: u64,
}

impl<'s> Rest<'s> {
    pub(super) fn new(source: &'s mut dyn Source, start: u64) -> Self {
        Self { source, start }
    }
}

impl Source for Rest<'_> {
    fn size(&self) -> u64 {
        self.source.size().saturating_sub(self.start)
    }

    fn read_at(&mut self, offset: u64, len: usize) -> Result<&[u8]> {
        self.source.read_at(self.start.saturating_add(offset), len)
    }

    fn set_cancel(&mut self, cancel: &Cancel) {
        self.source.set_cancel(cancel);
    }
}

fn is_start(data: &[u8; START_BYTES]) -> bool {
    #[cfg(feature = "wav")]
    if containers::WAVE64_RIFF_GUID.starts_with(data) {
        return true;
    }
    let [a, b, c, d, e, f, g, h, i, j, k, l] = *data;
    match [a, b, c, d] {
        // the page with which a stream begins
        [b'O', b'g', b'g', b'S'] => e == 0 && f == 2,
        [b'R', b'I', b'F', b'F' | b'X'] | [b'R', b'F', b'6', b'4'] => [i, j, k, l] == *b"WAVE",
        [b'F', b'O', b'R', b'M'] => matches!(&[i, j, k, l], b"AIFF" | b"AIFC"),
        [b'c', b'a', b'f', b'f'] => [e, f] == [0, 1],
        [0x1a, 0x45, 0xdf, 0xa3] => true,
        size => [e, f, g, h] == *b"ftyp" && u32::from_be_bytes(size) <= LONGEST_FILE_TYPE,
    }
}

fn places(input: &mut Input<'_>) -> Result<Vec<u64>> {
    let mut places = Vec::new();
    let mut offset = 1;
    while offset < SEARCHED_BYTES && places.len() < MOST_TRIED {
        let data = input.up_to(offset, SCAN_BYTES + START_BYTES - 1)?;
        let found = data.array_windows().enumerate().filter(|(_, start)| is_start(start));
        places.extend(found.map(|(index, _)| offset + index as u64));
        if data.len() < SCAN_BYTES {
            break;
        }
        offset += SCAN_BYTES as u64;
    }
    places.truncate(MOST_TRIED);
    Ok(places)
}

/// A file inside of the source.
pub(super) struct Embedded {
    pub(super) start: u64,
    pub(super) is_damaged: bool,
}

pub(super) fn find(source: &mut dyn Source, options: &RepairOptions) -> Result<Option<Embedded>> {
    let mut input = Input::new(Box::new(&mut *source), options.control.clone());
    if containers::is_other_file(input.up_to(0, DETECT_BYTES)?) {
        return Ok(None);
    }
    let places = places(&mut input)?;
    drop(input);
    for start in places {
        let options = CheckOptions {
            control: options.control.part(Stage::Reading, 0, 1),
            ..CheckOptions::default()
        };
        let report = check(Rest::new(source, start), &options)?;
        if report.format.is_some() && report.verdict != Verdict::Unsupported {
            return Ok(Some(Embedded {
                start,
                is_damaged: report.verdict == Verdict::Damaged,
            }));
        }
    }
    Ok(None)
}
