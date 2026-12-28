use core::fmt;

/// Set of loudspeaker positions, with the bits of the channel mask of `WAVEFORMATEXTENSIBLE`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(transparent))]
pub struct Speakers(u32);

impl Speakers {
    pub const FRONT_LEFT: Self = Self(1);
    pub const FRONT_RIGHT: Self = Self(1 << 1);
    pub const FRONT_CENTER: Self = Self(1 << 2);
    pub const LOW_FREQUENCY: Self = Self(1 << 3);
    pub const BACK_LEFT: Self = Self(1 << 4);
    pub const BACK_RIGHT: Self = Self(1 << 5);
    pub const FRONT_LEFT_OF_CENTER: Self = Self(1 << 6);
    pub const FRONT_RIGHT_OF_CENTER: Self = Self(1 << 7);
    pub const BACK_CENTER: Self = Self(1 << 8);
    pub const SIDE_LEFT: Self = Self(1 << 9);
    pub const SIDE_RIGHT: Self = Self(1 << 10);

    pub const fn from_mask(mask: u32) -> Self {
        Self(mask)
    }

    pub const fn mask(self) -> u32 {
        self.0
    }

    #[must_use]
    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

/// Number of channels and, where known, the loudspeakers they belong to.
///
/// Decoders deliver known channels in the order of the bits of [`Speakers`], whatever the order of the codec is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(from = "crate::stored::StoredChannels"))]
pub struct Channels {
    count: u16,
    speakers: Option<Speakers>,
}

impl Channels {
    pub const MONO: Self = Self::at_speakers(Speakers::FRONT_CENTER);
    pub const STEREO: Self = Self::at_speakers(Speakers::FRONT_LEFT.with(Speakers::FRONT_RIGHT));

    /// Channels without stated positions; one and two of them can only mean mono and stereo.
    pub const fn new(count: u16) -> Self {
        match count {
            1 => Self::MONO,
            2 => Self::STEREO,
            _ => Self { count, speakers: None },
        }
    }

    pub const fn at_speakers(speakers: Speakers) -> Self {
        Self {
            count: speakers.mask().count_ones() as u16,
            speakers: Some(speakers),
        }
    }

    /// Ignores a mask that does not fit the number of channels.
    pub const fn with_mask(count: u16, mask: u32) -> Self {
        if mask.count_ones() == count as u32 && count > 0 {
            Self::at_speakers(Speakers::from_mask(mask))
        } else {
            Self::new(count)
        }
    }

    /// The positions that Vorbis and Opus give to their channels.
    #[cfg(any(feature = "vorbis", feature = "ogg", feature = "opus"))]
    pub(crate) fn in_vorbis_order(count: u8) -> Self {
        let mask = match count {
            3 => 0x7,
            4 => 0x33,
            5 => 0x37,
            6 => 0x3f,
            7 => 0x70f,
            8 => 0x63f,
            _ => 0,
        };
        Self::with_mask(u16::from(count), mask)
    }

    /// For each channel of [`Self::in_vorbis_order`], its place in the stream; nothing when the order is the same.
    #[cfg(any(feature = "vorbis", feature = "ogg", feature = "opus"))]
    pub(crate) const fn vorbis_order(count: usize) -> &'static [usize] {
        match count {
            3 => &[0, 2, 1],
            5 => &[0, 2, 1, 3, 4],
            6 => &[0, 2, 1, 5, 3, 4],
            7 => &[0, 2, 1, 6, 5, 3, 4],
            8 => &[0, 2, 1, 7, 5, 6, 3, 4],
            _ => &[],
        }
    }

    pub const fn count(self) -> u16 {
        self.count
    }

    pub const fn speakers(self) -> Option<Speakers> {
        self.speakers
    }
}

impl fmt::Display for Channels {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if *self == Self::MONO {
            return f.write_str("mono");
        }
        if *self == Self::STEREO {
            return f.write_str("stereo");
        }
        match self.speakers {
            Some(speakers) if speakers.contains(Speakers::LOW_FREQUENCY) => write!(f, "{}.1", self.count - 1),
            Some(_) => write!(f, "{}.0", self.count),
            None => write!(f, "{} channels", self.count),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_usual_layouts() {
        assert_eq!(Channels::new(1).to_string(), "mono");
        assert_eq!(Channels::with_mask(2, 3).to_string(), "stereo");
        assert_eq!(Channels::with_mask(6, 0x3f).to_string(), "5.1");
        assert_eq!(Channels::with_mask(4, 0x33).to_string(), "4.0");
        assert_eq!(Channels::with_mask(6, 3), Channels::new(6));
        assert_eq!(Channels::with_mask(0, 0).to_string(), "0 channels");
    }
}
