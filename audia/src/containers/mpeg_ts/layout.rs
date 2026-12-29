//! Where the packets of MPEG-TS lie in a file, which may have other bytes between them.

pub(super) const SYNC: u8 = 0x47;
pub(super) const PACKET_BYTES: usize = 188;
/// Packets of Blu-ray and cameras begin with a time of 4 bytes, those of some receivers end with 16 bytes for correction.
pub(super) const LAYOUTS: [Layout; 3] = [Layout::plain(188, 0), Layout::plain(192, 4), Layout::plain(204, 0)];
/// Recordings of a network keep the header of RTP in front of every seven packets.
const OF_RTP: Layout = Layout {
    has_rtp: true,
    ..Layout::plain(PACKET_BYTES, 0)
};
pub(super) const RTP_HEADER_BYTES: usize = 12;
const RTP_PACKETS: usize = 7;
/// Packets that have to follow each other when a file is recognized.
pub(super) const SURE_PACKETS: usize = 5;
pub(super) const LONGEST_STRIDE: usize = 204;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Layout {
    pub(super) stride: usize,
    pub(super) start: usize,
    pub(super) has_rtp: bool,
}

impl Layout {
    const fn plain(stride: usize, start: usize) -> Self {
        Self {
            stride,
            start,
            has_rtp: false,
        }
    }

    /// Bytes after which the file repeats its form.
    pub(super) const fn group_bytes(self) -> usize {
        if self.has_rtp {
            RTP_HEADER_BYTES + RTP_PACKETS * PACKET_BYTES
        } else {
            self.stride
        }
    }

    pub(super) fn find(start: &[u8]) -> Option<Self> {
        if let Some(packets) = start.get(RTP_HEADER_BYTES..)
            && is_rtp_header(start)
            && OF_RTP.has_syncs(packets)
        {
            return Some(OF_RTP);
        }
        LAYOUTS.into_iter().find(|layout| layout.has_syncs(start))
    }

    fn has_syncs(self, start: &[u8]) -> bool {
        let places = start.iter().skip(self.start).step_by(self.stride);
        start.len() >= self.stride * 2 && places.take(SURE_PACKETS).all(|&byte| byte == SYNC)
    }
}

/// Whether the header of RTP (RFC 3550) begins here, as far as the bytes reach.
pub(super) fn is_rtp_header(data: &[u8]) -> bool {
    const VERSION_WITHOUT_EXTRAS: u8 = 0x80;
    const MARKER: u8 = 0x80;
    /// RFC 3551.
    const MPEG_TS: u8 = 33;
    let [VERSION_WITHOUT_EXTRAS, kind, ..] = data else {
        return false;
    };
    kind & !MARKER == MPEG_TS && data.get(RTP_HEADER_BYTES).is_none_or(|&byte| byte == SYNC)
}

#[cfg(test)]
mod tests {
    use alloc::{vec, vec::Vec};

    use super::*;

    #[test]
    fn packets_are_found_with_what_lies_between_them() {
        let packet = [&[SYNC][..], &[0; PACKET_BYTES - 1]].concat();
        let file = |before: &[u8], behind: usize| -> Vec<u8> {
            let group = [before, &packet, &vec![0; behind]].concat();
            group.repeat(SURE_PACKETS)
        };
        for (data, stride) in [(file(&[], 0), 188), (file(&[0; 4], 0), 192), (file(&[], 16), 204)] {
            assert_eq!(Layout::find(&data).map(|layout| layout.stride), Some(stride));
        }
        let mut header = vec![0x80, 33];
        header.resize(RTP_HEADER_BYTES, 0);
        let of_network = [header, packet.repeat(RTP_PACKETS)].concat();
        assert_eq!(Layout::find(&of_network), Some(OF_RTP));
        assert_eq!(Layout::find(&of_network[1..]), None);
    }
}
