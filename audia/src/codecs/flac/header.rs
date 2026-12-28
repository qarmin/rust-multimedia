use crate::{
    crc::crc8,
    error::{Error, Result},
    samples::Channels,
};

const STREAM_INFO_BYTES: usize = 34;
/// Without the optional parts: sync code, block size, sample rate, channels and the shortest number.
const FIXED_BYTES: usize = 4;

const LAYOUT_MASKS: [u32; 8] = [0x4, 0x3, 0x7, 0x33, 0x37, 0x3f, 0x70f, 0x63f];

/// Channels in the order in which FLAC stores them, which is that of the channel mask.
pub(crate) fn channel_layout(count: u8) -> Channels {
    let mask = LAYOUT_MASKS.get(usize::from(count).wrapping_sub(1)).copied();
    Channels::with_mask(u16::from(count), mask.unwrap_or(0))
}

/// The metadata block that describes the whole stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StreamInfo {
    pub(crate) min_block: u16,
    pub(crate) max_block: u16,
    pub(crate) format: StreamFormat,
    /// Samples of one channel, `None` when the encoder did not know.
    pub(crate) samples: Option<u64>,
    /// Of the samples in the form of [`crate::samples::AudioBuffer::write_bytes`]; `None` when the encoder did not compute it.
    pub(crate) md5: Option<[u8; 16]>,
}

/// What every frame has to tell, by itself or by referring to [`StreamInfo`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StreamFormat {
    pub(crate) sample_rate: u32,
    pub(crate) channels: u8,
    pub(crate) bits: u8,
}

impl StreamInfo {
    pub(crate) const BYTES: usize = STREAM_INFO_BYTES;
    /// Longer streams cannot tell their length.
    #[cfg(feature = "repair")]
    pub(crate) const MAX_SAMPLES: u64 = (1 << 36) - 1;

    /// `offset` is the place of `data` in the source.
    pub(crate) fn parse(data: &[u8], offset: u64) -> Result<Self> {
        let Some(data) = data.first_chunk::<STREAM_INFO_BYTES>() else {
            return Err(Error::truncated("the description of the stream is too short", offset));
        };
        let [
            b0,
            b1,
            b2,
            b3,
            _,
            _,
            _,
            _,
            _,
            _,
            packed @ ..,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
        ] = *data;
        let packed = u64::from_be_bytes(packed);
        let mut md5 = [0; 16];
        md5.copy_from_slice(data.last_chunk::<16>().unwrap_or(&[0; 16]));
        let info = Self {
            min_block: u16::from_be_bytes([b0, b1]),
            max_block: u16::from_be_bytes([b2, b3]),
            format: StreamFormat {
                sample_rate: (packed >> 44) as u32,
                channels: ((packed >> 41) & 0x7) as u8 + 1,
                bits: ((packed >> 36) & 0x1f) as u8 + 1,
            },
            samples: Some(packed & 0xf_ffff_ffff).filter(|&samples| samples > 0),
            md5: Some(md5).filter(|md5| *md5 != [0; 16]),
        };
        if info.format.sample_rate == 0 || info.format.bits < 4 {
            let what = "the description of the stream has a senseless rate or number of bits";
            return Err(Error::damaged(what, offset));
        }
        Ok(info)
    }

    /// For streams that start without a description.
    pub(crate) const fn of_frame(header: &FrameHeader, format: StreamFormat) -> Self {
        Self {
            min_block: header.block_size,
            max_block: header.block_size,
            format,
            samples: None,
            md5: None,
        }
    }

