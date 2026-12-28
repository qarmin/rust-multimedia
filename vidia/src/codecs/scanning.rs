//! Whether pictures were taken in one go or as two fields one after the other, from the headers of packets.

mod headers;

use self::headers::{Hevc, Mpeg4, Vc1, Vc1Lines, of_dnxhd};
use super::order::{Order, framing_of, units_of_record};
use crate::{
    decoders::common::nal::{Framing, NalUnits},
    media::{Packet, Scanning, Track, VideoCodec},
};

/// Looks through the packets of a track until one of them settles it.
pub(crate) struct ScanningSearch<'t> {
    codec: Option<VideoCodec>,
    config: &'t [u8],
    order: Order,
    hevc: Hevc,
    mpeg4: Mpeg4,
    vc1: Vc1,
    /// Pictures of fields may still follow.
    looks_progressive: bool,
}

impl<'t> ScanningSearch<'t> {
    pub(crate) fn new(track: &'t Track) -> Self {
        Self {
            codec: track.video().map(|video| video.codec),
            config: &track.codec_config,
            order: Order::new(track),
            hevc: Hevc::default(),
            mpeg4: Mpeg4::default(),
            vc1: Vc1::default(),
            looks_progressive: false,
        }
    }

    /// What is known without any packet.
    pub(crate) fn before_packets(&mut self) -> Option<Scanning> {
        match self.codec? {
            VideoCodec::Av1
            | VideoCodec::Vp8
            | VideoCodec::Vp9
            | VideoCodec::Mpeg1
            | VideoCodec::H263
            | VideoCodec::Sorenson
            | VideoCodec::MsMpeg4V1
            | VideoCodec::MsMpeg4V2
            | VideoCodec::MsMpeg4V3
            | VideoCodec::Wmv1
            | VideoCodec::Wmv2
            | VideoCodec::Wmv3
            | VideoCodec::Vp3
            | VideoCodec::Theora => Some(Scanning::Progressive),
            VideoCodec::Hevc => match framing_of(VideoCodec::Hevc, self.config) {
                Framing::Length(_) => units_of_record(VideoCodec::Hevc, self.config)
                    .into_iter()
                    .find_map(|unit| self.hevc.read_unit(unit)),
                Framing::StartCodes => self.hevc.read(self.config, Framing::StartCodes),
            },
            VideoCodec::Mpeg4Part2 => self.mpeg4.read(self.config),
            VideoCodec::Vc1 => self.of_vc1(self.config),
            _ => None,
        }
    }

    pub(crate) fn add(&mut self, packet: &Packet<'_>) -> Option<Scanning> {
        match self.codec? {
            VideoCodec::H264 => match self.order.scanning(packet)? {
                (Scanning::Progressive, false) => {
                    self.looks_progressive = true;
                    None
                }
                (scanning, _) => Some(scanning),
            },
            VideoCodec::Hevc => {
                let framing = framing_of(VideoCodec::Hevc, self.config);
                self.hevc.read(&packet.data, framing)
            }
            VideoCodec::Mpeg2 => match of_mpeg2(&packet.data)? {
                Mpeg2Picture::InProgressiveSequence => Some(Scanning::Progressive),
                Mpeg2Picture::ProgressiveFrame => {
                    self.looks_progressive = true;
                    None
                }
                Mpeg2Picture::Fields { top_first } => Some(Scanning::Interlaced {
                    top_first: Some(top_first),
                }),
            },
            VideoCodec::Prores => of_prores(&packet.data),
            VideoCodec::Dnxhd => of_dnxhd(&packet.data),
            #[cfg(feature = "dv")]
            VideoCodec::Dv => super::dv::Description::read(&packet.data)
                .ok()
                .map(|description| description.scanning),
            VideoCodec::Mpeg4Part2 => self.mpeg4.read(&packet.data),
            VideoCodec::Vc1 => self.of_vc1(&packet.data),
            _ => None,
        }
    }

    fn of_vc1(&mut self, data: &[u8]) -> Option<Scanning> {
        match self.vc1.read(data)? {
            Vc1Lines::Certain(scanning) => Some(scanning),
            Vc1Lines::ProgressiveFrame => {
                self.looks_progressive = true;
                None
            }
        }
    }

    /// The best guess once there are no more packets to look at.
    pub(crate) fn finish(&self) -> Option<Scanning> {
        let looks_progressive = self.looks_progressive.then_some(Scanning::Progressive);
        looks_progressive.or_else(|| self.hevc.finish())
    }
}

/// Finds the pictures whose fields were taken at the same time in the packets of a video that has others too.
#[cfg(feature = "transcode")]
pub(crate) enum WholeSearch {
    Mpeg2,
    H264(Box<Order>),
}

#[cfg(feature = "transcode")]
impl WholeSearch {
    /// `None` when the headers of the codec are not read for that.
    pub(crate) fn new(track: &Track) -> Option<Self> {
        match track.video()?.codec {
            VideoCodec::Mpeg2 => Some(Self::Mpeg2),
            VideoCodec::H264 => Some(Self::H264(Box::new(Order::new(track)))),
            _ => None,
        }
    }

