//! `ProRes` 422 and 4444, written from SMPTE RDD 36. Every frame stands on its own.

#![expect(
    clippy::indexing_slicing,
    reason = "indices come from tables and from sizes checked before; a mistake is caught by `Guarded`"
)]
#![expect(
    clippy::inline_always,
    reason = "what a slice needs has to be a part of the function that is compiled for AVX2"
)]

mod codes;
#[cfg(all(test, feature = "containers"))]
mod corpus_tests;
mod header;
mod picture;
mod slice;

use std::collections::VecDeque;

use header::{Fields, FrameHeader, PictureData};
use picture::Planes;

use crate::decoders::common::{
    VideoDecoder,
    error::{Error, Result},
    limits::Limits,
    media::{Chroma, Frame, Packet, Plane},
};

pub struct ProresDecoder {
    limits: Limits,
    threads: usize,
    ready: VecDeque<Frame>,
    /// See [`VideoDecoder::only_check`].
    only_checks: bool,
}

impl ProresDecoder {
    pub const fn new(limits: Limits) -> Self {
        Self {
            limits,
            threads: 1,
            ready: VecDeque::new(),
            only_checks: false,
        }
    }
}

/// The stream does not tell how deep the source was; these are the depths that players decode to.
const fn bit_depth(chroma: Chroma) -> u32 {
    match chroma {
        Chroma::Yuv444 => 12,
        _ => 10,
    }
}

impl VideoDecoder for ProresDecoder {
    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        if packet.data.is_empty() {
            return Ok(());
        }
        let (header, mut pictures) = FrameHeader::parse(&packet.data, packet.offset)?;
        self.limits.check_frame_size(header.size.0, header.size.1)?;
        let bits = bit_depth(header.chroma);
        let first = PictureData::parse(&mut pictures)?;
        let mut planes = Planes::new(&header, bits, !self.only_checks);
        let mut result = decode(
            &header,
            &first,
            header.fields == Fields::BottomFirst,
            &mut planes,
            self.threads,
        );
        if header.fields != Fields::Progressive {
            let second = PictureData::parse(&mut pictures);
            let is_bottom = header.fields == Fields::TopFirst;
            result =
                result.and(second.and_then(|second| decode(&header, &second, is_bottom, &mut planes, self.threads)));
        }
        self.ready.push_back(Frame {
            width: header.size.0,
            height: header.size.1,
            chroma: header.chroma,
            bit_depth: bits as u8,
            color: header.color,
            pixel_aspect: None,
            pts: packet.pts,
            damaged: result.is_err(),
            lost_blocks: None,
            planes: planes.samples.map(Plane::U16),
            alpha: planes.alpha.map(Plane::U16),
        });
        result
    }

    fn receive(&mut self) -> Option<Frame> {
        self.ready.pop_front()
    }

    fn only_check(&mut self) {
        self.only_checks = true;
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }

    fn set_threads(&mut self, count: usize) {
        self.threads = count;
    }
}

fn decode(
    header: &FrameHeader,
    data: &PictureData<'_>,
    is_bottom: bool,
    planes: &mut Planes,
    threads: usize,
) -> Result<()> {
    picture::decode(header, data, is_bottom, planes, threads).map_err(|(what, at)| Error::Malformed {
        what,
        offset: data.offset + at as u64,
    })
}
