//! What becomes of interlaced pictures.

use crate::probe::Scanning;

/// Whether interlaced pictures become progressive ones by [`Deinterlacer`](crate::encode::Deinterlacer). Their number
/// stays the same. The encoders write progressive video, so that fields left in the pictures are seen as combs wherever
/// something moves. Streams with [`Scanning::SeparateFields`] stay as they are.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Deinterlacing {
    #[default]
    Never,
    /// Where the stream or its container says that it is interlaced, see [`scanning`](crate::probe::scanning). Pictures of MPEG-2
    /// and H.264 whose headers say that they were taken in one go stay as they are, as those of films on DVDs.
    WhereMarked,
    /// For recordings that do not say so. The top field is taken as the first one unless the stream says otherwise.
    Always,
}

impl Deinterlacing {
    /// Whether the top field of the pictures to change comes first, `None` when they stay as they are.
    pub(super) fn top_first(self, scanning: Option<Scanning>) -> Option<bool> {
        match (self, scanning) {
            // a single field has no other lines between its own
            (Self::Never, _) | (_, Some(Scanning::SeparateFields)) => None,
            (_, Some(Scanning::Interlaced { top_first })) => Some(top_first.unwrap_or(true)),
            (Self::Always, _) => Some(true),
            (Self::WhereMarked, _) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_fields_stay() {
        for deinterlacing in [Deinterlacing::WhereMarked, Deinterlacing::Always] {
            assert_eq!(deinterlacing.top_first(Some(Scanning::SeparateFields)), None);
        }
    }

    #[test]
    fn unmarked_videos_change_only_when_asked_for() {
        let bottom_first = Some(Scanning::Interlaced { top_first: Some(false) });
        let unsure = Some(Scanning::Interlaced { top_first: None });
        let of = |deinterlacing: Deinterlacing| {
            [None, Some(Scanning::Progressive), bottom_first, unsure].map(|scanning| deinterlacing.top_first(scanning))
        };
        assert_eq!(of(Deinterlacing::Never), [None; 4]);
        assert_eq!(of(Deinterlacing::WhereMarked), [None, None, Some(false), Some(true)]);
        assert_eq!(
            of(Deinterlacing::Always),
            [Some(true), Some(true), Some(false), Some(true)]
        );
    }
}
