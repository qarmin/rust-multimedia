//! Versions 1 to 3 of the MPEG-4 of Microsoft (`MPG4`, `MP42`, `MP43`), the last of which is known as `DivX 3`, and `WMV1`
//! and `WMV2` that followed. The first ones came before the standard; all share its transform and motion compensation, but not the
//! stream. Written from the description in `oxideav-msmpeg4` and the public description of the format by Michael
//! Niedermayer. The codes of vectors and macroblocks were found with ffmpeg (`tables.rs`), the codes and scans of
//! coefficients are those that VC-1 took over.

mod block;
mod codes;
mod header;
mod options;
mod picture;
mod predicted;
mod quarters;
mod smooth;
mod split;
mod tables;

use std::{collections::VecDeque, sync::LazyLock};

use block::Stream;
use codes::Tables;
use header::{Header, Sequence};
use options::Settings;
use picture::Decoding;

use super::{Mpeg4Decoder, header::Refusal};
use crate::decoders::common::{
    VideoDecoder,
    blocks::{
        bits::BitReader,
        picture::{MACROBLOCK, Plane, to_frame},
    },
    error::{Error, Result},
    limits::Limits,
    media::{Chroma, ColorInfo, Frame, Packet, VideoCodec, VideoTrack},
};

static TABLES: LazyLock<Tables> = LazyLock::new(Tables::new);

/// AVI files mark a picture that repeats the last one with an empty packet.
const REPEAT_MARK_BYTES: usize = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Version {
    One,
    Two,
    Three,
    /// Windows Media Video 7.
    Wmv1,
    /// Windows Media Video 8.
    Wmv2,
}

impl Version {
    pub const fn of(codec: VideoCodec) -> Option<Self> {
        match codec {
            VideoCodec::MsMpeg4V1 => Some(Self::One),
            VideoCodec::MsMpeg4V2 => Some(Self::Two),
            VideoCodec::MsMpeg4V3 => Some(Self::Three),
            VideoCodec::Wmv1 => Some(Self::Wmv1),
            VideoCodec::Wmv2 => Some(Self::Wmv2),
            _ => None,
        }
    }
}

/// Files of the real MPEG-4 often carry the name of these codecs, and none of these begins a picture with its start code.
const fn is_standard(data: &[u8], version: Version) -> bool {
    matches!(version, Version::Two | Version::Three) && matches!(data, [0, 0, 1, ..])
}

pub fn starts_with_key_frame<const VERSION: u8>(data: &[u8]) -> bool {
    let version = match VERSION {
        1 => Version::One,
        2 => Version::Two,
        3 => Version::Three,
        4 => Version::Wmv1,
        _ => Version::Wmv2,
    };
    if is_standard(data, version) {
        super::starts_with_key_frame(data)
    } else {
        header::is_intra(data, version)
    }
}

struct Reference {
    planes: [Plane; 3],
    sequence: Sequence,
    rounds_down: bool,
}

pub struct MicrosoftDecoder {
    version: Version,
    size: (u32, u32),
    limits: Limits,
    /// Only of `WMV2`.
    settings: Option<Settings>,
    reference: Option<Reference>,
    ready: VecDeque<Frame>,
    /// The last intra picture is of a kind that is not supported, so that those behind it are not right either.
    lacks_picture: bool,
    /// See [`VideoDecoder::only_check`].
    only_checks: bool,
    /// Takes over when the stream turns out to be the real MPEG-4.
    standard: Option<Mpeg4Decoder>,
}

impl MicrosoftDecoder {
    pub fn new(version: Version, video: &VideoTrack, config: &[u8], limits: Limits) -> Result<Self> {
        limits.check_frame_size(video.width, video.height)?;
        if video.width == 0 || video.height == 0 {
            return Err(Error::Unsupported(
                "Microsoft MPEG-4 without the size of its pictures".to_owned(),
            ));
        }
        let settings = if version == Version::Wmv2 {
            let settings = Settings::parse(config);
            Some(settings.ok_or_else(|| Error::Unsupported("WMV 8 without its settings".to_owned()))?)
        } else {
            None
        };
        Ok(Self {
            version,
            size: (video.width, video.height),
            limits,
            settings,
            reference: None,
            ready: VecDeque::new(),
            lacks_picture: false,
            only_checks: false,
            standard: None,
        })
    }
}

impl VideoDecoder for MicrosoftDecoder {
    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        if packet.data.len() <= REPEAT_MARK_BYTES {
            return Ok(());
        }
        if self.standard.is_none() && self.reference.is_none() && is_standard(&packet.data, self.version) {
            let mut standard = Mpeg4Decoder::new(&[], (0, 0), self.limits)?;
            if self.only_checks {
                standard.only_check();
            }
            self.standard = Some(standard);
        }
        if let Some(standard) = &mut self.standard {
            return standard.send(packet);
        }
        let malformed = |what| Error::Malformed {
            what,
            offset: packet.offset,
        };
        let count = |size: u32| (size as usize).div_ceil(MACROBLOCK);
        let (columns, rows) = (count(self.size.0), count(self.size.1));
        let mut bits = BitReader::new(&packet.data);
        let past = self.reference.as_ref();
        let header = if let Some(settings) = self.settings {
            options::read_header(&mut bits, settings, (columns, rows))
        } else {
            Header::parse(&mut bits, self.version, rows, past.map(|past| past.sequence))
                .map(|(header, sequence)| (header, sequence, None))
        };
        let (header, mut sequence, options) = header.map_err(|refusal| match refusal {
            Refusal::Malformed(what) => malformed(what),
            Refusal::Unsupported(what) => {
                self.lacks_picture = true;
                Error::Unsupported(format!("Microsoft MPEG-4 {what}"))
            }
        })?;
        self.lacks_picture &= !header.is_intra;
        if self.lacks_picture && past.is_none() {
            return Err(Error::Unsupported(
                "Microsoft MPEG-4 behind an unsupported picture".to_owned(),
            ));
        }
        // an intra picture counts as one that rounds down
        let rounds_down = header.is_intra || past.is_some_and(|past| sequence.alternates_rounding && !past.rounds_down);
        let decoding = Decoding {
            tables: &TABLES,
            stream: Stream::new(bits, self.version, header),
            slice_rows: sequence.slice_rows,
            options,
            is_smoothed: self.settings.is_some_and(|settings| settings.is_smoothed),
            predicts_from_samples: !header.is_intra && sequence.predicts_from_samples(self.version, self.size),
            past: past.map(|past| &past.planes),
            rounds_down,
            has_samples: !self.only_checks,
        };
        let decoded = decoding.run((columns, rows));
        let mut frame = to_frame(&decoded.planes, self.size, Chroma::Yuv420, ColorInfo::default());
        frame.damaged = decoded.result.is_err() || self.lacks_picture;
        frame.pts = packet.pts;
        self.ready.push_back(frame);
        sequence.alternates_rounding |= decoded.alternates_rounding;
        self.reference = Some(Reference {
            planes: decoded.planes,
            sequence,
            rounds_down,
        });
        decoded.result.map_err(malformed)
    }

    fn receive(&mut self) -> Option<Frame> {
        match &mut self.standard {
            Some(standard) => standard.receive(),
            None => self.ready.pop_front(),
        }
    }

    fn only_check(&mut self) {
        self.only_checks = true;
    }

    fn flush(&mut self) -> Result<()> {
        self.standard.as_mut().map_or(Ok(()), VideoDecoder::flush)
    }
}
