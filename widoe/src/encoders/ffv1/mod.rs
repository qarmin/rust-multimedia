//! FFV1 version 3 with the range coder: lossless, slices with checksums that threads code side by side.

#![allow(
    clippy::indexing_slicing,
    clippy::many_single_char_names,
    clippy::allow_attributes,
    reason = "lines are indexed by positions computed from the picture size, which the encoder checks, and never from the data of a file"
)]

mod checksum;
mod model;
mod range;
mod slice;

use std::{collections::VecDeque, thread};

use model::Model;
use range::{CONTEXT_SIZE, DEFAULT_TRANSITIONS, INITIAL_STATE, RangeEncoder, Transitions};
use slice::{Raster, Shared, SliceCoder};

use crate::encoders::common::{
    Codec, EncodedPacket, EncoderConfig, Error, Frame, Result, VideoEncoder, check_sampled_frame,
};

const VERSION: i32 = 3;
const MICRO_VERSION: i32 = 4;
const CODER_OWN_TABLE: i32 = 2;
const COLORSPACE_YCBCR: i32 = 0;
const COLORSPACE_RGB: i32 = 1;
/// More need planes of 16 bits.
const BITS_OF_BYTES: u8 = 8;
const TABLE_SETS: i32 = 1;
const CHECKSUM_IN_SLICES: i32 = 1;

pub struct Ffv1Encoder {
    config: EncoderConfig,
    shared: Shared,
    slices: Vec<SliceCoder>,
    count: i64,
    ready: VecDeque<EncodedPacket>,
}

impl Ffv1Encoder {
    pub fn new(config: EncoderConfig) -> Self {
        Self {
            config,
            shared: Shared {
                transitions: Transitions::adapted(),
                model: Model::new(config.keyframe_interval),
                bit_depth: config.bit_depth,
                sampling: config.sampling,
                is_rgb: config.is_rgb,
                has_alpha: config.has_alpha,
            },
            slices: Vec::new(),
            count: 0,
            ready: VecDeque::new(),
        }
    }

    /// All slices in their order; how many threads share them changes nothing.
    fn code<S: Copy + Into<i32> + Sync>(&mut self, frame: &Frame<S>, is_key: bool) -> Vec<u8> {
        let (shared, slices) = (&self.shared, &mut self.slices);
        let share = slices.len().div_ceil(self.config.threads.max(1));
        let code = |part: &mut [SliceCoder]| -> Vec<u8> {
            part.iter_mut()
                .flat_map(|slice| slice.code(frame, is_key, shared))
                .collect()
        };
        if share == slices.len() {
            return code(slices);
        }
        thread::scope(|scope| {
            let workers: Vec<_> = slices
                .chunks_mut(share)
                .map(|part| scope.spawn(|| code(part)))
                .collect();
            #[expect(clippy::expect_used, reason = "a panic there is passed on")]
            workers
                .into_iter()
                .flat_map(|worker| worker.join().expect("no panic in the other threads"))
                .collect()
        })
    }

    fn queue<S: Copy + Into<i32> + Sync>(&mut self, frame: &Frame<S>) -> Result<()> {
        check_sampled_frame(frame, &self.config, self.config.sampling)?;
        let samples_of_alpha = self.config.has_alpha.then_some(frame.planes[0].len());
        if frame.alpha.as_ref().map(Vec::len) != samples_of_alpha {
            return Err(Error::Unsupported(
                "pictures with other transparency than the encoder was made for".to_owned(),
            ));
        }
        if self.slices.is_empty() {
            let raster = Raster::new(frame.width, frame.height);
            self.slices = (0..raster.slices())
                .map(|index| SliceCoder::new(index, raster, &self.shared))
                .collect();
        }
        let key = self.count % i64::from(self.config.keyframe_interval) == 0;
        let data = self.code(frame, key);
        self.ready.push_back(EncodedPacket {
            pts: self.count,
            dts: self.count,
            key,
            data,
        });
        self.count += 1;
        Ok(())
    }
}

fn other_depth() -> Error {
    Error::Unsupported("pictures with samples of another depth than the encoder was made for".to_owned())
}

impl VideoEncoder for Ffv1Encoder {
    fn codec(&self) -> Codec {
        Codec::Ffv1
    }

    /// The configuration record, RFC 9043, sections 4.2 and 4.3.
    fn codec_config(&self) -> Vec<u8> {
        let defaults = Transitions::new(DEFAULT_TRANSITIONS);
        let mut coder = RangeEncoder::new(&defaults);
        let mut state = [INITIAL_STATE; CONTEXT_SIZE];
        for value in [VERSION, MICRO_VERSION, CODER_OWN_TABLE] {
            coder.put_symbol(&mut state, value, false);
        }
        for delta in self.shared.transitions.deltas() {
            coder.put_symbol(&mut state, delta, true);
        }
        let color_space = if self.config.is_rgb {
            COLORSPACE_RGB
        } else {
            COLORSPACE_YCBCR
        };
        for value in [color_space, i32::from(self.config.bit_depth)] {
            coder.put_symbol(&mut state, value, false);
        }
        let (has_chroma, has_transparency, has_initial_states) = (true, self.config.has_alpha, false);
        coder.put_bit(&mut state[0], has_chroma);
        for step in <[_; 2]>::from(self.config.sampling.steps()) {
            coder.put_symbol(&mut state, step.ilog2() as i32, false);
        }
        coder.put_bit(&mut state[0], has_transparency);
        let raster = Raster::new(self.config.width, self.config.height);
        for value in [raster.columns as i32 - 1, raster.rows as i32 - 1, TABLE_SETS] {
            coder.put_symbol(&mut state, value, false);
        }
        self.shared.model.write(&mut coder);
        coder.put_bit(&mut state[0], has_initial_states);
        coder.put_symbol(&mut state, CHECKSUM_IN_SLICES, false);
        let is_only_keys = self.config.keyframe_interval == 1;
        coder.put_symbol(&mut state, i32::from(is_only_keys), false);
        let mut record = coder.finish();
        checksum::append(&mut record);
        record
    }

    fn send(&mut self, frame: &Frame) -> Result<()> {
        if self.config.bit_depth != BITS_OF_BYTES {
            return Err(other_depth());
        }
        self.queue(frame)
    }

    fn send_deep(&mut self, frame: &Frame<u16>) -> Result<()> {
        let bit_depth = self.config.bit_depth;
        if bit_depth <= BITS_OF_BYTES {
            return Err(other_depth());
        }
        if frame
            .planes
            .iter()
            .chain(&frame.alpha)
            .flatten()
            .any(|&sample| u32::from(sample) >> bit_depth != 0)
        {
            return Err(Error::Unsupported("samples beyond the range of their depth".to_owned()));
        }
        self.queue(frame)
    }

    fn receive(&mut self) -> Option<EncodedPacket> {
        self.ready.pop_front()
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
