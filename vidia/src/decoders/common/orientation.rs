//! How players turn the pictures of a video before they show them.

/// Clockwise.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Rotation {
    #[default]
    None,
    Clockwise90,
    Half,
    Clockwise270,
}

impl Rotation {
    const fn quarters(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Clockwise90 => 1,
            Self::Half => 2,
            Self::Clockwise270 => 3,
        }
    }

    const fn of_quarters(quarters: u8) -> Self {
        match quarters % 4 {
            1 => Self::Clockwise90,
            2 => Self::Half,
            3 => Self::Clockwise270,
            _ => Self::None,
        }
    }

    pub const fn degrees(self) -> u16 {
        self.quarters() as u16 * 90
    }
}

/// What a player does with the decoded picture: mirrors it left to right if it is `mirrored`, then turns it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Orientation {
    pub rotation: Rotation,
    pub mirrored: bool,
}

impl Orientation {
    pub const UPRIGHT: Self = Self::turned(Rotation::None);

    pub const fn turned(rotation: Rotation) -> Self {
        Self {
            rotation,
            mirrored: false,
        }
    }

    pub const fn mirrored(rotation: Rotation) -> Self {
        Self {
            rotation,
            mirrored: true,
        }
    }

    pub const fn is_upright(self) -> bool {
        matches!(self.rotation, Rotation::None) && !self.mirrored
    }

    /// Whether rows of the decoded picture are shown as columns.
    pub const fn is_on_side(self) -> bool {
        matches!(self.rotation, Rotation::Clockwise90 | Rotation::Clockwise270)
    }

    /// Width and height that a decoded picture of the given size is shown with, and the other way round.
    pub const fn size_of<T: Copy>(self, (width, height): (T, T)) -> (T, T) {
        if self.is_on_side() {
            (height, width)
        } else {
            (width, height)
        }
    }

    /// Where the sample shown at `(x, y)` lies in the decoded picture, whose size is `(width, height)`.
    pub const fn source_of(self, (x, y): (usize, usize), (width, height): (usize, usize)) -> (usize, usize) {
        let (x, y) = match self.rotation {
            Rotation::None => (x, y),
            Rotation::Clockwise90 => (y, height - 1 - x),
            Rotation::Half => (width - 1 - x, height - 1 - y),
            Rotation::Clockwise270 => (width - 1 - y, x),
        };
        if self.mirrored { (width - 1 - x, y) } else { (x, y) }
    }

    /// How to turn a decoded picture that players show with `self`, so that it lies like the decoded pictures of a
    /// video that they show with `other`.
    #[must_use]
    pub const fn relative_to(self, other: Self) -> Self {
        let (own, wanted) = (self.rotation.quarters(), other.rotation.quarters());
        let quarters = if other.mirrored {
            wanted + 4 - own
        } else {
            own + 4 - wanted
        };
        Self {
            rotation: Rotation::of_quarters(quarters),
            mirrored: self.mirrored != other.mirrored,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> impl Iterator<Item = Orientation> {
        (0..4).flat_map(|quarters| {
            let rotation = Rotation::of_quarters(quarters);
            [Orientation::turned(rotation), Orientation::mirrored(rotation)]
        })
    }

    fn shown(picture: &[u8], size: (usize, usize), orientation: Orientation) -> Vec<u8> {
        let (width, height) = orientation.size_of(size);
        let places = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
        let sources = places.map(|place| orientation.source_of(place, size));
        sources.map(|(x, y)| picture[y * size.0 + x]).collect()
    }

    #[test]
    fn pictures_are_mirrored_before_they_are_turned() {
        let look = |orientation| shown(b"abcdef", (3, 2), orientation);
        assert_eq!(look(Orientation::turned(Rotation::Clockwise90)), b"daebfc");
        assert_eq!(look(Orientation::turned(Rotation::Half)), b"fedcba");
        assert_eq!(look(Orientation::turned(Rotation::Clockwise270)), b"cfbead");
        assert_eq!(look(Orientation::mirrored(Rotation::None)), b"cbafed");
        assert_eq!(look(Orientation::mirrored(Rotation::Clockwise90)), b"fcebda");
        assert_eq!(look(Orientation::mirrored(Rotation::Half)), b"defabc");
        assert_eq!(look(Orientation::mirrored(Rotation::Clockwise270)), b"adbecf");
    }

    #[test]
    fn a_relative_turn_makes_two_videos_look_the_same() {
        const SIZE: (usize, usize) = (3, 2);
        for own in all() {
            for wanted in all() {
                let turn = own.relative_to(wanted);
                let picture = shown(b"abcdef", SIZE, turn);
                let twice = shown(&picture, turn.size_of(SIZE), wanted);
                assert_eq!(twice, shown(b"abcdef", SIZE, own), "{own:?} {wanted:?}");
            }
        }
    }
}
