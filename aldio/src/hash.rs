//! Hashes of the sound of a file, whatever tags it carries.
//!
//! [`coded`] is taken over the packets as they are in the file: equal for files that differ only in their tags or in their container. [`decoded`] is taken over the samples: equal also for different lossless codecs, and for a FLAC file the same as the MD5 that it carries.

use alloc::{string::ToString, vec::Vec};
use core::fmt;

use md5::{Digest, Md5};

use crate::{
    containers,
    control::PIECE_BYTES,
    error::{Error, ErrorKind, Result},
    problem::{Problem, Problems},
    reader::{AudioReader, ReaderOptions, choose_track},
    samples::AudioSpec,
    source::Source,
};

/// An MD5, shown as hexadecimal digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct SoundHash(pub [u8; 16]);

impl fmt::Display for SoundHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hashed {
    pub hash: SoundHash,
    /// The hash knows nothing about the rate and the channels, so files with equal hashes sound the same only when these are equal, too.
    pub spec: AudioSpec,
    /// Bytes that were hashed.
    pub bytes: u64,
    /// Damage that was passed over. The hash of a damaged file is of little use.
    pub problems: Problems,
}

impl Hashed {
    fn new(md5: Md5, spec: AudioSpec, bytes: u64, problems: Problems) -> Self {
        Self {
            hash: SoundHash(md5.finalize().into()),
            spec,
            bytes,
            problems,
        }
    }
}

/// Hashes the coded sound of a track without decoding it.
pub fn coded(source: impl Source, options: &ReaderOptions) -> Result<Hashed> {
    let mut demuxer = containers::open(source, &options.control)?;
    let track = choose_track(&*demuxer, options.track)?;
    let size = demuxer.source_size();
    let mut md5 = Md5::new();
    let mut bytes = 0;
    let mut problems = Problems::default();
    loop {
        match demuxer.next_packet() {
            Ok(Some(packet)) if packet.track == track.id => {
                for piece in packet.data.chunks(PIECE_BYTES) {
                    options.control.cancel.check()?;
                    md5.update(piece);
                }
                bytes += packet.data.len() as u64;
                options.control.report(packet.offset + packet.data.len() as u64, size);
            }
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(error) if error.is_damage() && !options.strict => problems.push(Problem::of_container(&error)),
            Err(error) => return Err(error),
        }
    }
    problems.append(&mut demuxer.take_problems());
    if options.strict
        && let Some(problem) = problems.listed().first()
    {
        return Err(Error::new(ErrorKind::Damaged, problem.to_string()));
    }
    Ok(Hashed::new(md5, track.spec(), bytes, problems))
}

/// Hashes the native samples of a track in the form of [`crate::samples::AudioBuffer::write_bytes`], without the delay and padding of the encoder.
pub fn decoded(source: impl Source, options: &ReaderOptions) -> Result<Hashed> {
    let mut reader = AudioReader::new(source, options)?;
    let mut spec = None;
    let mut md5 = Md5::new();
    let mut bytes = 0;
    let mut buffer = Vec::new();
    while let Some(block) = reader.next_native()? {
        spec.get_or_insert(block.samples.spec());
        buffer.clear();
        block.samples.write_bytes(&mut buffer);
        md5.update(&buffer);
        bytes += buffer.len() as u64;
    }
    let spec = spec.unwrap_or_else(|| reader.track().spec());
    Ok(Hashed::new(md5, spec, bytes, reader.problems().clone()))
}
