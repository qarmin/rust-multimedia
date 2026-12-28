//! Operations on whole sources.

use alloc::{boxed::Box, vec::Vec};

use crate::{
    containers::{self, ContainerFormat},
    control::{Control, free_elsewhere},
    error::{Error, Result},
    input::Input,
    media::Track,
    problem::Problems,
    reader::{AudioReader, ReaderOptions},
    samples::{AudioSpec, Sample},
    source::Source,
};

/// What a file is, read from its headers.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Info {
    pub format: ContainerFormat,
    /// Bytes of the source.
    pub size: u64,
    pub tracks: Vec<Track>,
}

/// Describes a file without decoding it.
pub fn probe(source: impl Source, control: &Control) -> Result<Info> {
    describe(Input::new(Box::new(source), control.clone()))
}

pub(crate) fn describe(input: Input<'_>) -> Result<Info> {
    let size = input.size();
    let demuxer = containers::open_input(input)?;
    Ok(Info {
        format: demuxer.format(),
        size,
        tracks: demuxer.tracks().to_vec(),
    })
}

/// A whole track in memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded<S = f32> {
    pub spec: AudioSpec,
    /// Samples of all channels, interleaved.
    pub samples: Vec<S>,
    /// Damage in whose place there is silence.
    pub problems: Problems,
}

/// Decodes a whole track into memory, up to [`crate::Limits::max_decoded_samples`]. Use [`AudioReader`] for long files.
pub fn decode<S: Sample>(source: impl Source, options: &ReaderOptions) -> Result<Decoded<S>> {
    let mut reader = AudioReader::new(source, options)?.into_samples::<S>();
    let mut samples = Vec::new();
    match collect(&mut reader, options.control.limits.max_decoded_samples, &mut samples) {
        Ok(spec) => Ok(Decoded {
            spec: spec.unwrap_or_else(|| reader.block_spec()),
            samples,
            problems: reader.problems().clone(),
        }),
        Err(error) => {
            free_elsewhere(samples);
            Err(error)
        }
    }
}

fn collect<S: Sample>(
    reader: &mut AudioReader<'_, S>,
    max_samples: usize,
    samples: &mut Vec<S>,
) -> Result<Option<AudioSpec>> {
    let mut spec = None;
    while let Some(block) = reader.next_block()? {
        let AudioSpec {
            sample_rate, channels, ..
        } = *spec.get_or_insert(block.spec);
        if (block.spec.sample_rate, block.spec.channels) != (sample_rate, channels) {
            let what = "decoding a track whose rate or channels change into one piece";
            return Err(Error::unsupported(what).at_time(block.time()));
        }
        if block.samples.len() > max_samples - samples.len() {
            return Err(Error::limit("the number of decoded samples", max_samples));
        }
        samples.extend_from_slice(block.samples);
    }
    Ok(spec)
}
