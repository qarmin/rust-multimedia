//! Sound whose frames need not match the packets. Recordings are cut and joined between any two bytes, so frames that
//! are incomplete or missing are no damage here, only ones that are in place and wrong inside.

use super::{Fault, aac, ac3, frames};

/// A codec whose frames tell their size.
pub(super) trait Frames: Send {
    /// Bytes of the frame that begins with the data.
    fn size(&self, data: &[u8]) -> Option<usize>;

    fn check(&mut self, frame: &[u8]) -> Result<(), Fault>;
}

/// Enough for the headers of all formats.
const LONGEST_HEADER: usize = 7;

pub(super) struct Stream {
    frames: Box<dyn Frames>,
    /// The end of the packets before, from the start of a frame on.
    rest: Vec<u8>,
    /// Where in `rest` packets start, and their offsets.
    starts: Vec<(usize, u64)>,
    /// A frame was found, so the data is what the container says.
    pub(super) has_frames: bool,
}

impl Stream {
    pub(super) fn new(frames: impl Frames + 'static) -> Self {
        Self {
            frames: Box::new(frames),
            rest: Vec::new(),
            starts: Vec::new(),
            has_frames: false,
        }
    }

    fn packet_at(&self, at: usize) -> u64 {
        let before = self.starts.iter().rfind(|(start, _)| *start <= at);
        before.map_or(0, |&(_, offset)| offset)
    }

    /// Checks the frames that are complete with this packet and tells about the first broken one, with the offset of the
    /// packet that it starts in.
    pub(super) fn check(&mut self, packet: &[u8], offset: u64) -> Result<(), (Fault, u64)> {
        let mut data = std::mem::take(&mut self.rest);
        self.starts.push((data.len(), offset));
        data.extend_from_slice(packet);
        let mut result = Ok(());
        let mut at = 0;
        while let Some(rest) = data.get(at..).filter(|rest| rest.len() >= LONGEST_HEADER) {
            let Some(size) = self.frames.size(rest) else {
                at += 1;
                continue;
            };
            let Some((frame, next)) = rest.split_at_checked(size) else {
                break;
            };
            // a frame that ends with the packet is in place, others need the next header as a witness
            if !next.is_empty() && next.len() < LONGEST_HEADER {
                break;
            }
            if !next.is_empty() && self.frames.size(next).is_none() {
                at += 1;
                continue;
            }
            self.has_frames = true;
            let checked = self.frames.check(frame);
            result = result.and_then(|()| checked.map_err(|what| (what, self.packet_at(at))));
            at += size;
        }
        let at = at.min(data.len());
        let first = self.packet_at(at);
        self.starts.retain(|&(start, _)| start > at);
        self.starts.iter_mut().for_each(|(start, _)| *start -= at);
        self.starts.insert(0, (0, first));
        data.drain(..at);
        self.rest = data;
        result
    }
}

pub(super) struct Ac3;

impl Frames for Ac3 {
    fn size(&self, data: &[u8]) -> Option<usize> {
        ac3::frame_size(data)
    }

    fn check(&mut self, frame: &[u8]) -> Result<(), Fault> {
        frames::check_ac3(frame).map_err(|(what, _)| what)
    }
}

pub(super) struct Adts;

/// `adts_frame`, ISO/IEC 14496-3 section 1.A.2.2.
struct AdtsHeader {
    config: aac::Config,
    size: usize,
    /// Bytes in front of the sound.
    head: usize,
    has_more_blocks: bool,
}

impl AdtsHeader {
    fn parse(data: &[u8]) -> Option<Self> {
        const SYNC: u8 = 0xFF;
        const CHECKSUM: usize = 2;
        let &[SYNC, flags, format, channels, length, rest, last, ..] = data else {
            return None;
        };
        let (sync, layer, has_no_checksum) = (flags >> 4, flags >> 1 & 3, flags & 1 == 1);
        let config = aac::Config::of_adts(format >> 6, format >> 2 & 0xF)?;
        let size = usize::from(channels & 3) << 11 | usize::from(length) << 3 | usize::from(rest >> 5);
        let head = LONGEST_HEADER + if has_no_checksum { 0 } else { CHECKSUM };
        let is_header = sync == 0xF && layer == 0 && size > head;
        is_header.then_some(Self {
            config,
            size,
            head,
            has_more_blocks: last & 3 != 0,
        })
    }
}

impl Frames for Adts {
    fn size(&self, data: &[u8]) -> Option<usize> {
        AdtsHeader::parse(data).map(|header| header.size)
    }

    fn check(&mut self, frame: &[u8]) -> Result<(), Fault> {
        match AdtsHeader::parse(frame) {
            Some(header) if !header.has_more_blocks => {
                aac::check(&header.config, frame.get(header.head..).unwrap_or_default())
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame of 14 bytes with one silent channel.
    const FRAME: [u8; 14] = [0xFF, 0xF1, 0x50, 0x40, 0x01, 0xDF, 0xFC, 0, 0, 0, 0b111, 0, 0, 0];

    fn stream() -> Stream {
        Stream::new(Adts)
    }

    #[test]
    fn frames_go_on_in_the_next_packet() {
        let mut damaged = FRAME;
        damaged[13] = 1;
        let data = [&FRAME[..], &FRAME, &damaged, &FRAME, &FRAME].concat();
        for size in 1..data.len() {
            let mut stream = stream();
            let faults = (0..)
                .zip(data.chunks(size))
                .filter_map(|(number, packet)| stream.check(packet, number).err());
            let places: Vec<_> = faults.map(|(_, packet)| packet).collect();
            assert_eq!(places, [(2 * FRAME.len() / size) as u64], "{size}");
            assert!(stream.has_frames && stream.rest.len() <= FRAME.len());
        }
    }

    #[test]
    fn cuts_are_no_damage() {
        let mut stream = stream();
        let data = [
            &FRAME[5..],
            &FRAME,
            &FRAME[..9],
            &FRAME,
            &FRAME[8..],
            &FRAME,
            &FRAME,
            &[7; 30],
            &FRAME,
        ]
        .concat();
        assert_eq!(stream.check(&data, 0), Ok(()));
        assert!(stream.has_frames);
    }

    #[test]
    fn other_data_has_no_frames() {
        let mut stream = stream();
        assert_eq!(stream.check(&[0xFF; 4000], 0), Ok(()));
        assert!(!stream.has_frames && stream.rest.len() < LONGEST_HEADER);
    }
}
