//! H.263 from ITU-T H.263, whose baseline MPEG-4 calls video with a short header, with some of its optional modes, and the variant of Sorenson from the
//! specification of the SWF file format. Tables, transform and motion compensation are those of MPEG-4.

mod deblocking;
mod header;
mod intra;
mod picture;
mod quantizer;
mod vectors;

use std::collections::VecDeque;

pub use header::Dialect;
use header::{Header, Lasting};
use picture::decode;

use super::{TABLES, header::Refusal, vop::end_of_picture};
use crate::decoders::common::{
    Shade, VideoDecoder,
    blocks::{
        bits::BitReader,
        picture::{Plane, to_frame},
    },
    error::{Error, Result},
    limits::Limits,
    media::{Chroma, ColorInfo, Frame, Packet},
};

/// AVI and FLV files mark a picture that repeats the last one with an empty packet.
const REPEAT_MARK_BYTES: usize = 1;

pub fn starts_with_h263_key_frame(data: &[u8]) -> bool {
    Header::parse(&mut BitReader::new(data), Dialect::Itu, None).is_ok_and(|header| header.is_intra)
}

pub fn starts_with_sorenson_key_frame(data: &[u8]) -> bool {
    Header::parse(&mut BitReader::new(data), Dialect::Sorenson, None).is_ok_and(|header| header.is_intra)
}

/// Whether the packet can be left out without any effect on other pictures.
pub fn is_sorenson_disposable(data: &[u8]) -> bool {
    Header::parse(&mut BitReader::new(data), Dialect::Sorenson, None).is_ok_and(|header| header.is_disposable)
}

struct Reference {
    planes: [Plane; 3],
    size: (u32, u32),
}

pub struct H263Decoder {
    dialect: Dialect,
    limits: Limits,
    reference: Option<Reference>,
    /// Settings that the header of the next picture may leave out.
    lasting: Option<Lasting>,
    ready: VecDeque<Frame>,
    /// Of the last picture, `None` when it is damaged.
    end: Option<u64>,
    /// See [`VideoDecoder::only_check`].
    only_checks: bool,
    /// See [`VideoDecoder::shade_unknown`].
    unknown: Option<Shade>,
}

impl H263Decoder {
    pub const fn new(dialect: Dialect, limits: Limits) -> Self {
        Self {
            dialect,
            limits,
            reference: None,
            lasting: None,
            ready: VecDeque::new(),
            end: None,
            only_checks: false,
            unknown: None,
        }
    }

    pub(super) const fn end_of_picture(&self) -> Option<u64> {
        self.end
    }
}

impl VideoDecoder for H263Decoder {
    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        if packet.data.len() <= REPEAT_MARK_BYTES {
            return Ok(());
        }
        let offset = packet.offset;
        self.end = None;
        let mut bits = BitReader::new(&packet.data);
        // a refused header leaves nothing behind that the next one could be read wrongly with
        let lasting = self.lasting.take();
        let header = Header::parse(&mut bits, self.dialect, lasting).map_err(|refusal| match refusal {
            Refusal::Malformed(what) => Error::Malformed { what, offset },
            Refusal::Unsupported(what) => Error::Unsupported(what.to_owned()),
        })?;
        self.lasting = header.lasting;
        let size = (header.width, header.height);
        self.limits.check_frame_size(size.0, size.1)?;
        let past = self.reference.as_ref().filter(|reference| reference.size == size);
        let shaded = self.unknown.filter(|_| past.is_none()).map(|shade| {
            let planes = Plane::of_macroblocks((header.columns(), header.rows()), false);
            planes.map(|plane| plane.shaded(shade))
        });
        let past = past.map(|reference| &reference.planes).or(shaded.as_ref());
        if past.is_none() && !header.is_intra {
            return Err(Error::Malformed {
                what: "H.263 picture without the one it is predicted from",
                offset,
            });
        }
        let (planes, result) = decode(&TABLES, &header, self.dialect, past, &mut bits, !self.only_checks);
        self.end = end_of_picture(result, &bits).map(|bits| offset + bits.div_ceil(8) as u64);
        let mut frame = to_frame(&planes, size, Chroma::Yuv420, ColorInfo::default());
        frame.damaged = result.is_err();
        frame.pts = packet.pts;
        self.ready.push_back(frame);
        if !header.is_disposable {
            self.reference = Some(Reference { planes, size });
        }
        result.map_err(|what| Error::Malformed { what, offset })
    }

    fn receive(&mut self) -> Option<Frame> {
        self.ready.pop_front()
    }

    fn only_check(&mut self) {
        self.only_checks = true;
    }

    fn shade_unknown(&mut self, shade: Shade) {
        self.unknown = Some(shade);
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}
