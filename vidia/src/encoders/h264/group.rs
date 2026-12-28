//! The order in which pictures are coded when some of them are predicted from later ones: the last picture of a group first, then the one in the
//! middle, then those between them.

/// The most pictures that one group has. Every doubling needs another picture in the memory of a decoder.
pub(super) const LARGEST: usize = 4;
/// Pictures that a decoder may have to keep back before it can show one.
pub(super) const DELAY: i64 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    Key,
    /// Predicted from pictures shown before it.
    Forward,
    /// Between two others and used for more of them.
    Middle,
    /// Between two others and used for nothing.
    Leaf,
}

impl Role {
    pub(super) const fn is_reference(self) -> bool {
        !matches!(self, Self::Leaf)
    }

    pub(super) const fn is_between(self) -> bool {
        matches!(self, Self::Middle | Self::Leaf)
    }
}

/// The pictures that are coded together in the order of coding, by their place among them: a key picture, a group or one after the other.
pub(super) fn order(size: usize, key: bool, grouped: bool) -> Vec<(usize, Role)> {
    if key {
        return vec![(0, Role::Key)];
    }
    if !grouped {
        return (0..size).map(|place| (place, Role::Forward)).collect();
    }
    let mut out = vec![(size - 1, Role::Forward)];
    between(0, size - 1, &mut out);
    out
}

/// Orders the pictures from `first` to the one before `end`.
fn between(first: usize, end: usize, out: &mut Vec<(usize, Role)>) {
    if first >= end {
        return;
    }
    let middle = first.midpoint(end - 1);
    out.push((middle, if end - first > 1 { Role::Middle } else { Role::Leaf }));
    between(first, middle, out);
    between(middle + 1, end, out);
}
