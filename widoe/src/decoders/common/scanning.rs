//! Whether the pictures of a video consist of fields.

use std::fmt;

/// How the lines of the pictures were taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scanning {
    Progressive,
    /// Every other line belongs to a field, and the two fields of a frame to different moments.
    Interlaced {
        /// Whether the field with the first line is shown first, `None` when nothing says so.
        top_first: Option<bool>,
    },
    /// Interlaced too, but every picture of the stream is a single field with half of the lines, and decoders hand them out
    /// like that. Only HEVC has such streams.
    SeparateFields,
}

impl Scanning {
    /// Fields from the number that both `fiel` of `QuickTime` and `FieldOrder` of Matroska have for their order. The text of
    /// `QuickTime` has 9 and 14 the other way round, its constants (`kQTFieldDetailSpatialFirstLineEarly` and `Late`) and
    /// files do not.
    pub const fn of_fields(order: u8) -> Self {
        let top_first = match order {
            1 | 9 => Some(true),
            6 | 14 => Some(false),
            _ => None,
        };
        Self::Interlaced { top_first }
    }

    /// What a container says about a stream that says this, `None` when neither tells anything. The stream knows better.
    #[must_use]
    pub const fn or_of_container(stream: Option<Self>, container: Option<Self>) -> Option<Self> {
        match (stream, container) {
            (None, _) | (Some(Self::Interlaced { top_first: None }), Some(Self::Interlaced { .. })) => container,
            _ => stream,
        }
    }
}

impl fmt::Display for Scanning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Progressive => "progressive",
            Self::SeparateFields => "interlaced, one field in every picture",
            Self::Interlaced { top_first: None } => "interlaced",
            Self::Interlaced { top_first: Some(true) } => "interlaced, top field first",
            Self::Interlaced { top_first: Some(false) } => "interlaced, bottom field first",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::Scanning;

    #[test]
    fn containers_fill_in_what_the_stream_leaves_out() {
        let fields = |top_first| Some(Scanning::Interlaced { top_first });
        let progressive = Some(Scanning::Progressive);
        for (stream, container, wanted) in [
            (None, None, None),
            (None, progressive, progressive),
            (progressive, fields(Some(true)), progressive),
            (fields(None), fields(Some(false)), fields(Some(false))),
            (fields(None), progressive, fields(None)),
            (fields(Some(true)), fields(Some(false)), fields(Some(true))),
            (
                Some(Scanning::SeparateFields),
                fields(Some(true)),
                Some(Scanning::SeparateFields),
            ),
        ] {
            assert_eq!(Scanning::or_of_container(stream, container), wanted);
        }
    }

    #[test]
    fn orders_have_numbers() {
        let top_first = |order| match Scanning::of_fields(order) {
            Scanning::Interlaced { top_first } => top_first,
            _ => unreachable!(),
        };
        assert_eq!([1, 9, 6, 14].map(top_first), [true, true, false, false].map(Some));
        assert_eq!([0, 2, 7].map(top_first), [None; 3]);
    }
}
