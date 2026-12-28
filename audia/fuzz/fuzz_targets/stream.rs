//! Plays any container from a source that only goes forward and hands out few bytes at once.
#![no_main]

use std::io::{self, Read};

use audia::{AudioReader, ReaderOptions, StreamSource};
use libfuzzer_sys::fuzz_target;

const MOST_BYTES: usize = 1500;

struct Drops<'a>(&'a [u8]);

impl Read for Drops<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let len = out.len().min(MOST_BYTES);
        self.0.read(&mut out[..len])
    }
}

fuzz_target!(|data: &[u8]| {
    let options = ReaderOptions {
        control: audia_fuzz::control(),
        ..ReaderOptions::default()
    };
    let Ok(mut reader) = AudioReader::new(StreamSource::new(Drops(data)), &options) else {
        return;
    };
    while let Ok(Some(block)) = reader.next_block() {
        assert!(!block.samples.is_empty());
    }

    let Ok(mut reader) = AudioReader::new(StreamSource::new(Drops(data)), &options) else {
        return;
    };
    for sample in [10_000, 0] {
        let sample = sample.min(reader.track().samples.unwrap_or(u64::MAX));
        if reader.seek(sample).is_ok() {
            drop(reader.next_block().map(|block| block.is_some()));
        }
    }
});
