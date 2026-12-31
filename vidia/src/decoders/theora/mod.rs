//! Theora, written from the specification of the Xiph.Org Foundation. Its pictures have their origin at the lower left,
//! and so do all coordinates here; only the finished frame is turned over.

#![expect(
    clippy::indexing_slicing,
    reason = "indices come from the layout of the picture and from fields of few bits; a mistake is caught by `Guarded`"
)]

#[cfg(all(test, feature = "containers"))]
mod corpus_tests;
mod header;
mod layout;
mod packet;
mod reconstruct;
mod tokens;
mod transform;
mod vp3;
mod vp3_codes;

use std::{collections::VecDeque, sync::Arc};

use header::{Headers, MACROBLOCK};
use layout::Layout;
use packet::Picture;
use reconstruct::{Plane, Planes, References};
use tokens::Tokens;

use crate::decoders::common::{
    VideoDecoder,
    bit_reader::BitReader,
    error::{Error, Result},
    limits::Limits,
    media::{self, Frame, Packet, VideoTrack},
};

const HEADER_MARK: u8 = 0x80;
const PREDICTED_MARK: u8 = 0x40;

pub fn starts_with_key_frame(data: &[u8]) -> bool {
    data.first()
        .is_some_and(|first| first & (HEADER_MARK | PREDICTED_MARK) == 0)
}

pub fn starts_with_vp3_key_frame(data: &[u8]) -> bool {
    data.first().is_some_and(|first| first & HEADER_MARK == 0)
}

struct Past {
    last: Arc<Planes>,
    golden: Arc<Planes>,
}

struct Stream {
    headers: Headers,
    layout: Layout,
    past: Option<Past>,
    has_samples: bool,
}

impl Stream {
    fn new(config: &[u8], limits: Limits, has_samples: bool) -> Result<Self> {
        Ok(Self::with(Headers::parse(config, limits)?, has_samples))
    }

    fn with(headers: Headers, has_samples: bool) -> Self {
        Self {
            layout: Layout::new(&headers),
            headers,
            past: None,
            has_samples,
        }
    }

    fn decode(&mut self, packet: &Packet<'_>) -> (Option<Frame>, Result<()>) {
        let mut bits = BitReader::new(&packet.data);
        let picture = if packet.data.is_empty() {
            Ok(Picture::repeating(&self.layout))
        } else {
            Picture::read(&mut bits, &self.layout, &self.headers, packet.offset)
        };
        let (picture, mut result) = match picture {
            Ok(picture) => (picture, Ok(())),
            Err(error) => (Picture::repeating(&self.layout), Err(error)),
        };
        if !picture.is_intra && self.past.is_none() {
            let missing = Error::Malformed {
                what: "picture without the one it is predicted from",
                offset: packet.offset,
            };
            return (None, result.and(Err(missing)));
        }
        let luma = picture
            .is_coded
            .iter()
            .take(self.layout.luma_blocks())
            .filter(|&&is_coded| is_coded);
        let luma = luma.count();
        let all = picture.is_coded.iter().filter(|&&is_coded| is_coded).count();
        let (mut tokens, read) = if result.is_ok() && !packet.data.is_empty() {
            self.read_tokens(&mut bits, [luma, all - luma])
        } else {
            (Tokens::none(), Ok(()))
        };
        if let Err(what) = read
            && result.is_ok()
        {
            result = Err(if bits.is_overread() {
                Error::Truncated {
                    what,
                    offset: packet.offset + packet.data.len() as u64,
                }
            } else {
                Error::Malformed {
                    what,
                    offset: packet.offset + bits.position() as u64 / 8,
                }
            });
        }
        let past = self.past.as_ref().map(|past| References {
            last: &past.last,
            golden: &past.golden,
        });
        let planes = Arc::new(if self.has_samples {
            reconstruct::reconstruct(&self.headers, &self.layout, &picture, past, &mut tokens)
        } else {
            Planes::default()
        });
        let mut frame = self.to_frame(&planes);
        frame.damaged = result.is_err();
        frame.pts = packet.pts;
        let golden = self.past.take().map(|past| past.golden).filter(|_| !picture.is_intra);
        self.past = Some(Past {
            golden: golden.unwrap_or_else(|| Arc::clone(&planes)),
            last: planes,
        });
        (Some(frame), result)
    }