    /// Whether the first picture in the packet says so. Every packet has to come here, as they may change the settings.
    pub(crate) fn is_whole(&mut self, packet: &Packet<'_>) -> bool {
        match self {
            Self::Mpeg2 => {
                let is_whole = |picture: Mpeg2Picture| !matches!(picture, Mpeg2Picture::Fields { .. });
                of_mpeg2(&packet.data).is_some_and(is_whole)
            }
            Self::H264(order) => matches!(order.scanning(packet), Some((Scanning::Progressive, _))),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Mpeg2Picture {
    InProgressiveSequence,
    /// In a sequence that may have fields too, as films on DVDs are.
    ProgressiveFrame,
    Fields {
        top_first: bool,
    },
}

/// ITU-T H.262 sections 6.2.2.3 and 6.2.3.1, from the first picture in a packet.
fn of_mpeg2(data: &[u8]) -> Option<Mpeg2Picture> {
    const EXTENSION: u8 = 0xB5;
    const OF_SEQUENCE: u8 = 1;
    const OF_PICTURE: u8 = 8;
    const TOP: u8 = 1;
    const BOTTOM: u8 = 2;
    let units = NalUnits::new(data, Framing::StartCodes, 0).flatten();
    for (_, unit) in units {
        // zeros at the end are cut off with those in front of the next start code
        let byte = |place: usize| unit.get(place).copied().unwrap_or(0);
        match (byte(0), byte(1) >> 4) {
            (EXTENSION, OF_SEQUENCE) if byte(2) & 0x08 != 0 => {
                return Some(Mpeg2Picture::InProgressiveSequence);
            }
            (EXTENSION, OF_PICTURE) => {
                let (structure, flags) = (byte(3), byte(4));
                let is_progressive = byte(5) & 0x80 != 0;
                return Some(match structure & 3 {
                    TOP => Mpeg2Picture::Fields { top_first: true },
                    BOTTOM => Mpeg2Picture::Fields { top_first: false },
                    _ if is_progressive => Mpeg2Picture::ProgressiveFrame,
                    _ => Mpeg2Picture::Fields {
                        top_first: flags & 0x80 != 0,
                    },
                });
            }
            _ => {}
        }
    }
    None
}

/// `interlace_mode` of a frame header, SMPTE RDD 36 section 5.1.
fn of_prores(data: &[u8]) -> Option<Scanning> {
    const IDENTIFIER: &[u8] = b"icpf";
    const PREFIX: usize = 8;
    const FLAGS: usize = 12;
    let header = if data.get(4..PREFIX) == Some(IDENTIFIER) {
        data.get(PREFIX..)?
    } else {
        data
    };
    match header.get(FLAGS)? >> 2 & 3 {
        0 => Some(Scanning::Progressive),
        1 => Some(Scanning::Interlaced { top_first: Some(true) }),
        2 => Some(Scanning::Interlaced { top_first: Some(false) }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_of_mpeg2() {
        const FRAMES_ONLY: [u8; 6] = [0, 0, 1, 0xB5, 0x14, 0x8A];
        const FIELDS_TOO: [u8; 6] = [0, 0, 1, 0xB5, 0x14, 0x82];
        let picture =
            |structure: u8, flags: u8, frame: u8| [0, 0, 1, 0xB5, 0x8F, 0xFF, 0xF0 | structure, flags, frame, 1];
        assert_eq!(
            of_mpeg2(&[&FRAMES_ONLY[..], &picture(3, 0, 0x80)].concat()),
            Some(Mpeg2Picture::InProgressiveSequence)
        );
        let after_sequence = |picture: [u8; 10]| of_mpeg2(&[&FIELDS_TOO[..], &picture].concat());
        assert_eq!(
            after_sequence(picture(3, 0x80, 0x80)),
            Some(Mpeg2Picture::ProgressiveFrame)
        );
        for (structure, flags, top_first) in [(3, 0x80, true), (3, 0, false), (1, 0, true), (2, 0, false)] {
            assert_eq!(
                after_sequence(picture(structure, flags, 0)),
                Some(Mpeg2Picture::Fields { top_first })
            );
        }
        // the zeros of a frame of two fields end where the next start code begins
        assert_eq!(
            of_mpeg2(&[0, 0, 1, 0xB5, 0x8F, 0xFF, 0xF3, 0, 0, 0, 0, 1, 1]),
            Some(Mpeg2Picture::Fields { top_first: false })
        );
        assert_eq!(of_mpeg2(&[0, 0, 1, 0xB3, 1, 2, 3]), None);
    }

    #[test]
    fn frames_of_prores() {
        let mut frame = vec![0; 32];
        frame[12] = 0x84;
        assert_eq!(of_prores(&frame), Some(Scanning::Interlaced { top_first: Some(true) }));
        let mut with_prefix = [&[0, 0, 0, 40][..], b"icpf", &frame].concat();
        with_prefix[20] = 0x80;
        assert_eq!(of_prores(&with_prefix), Some(Scanning::Progressive));
        assert_eq!(of_prores(&[0; 5]), None);
    }
}
