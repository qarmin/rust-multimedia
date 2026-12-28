//! What a stream tells hardware that decodes its pictures. The parsers of the codecs read the headers and keep the books on
//! references and on the order of display; the driver only gets pictures, each with everything it depends on.

use crate::decoders::common::{
    error::Result,
    media::{Chroma, ColorInfo, Packet, PixelAspect},
};

/// Rows of an interlaced frame that belong together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Top,
    Bottom,
}

/// The part of a decoded picture that is shown, and what its samples mean.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameShape {
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
    pub chroma: Chroma,
    pub bit_depth: u8,
    pub color: ColorInfo,
    pub pixel_aspect: Option<PixelAspect>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownPicture {
    pub surface: u32,
    pub shape: FrameShape,
    pub pts: Option<i64>,
    /// It lacks samples because the stream begins between two key pictures.
    pub damaged: bool,
    /// The other field never came, so its rows hold nothing.
    pub only: Option<Field>,
}

/// What has to be done next. Surfaces are numbers that the planner gives to the pictures that hardware decodes into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step<Job> {
    /// Into a surface that is new, except for the second field of a frame.
    Decode(Job),
    Show(ShownPicture),
    /// Nothing decoded or shown later needs the surface.
    Release(u32),
}

/// Turns packets into steps for hardware. It makes the same pictures, in the same order, as the decoder of the codec.
pub trait PicturePlanner {
    type Job;

    /// Reads one packet. The steps that are there after an error are still valid.
    fn send(&mut self, packet: &Packet<'_>) -> Result<()>;

    fn next_step(&mut self) -> Option<Step<Self::Job>>;

    /// Nothing more comes, all pictures are shown.
    fn flush(&mut self) -> Result<()>;
}