    fn read_tokens(&self, bits: &mut BitReader<'_>, blocks: [usize; 2]) -> (Tokens, Result<(), &'static str>) {
        let (tokens, result) = Tokens::read(bits, &self.headers.trees, blocks);
        // the encoder of VP3 fills words of 32 bits
        let word = if self.headers.is_vp3 { u32::BITS } else { u8::BITS };
        let is_padding = bits.remaining() < word as usize;
        let result = result.and_then(|()| is_padding.then_some(()).ok_or("end of a picture"));
        (tokens, result)
    }

    /// The visible part, from the top on.
    fn to_frame(&self, planes: &Planes) -> Frame {
        let (width, height) = self.headers.visible;
        let chroma_size = self.headers.chroma.plane_size(width, height);
        let crop = |plane: &Plane, is_luma: bool| {
            let (width, height) = if is_luma { (width, height) } else { chroma_size };
            if plane.samples.is_empty() {
                return media::Plane::U8(Vec::new());
            }
            let rows = plane.samples.len() / plane.width;
            // chroma planes with half the samples count their offset in these
            let left = self.headers.offset.0 * plane.width / (self.headers.size.0 * MACROBLOCK);
            let above = self.headers.size.1 * MACROBLOCK - self.headers.offset.1 - self.headers.visible.1 as usize;
            let above = above * rows / (self.headers.size.1 * MACROBLOCK);
            let rows = plane.samples.chunks_exact(plane.width).rev();
            let mut samples = Vec::with_capacity(width as usize * height as usize);
            for row in rows.skip(above).take(height as usize) {
                samples.extend_from_slice(&row[left..left + width as usize]);
            }
            media::Plane::U8(samples)
        };
        let [luma, u, v] = planes;
        Frame {
            width,
            height,
            chroma: self.headers.chroma,
            bit_depth: 8,
            color: self.headers.color,
            pixel_aspect: self.headers.pixel_aspect,
            pts: None,
            damaged: false,
            lost_blocks: None,
            planes: [crop(luma, true), crop(u, false), crop(v, false)],
            alpha: None,
        }
    }
}

pub struct TheoraDecoder {
    stream: Stream,
    limits: Limits,
    ready: VecDeque<Frame>,
}

impl TheoraDecoder {
    pub fn new(config: &[u8], limits: Limits) -> Result<Self> {
        Ok(Self {
            stream: Stream::new(config, limits, true)?,
            limits,
            ready: VecDeque::new(),
        })
    }

    pub fn vp3(video: &VideoTrack, limits: Limits) -> Result<Self> {
        Ok(Self {
            stream: Stream::with(Headers::vp3((video.width, video.height), limits)?, true),
            limits,
            ready: VecDeque::new(),
        })
    }
}

impl VideoDecoder for TheoraDecoder {
    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        let is_vp3 = self.stream.headers.is_vp3;
        if let Some(config) = packet.new_config.as_ref().filter(|_| !is_vp3) {
            self.stream = Stream::new(config, self.limits, self.stream.has_samples)?;
        }
        if !is_vp3 && packet.data.first().is_some_and(|first| first & HEADER_MARK != 0) {
            return Ok(());
        }
        let (frame, result) = self.stream.decode(packet);
        self.ready.extend(frame);
        result
    }

    fn receive(&mut self) -> Option<Frame> {
        self.ready.pop_front()
    }

    fn only_check(&mut self) {
        self.stream.has_samples = false;
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}
