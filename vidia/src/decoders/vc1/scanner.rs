//! Types of pictures without decoding them. Their headers can only be read with the settings of the stream.

use super::{
    FIELD, FRAME, LONGEST_REPETITION, SLICE,
    frame::{FrameHeader, Kind},
    header::{Profile, Sequence},
    read_settings, starts_with_key_frame, unescape,
};
use crate::decoders::common::{
    blocks::{bits::BitReader, sections},
    media::{VideoCodec, VideoTrack},
};

pub struct Scanner {
    sequence: Option<Sequence>,
}

impl Scanner {
    pub fn new(video: &VideoTrack, config: &[u8]) -> Self {
        let mut scanner = Self { sequence: None };
        if video.codec == VideoCodec::Wmv3 {
            scanner.sequence = Sequence::parse_short(config, (video.width, video.height)).ok();
        } else {
            scanner.read_settings(config);
        }
        scanner
    }

    /// Takes over the settings in a packet or a configuration of the advanced profile.
    pub fn read_settings(&mut self, data: &[u8]) {
        if self.is_short() {
            return;
        }
        for (_, code, body) in sections(data).take_while(|&(_, code, _)| !matches!(code, FRAME | FIELD | SLICE)) {
            // damaged settings are a matter of the decoder
            let _ = read_settings(&mut self.sequence, code, body);
        }
    }

    fn is_short(&self) -> bool {
        self.sequence
            .as_ref()
            .is_some_and(|sequence| sequence.profile != Profile::Advanced)
    }

    fn kind(&self, data: &[u8]) -> Option<Kind> {
        /// Headers of pictures without the settings that this does not read.
        const LONGEST_HEADER: usize = 16;
        let sequence = self.sequence.as_ref()?;
        let tools = sequence.tools.as_ref()?;
        let header = if self.is_short() {
            if data.len() <= LONGEST_REPETITION {
                return None;
            }
            FrameHeader::parse_short(&mut BitReader::new(data), sequence, tools)
        } else {
            let body = sections(data)
                .find(|&(_, code, _)| code == FRAME)
                .map_or(data, |(.., body)| body);
            let body = unescape(&body[..body.len().min(LONGEST_HEADER)]);
            FrameHeader::parse_advanced(&mut BitReader::new(&body), sequence, tools)
        };
        Some(header.ok()?.kinds?[0])
    }

    /// Whether a decoder can start with this packet. The container's word for a key picture counts only where an entry point
    /// may be missing, as Windows Media files have it nowhere but in the configuration.
    pub fn is_restart(&self, data: &[u8], is_key: bool) -> bool {
        if self.is_short() {
            self.kind(data) == Some(Kind::Intra)
        } else {
            starts_with_key_frame(data) || is_key && self.kind(data) == Some(Kind::Intra)
        }
    }

    /// Whether no other picture depends on this one, which may need those before the last restart itself.
    pub fn is_bidirectional(&self, data: &[u8]) -> bool {
        matches!(self.kind(data), Some(Kind::Bidirectional | Kind::BidirectionalIntra))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::common::media::Orientation;

    fn video(codec: VideoCodec) -> VideoTrack {
        VideoTrack {
            codec,
            width: 320,
            height: 240,
            orientation: Orientation::UPRIGHT,
            pixel_aspect: None,
            color: Default::default(),
            hdr: Default::default(),
            scanning: None,
        }
    }

    #[test]
    fn kinds_of_simple_pictures() {
        let video = video(VideoCodec::Wmv3);
        let scanner = Scanner::new(&video, &[0x4D, 0xF1, 0x0A, 0x11]);
        // two bits for the frame counter, then the type
        assert!(scanner.is_restart(&[0b0001_0000, 0, 0, 0], false));
        assert!(!scanner.is_restart(&[0b0010_0000, 0, 0, 0], true));
        assert!(scanner.is_bidirectional(&[0b0000_0000, 0, 0, 0]));
        assert!(!Scanner::new(&video, &[]).is_restart(&[0b0001_0000, 0, 0, 0], false));
    }
    /// Files of Windows Media have the entry point only in the configuration, in front of which is a byte of flags.
    #[test]
    fn key_pictures_without_entry_points() {
        let config = [
            0x27, 0, 0, 1, 0x0F, 0xDB, 0xFE, 0x27, 0xF1, 0x67, 0x88, 0x80, 0, 0, 1, 0x0E, 0x10, 0x44, 0x9F, 0xC5, 0x9C,
            0x80,
        ];
        let (key, predicted) = ([0xC0, 0x42, 0, 0, 3, 0], [0x80, 0x10, 0x40, 0, 3, 0]);
        let scanner = Scanner::new(&video(VideoCodec::Vc1), &config);
        assert!(scanner.is_restart(&key, true));
        assert!(
            !scanner.is_restart(&key, false),
            "the entry point may be missing for a reason"
        );
        assert!(!scanner.is_restart(&predicted, true));
        assert!(!Scanner::new(&video(VideoCodec::Vc1), &[]).is_restart(&key, true));
        let with_entry_point = [&config[1..], &[0, 0, 1, 0x0D], &key].concat();
        assert!(scanner.is_restart(&with_entry_point, false));
    }
}