    pub(crate) fn to_bytes(self) -> [u8; STREAM_INFO_BYTES] {
        let mut out = [0; STREAM_INFO_BYTES];
        let format = self.format;
        let packed = u64::from(format.sample_rate) << 44
            | u64::from(format.channels - 1) << 41
            | u64::from(format.bits - 1) << 36
            | self.samples.unwrap_or(0);
        let fields = [
            self.min_block.to_be_bytes(),
            self.max_block.to_be_bytes(),
            [0; 2],
            [0; 2],
            [0; 2],
        ];
        let bytes = fields.into_iter().flatten().chain(packed.to_be_bytes());
        let bytes = bytes.chain(self.md5.unwrap_or_default());
        out.iter_mut().zip(bytes).for_each(|(to, from)| *to = from);
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChannelMode {
    Independent(u8),
    /// left, left - right
    LeftSide,
    /// left - right, right
    SideRight,
    /// (left + right) / 2, left - right
    MidSide,
}

impl ChannelMode {
    pub(crate) const fn channels(self) -> u8 {
        match self {
            Self::Independent(count) => count,
            Self::LeftSide | Self::SideRight | Self::MidSide => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FrameHeader {
    /// Whether [`Self::number`] counts samples instead of frames.
    pub(crate) counts_samples: bool,
    pub(crate) number: u64,
    pub(crate) block_size: u16,
    pub(crate) mode: ChannelMode,
    /// `None` refers to [`StreamInfo`].
    sample_rate: Option<u32>,
    bits: Option<u8>,
    /// Length of the header itself, with its checksum.
    pub(crate) bytes: usize,
}

impl FrameHeader {
    /// Longest header with its checksum.
    pub(crate) const MAX_BYTES: usize = 16;

    /// Every header starts with it, the bits under a zero of [`Self::SYNC_MASK`] vary.
    pub(crate) const SYNC: [u8; 2] = [0xff, 0xf8];
    const SYNC_MASK: u8 = 0xfe;

    /// `None` unless `data` starts with a header that breaks no rule and has the right checksum.
    pub(crate) fn parse(data: &[u8]) -> Option<Self> {
        let (&[sync0, sync1, sizes, layout], mut rest) = data.split_first_chunk::<FIXED_BYTES>()?;
        if sync0 != Self::SYNC[0] || sync1 & Self::SYNC_MASK != Self::SYNC[1] || layout & 1 != 0 {
            return None;
        }
        let mode = match layout >> 4 {
            count @ 0..8 => ChannelMode::Independent(count + 1),
            8 => ChannelMode::LeftSide,
            9 => ChannelMode::SideRight,
            10 => ChannelMode::MidSide,
            _ => return None,
        };
        let bits = match (layout >> 1) & 0x7 {
            0 => None,
            1 => Some(8),
            2 => Some(12),
            4 => Some(16),
            5 => Some(20),
            6 => Some(24),
            7 => Some(32),
            _ => return None,
        };
        let number = read_number(&mut rest)?;
        let block_size = match sizes >> 4 {
            0 => return None,
            1 => 192,
            power @ 2..6 => 144 << power,
            6 => u16::from(read_u8(&mut rest)?) + 1,
            7 => read_u16(&mut rest)?.checked_add(1)?,
            power => 1 << power,
        };
        let sample_rate = match sizes & 0xf {
            0 => None,
            1 => Some(88_200),
            2 => Some(176_400),
            3 => Some(192_000),
            4 => Some(8000),
            5 => Some(16_000),
            6 => Some(22_050),
            7 => Some(24_000),
            8 => Some(32_000),
            9 => Some(44_100),
            10 => Some(48_000),
            11 => Some(96_000),
            12 => Some(u32::from(read_u8(&mut rest)?) * 1000),
            13 => Some(u32::from(read_u16(&mut rest)?)),
            14 => Some(u32::from(read_u16(&mut rest)?) * 10),
            _ => return None,
        };
        read_u8(&mut rest)?;
        let bytes = data.len() - rest.len();
        let is_right = sample_rate != Some(0) && crc8(data.get(..bytes)?) == 0;
        is_right.then_some(Self {
            counts_samples: sync1 & 1 == 1,
            number,
            block_size,
            mode,
            sample_rate,
            bits,
            bytes,
        })
    }

    /// Fills up what the header leaves out; `None` when there is nothing to fill it with.
    pub(crate) fn format(&self, stream: Option<StreamFormat>) -> Option<StreamFormat> {
        Some(StreamFormat {
            sample_rate: self.sample_rate.or_else(|| Some(stream?.sample_rate))?,
            channels: self.mode.channels(),
            bits: self.bits.or_else(|| Some(stream?.bits))?,
        })
    }
}

fn read_u8(rest: &mut &[u8]) -> Option<u8> {
    let (&byte, after) = rest.split_first()?;
    *rest = after;
    Some(byte)
}

fn read_u16(rest: &mut &[u8]) -> Option<u16> {
    let (&bytes, after) = rest.split_first_chunk()?;
    *rest = after;
    Some(u16::from_be_bytes(bytes))
}

/// The code of UTF-8, extended to 7 bytes with 36 bits.
pub(super) fn read_number(rest: &mut &[u8]) -> Option<u64> {
    const CONTINUATION_BITS: u32 = 6;
    let first = read_u8(rest)?;
    let following = match first.leading_ones() {
        0 => return Some(u64::from(first)),
        ones @ 2..=7 => ones - 1,
        _ => return None,
    };
    let mut number = u64::from(first & (0x3f_u8 >> following));
    for _ in 0..following {
        let byte = read_u8(rest)?;
        if byte.leading_ones() != 1 {
            return None;
        }
        number = number << CONTINUATION_BITS | u64::from(byte & 0x3f);
    }
    Some(number)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_checksum(header: &[u8]) -> Vec<u8> {
        let mut data = header.to_vec();
        data.push(crc8(header));
        data
    }

    #[test]
    fn a_number_of_seven_bytes() {
        // The example of RFC 9639, section 9.1.5.
        let mut data: &[u8] = &[0xfe, 0xaf, 0x9f, 0xb5, 0xa3, 0xb8, 0x80];
        assert_eq!(read_number(&mut data), Some(51_000_000_000));
        assert!(data.is_empty());
        assert_eq!(read_number(&mut [0xc2, 0x80].as_slice()), Some(0x80));
        assert_eq!(read_number(&mut [0x80].as_slice()), None);
        assert_eq!(read_number(&mut [0xff, 0x80].as_slice()), None);
        assert_eq!(read_number(&mut [0xe1, 0x80, 0x00].as_slice()), None);
    }

    #[test]
    fn headers_with_and_without_optional_parts() {
        let plain = FrameHeader::parse(&with_checksum(&[0xff, 0xf8, 0xc9, 0xa8, 5])).unwrap();
        assert_eq!((plain.number, plain.block_size, plain.bytes), (5, 4096, 6));
        assert_eq!((plain.mode, plain.counts_samples), (ChannelMode::MidSide, false));
        let format = StreamFormat {
            sample_rate: 44_100,
            channels: 2,
            bits: 16,
        };
        assert_eq!(plain.format(None), Some(format));

        let full = [0xff, 0xf9, 0x7e, 0x70, 0xc2, 0x80, 0xff, 0xfe, 0x96, 0x00];
        let full = FrameHeader::parse(&with_checksum(&full)).unwrap();
        assert_eq!((full.number, full.block_size, full.bytes), (0x80, 0xffff, 11));
        assert_eq!((full.mode, full.counts_samples), (ChannelMode::Independent(8), true));
        assert_eq!(full.format(None), None);
        assert_eq!(full.format(Some(format)).unwrap().sample_rate, 384_000);
    }

    #[test]
    fn broken_rules_and_checksums_are_refused() {
        for header in [
            [0xff, 0xfa, 0xc9, 0xa8, 5],
            [0xff, 0xf8, 0x09, 0xa8, 5],
            [0xff, 0xf8, 0xcf, 0xa8, 5],
            [0xff, 0xf8, 0xc9, 0xb8, 5],
            [0xff, 0xf8, 0xc9, 0xa6, 5],
            [0xff, 0xf8, 0xc9, 0xa9, 5],
        ] {
            assert_eq!(FrameHeader::parse(&with_checksum(&header)), None, "{header:x?}");
        }
        let mut data = with_checksum(&[0xff, 0xf8, 0xc9, 0xa8, 5]);
        assert_eq!(FrameHeader::parse(&data[..5]), None);
        data[4] ^= 1;
        assert_eq!(FrameHeader::parse(&data), None);
    }

    #[test]
    fn the_description_survives_a_round_trip() {
        let info = StreamInfo {
            min_block: 4096,
            max_block: 4608,
            format: StreamFormat {
                sample_rate: 655_350,
                channels: 8,
                bits: 32,
            },
            samples: Some(0xf_ffff_ffff),
            md5: Some([7; 16]),
        };
        assert_eq!(StreamInfo::parse(&info.to_bytes(), 0).unwrap(), info);
        assert!(StreamInfo::parse(&[0; 34], 0).unwrap_err().is_damage());
        assert_eq!(channel_layout(6), Channels::with_mask(6, 0x3f));
    }
}
