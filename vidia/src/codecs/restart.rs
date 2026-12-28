//! Changes to the first packet behind a cut, so that a decoder can start with it.

use super::parameters;
#[cfg(any(feature = "h264", feature = "hevc"))]
use super::{
    nal::{Framing, NalUnits},
    segments::NalCodec,
};
use crate::media::{Packet, Track, VideoCodec};

/// Types of NAL units that matter where two streams meet.
#[cfg(any(feature = "h264", feature = "hevc"))]
#[derive(Debug, Clone, Copy)]
pub(super) struct Splicing {
    type_shift: u32,
    type_mask: u8,
    /// Marks the start of a picture, before everything else.
    delimiter: u8,
    /// A key picture that may go on with the counts of the stream before it, and one that may not, whose slices are the
    /// same otherwise.
    open_key: Option<(u8, u8)>,
}

#[cfg(any(feature = "h264", feature = "hevc"))]
impl Splicing {
    #[cfg(feature = "h264")]
    pub(super) const H264: Self = Self {
        type_shift: 0,
        type_mask: 0x1F,
        delimiter: 9,
        open_key: None,
    };
    /// ITU-T H.265, 7.4.2.2: a clean random access picture turns into a broken link access picture without leading ones.
    #[cfg(feature = "hevc")]
    pub(super) const HEVC: Self = Self {
        type_shift: 1,
        type_mask: 0x3F,
        delimiter: 35,
        open_key: Some((21, 18)),
    };

    const fn type_of(self, header: u8) -> u8 {
        header >> self.type_shift & self.type_mask
    }

    fn is_delimiter(self, unit: &[u8]) -> bool {
        unit.first()
            .is_some_and(|&header| self.type_of(header) == self.delimiter)
    }

    /// The first byte of a unit for the place behind a cut, when it has to be another one.
    fn new_header(self, unit: &[u8]) -> Option<u8> {
        let (open, broken) = self.open_key?;
        let &header = unit.first()?;
        let rest = header & !(self.type_mask << self.type_shift);
        (self.type_of(header) == open).then_some(rest | broken << self.type_shift)
    }
}

/// Knows how packets of a track have to begin.
#[derive(Debug, Clone)]
pub(crate) struct Restart {
    codec: Option<VideoCodec>,
    #[cfg(any(feature = "h264", feature = "hevc"))]
    config: Vec<u8>,
}

/// What a decoder that starts with a packet would miss.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Missing<'m> {
    /// Settings of the container, when they are not those of the track.
    pub(crate) config: Option<&'m [u8]>,
    /// Settings that came inside of earlier packets, as the data of one.
    pub(crate) data: &'m [u8],
    /// Another stream lies before it.
    pub(crate) is_spliced: bool,
}

impl Restart {
    pub(crate) fn new(track: &Track) -> Self {
        Self {
            codec: track.video().map(|video| video.codec),
            #[cfg(any(feature = "h264", feature = "hevc"))]
            config: track.codec_config.clone(),
        }
    }

    /// The data that the packet needs instead of its own, `None` when that will do.
    pub(crate) fn data(&self, packet: &Packet<'_>, missing: Missing<'_>) -> Option<Vec<u8>> {
        let codec = self.codec?;
        #[cfg(any(feature = "h264", feature = "hevc"))]
        if let Some(nal) = NalCodec::of(codec) {
            let config = packet.new_config.as_deref().or(missing.config).unwrap_or(&self.config);
            return completed(&packet.data, (nal.framing_of)(config), nal.splicing, missing);
        }
        // a picture packed behind the first one is predicted from what lies before that
        let first = parameters::packed_picture_test(codec).and_then(|without| without(&packet.data));
        let headers_of = parameters::header_finder(codec);
        let has_own = headers_of.is_none_or(|headers_of| headers_of(&packet.data).is_some());
        let headers = if has_own { &[] } else { missing.data };
        (first.is_some() || !headers.is_empty()).then(|| [headers, first.unwrap_or(&packet.data)].concat())
    }
}

#[cfg(any(feature = "h264", feature = "hevc"))]
fn completed(data: &[u8], framing: Framing, splicing: Splicing, missing: Missing<'_>) -> Option<Vec<u8>> {
    let units = |data| NalUnits::new(data, framing, 0).flatten().map(|(_, unit)| unit);
    let mut sets = units(missing.data)
        .filter(|set| !units(data).any(|unit| unit == *set))
        .peekable();
    let changes = missing.is_spliced && units(data).any(|unit| splicing.new_header(unit).is_some());
    if sets.peek().is_none() && !changes {
        return None;
    }
    let mut completed = Vec::new();
    let mut rest = units(data).peekable();
    // it has to stay the first unit
    if let Some(delimiter) = rest.next_if(|unit| splicing.is_delimiter(unit)) {
        framing.append(delimiter, &mut completed);
    }
    for set in sets {
        framing.append(set, &mut completed);
    }
    for unit in rest {
        let start = completed.len();
        framing.append(unit, &mut completed);
        let header = splicing.new_header(unit).filter(|_| changes);
        let place = completed.len().saturating_sub(unit.len()).max(start);
        if let (Some(header), Some(first)) = (header, completed.get_mut(place)) {
            *first = header;
        }
    }
    Some(completed)
}

#[cfg(all(test, feature = "h264", feature = "hevc"))]
mod tests {
    use super::*;

    const CONFIG: Framing = Framing::StartCodes;

    fn stream(units: &[&[u8]]) -> Vec<u8> {
        let mut data = Vec::new();
        for unit in units {
            CONFIG.append(unit, &mut data);
        }
        data
    }

    #[test]
    fn missing_sets_come_behind_the_delimiter() {
        let sets = stream(&[&[0x67, 1], &[0x68, 2]]);
        let missing = Missing {
            data: &sets,
            ..Missing::default()
        };
        let packet = stream(&[&[9, 0xF0], &[0x68, 2], &[0x65, 3]]);
        let expected = stream(&[&[9, 0xF0], &[0x67, 1], &[0x68, 2], &[0x65, 3]]);
        assert_eq!(
            completed(&packet, CONFIG, Splicing::H264, missing),
            Some(expected.clone())
        );
        assert_eq!(completed(&expected, CONFIG, Splicing::H264, missing), None);
    }

    #[test]
    fn an_open_key_picture_becomes_a_broken_link() {
        let missing = Missing {
            is_spliced: true,
            ..Missing::default()
        };
        let packet = stream(&[&[35 << 1, 1], &[21 << 1, 1, 7], &[21 << 1, 1, 8]]);
        let expected = stream(&[&[35 << 1, 1], &[18 << 1, 1, 7], &[18 << 1, 1, 8]]);
        assert_eq!(completed(&packet, CONFIG, Splicing::HEVC, missing), Some(expected));
        assert_eq!(completed(&packet, CONFIG, Splicing::HEVC, Missing::default()), None);
    }
}
