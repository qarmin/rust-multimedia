//! What the bits of a fingerprint say: comparisons of areas in an image with a row of twelve notes for each moment. The areas and limits are those of Chromaprint, which learned them.

#[cfg(not(feature = "std"))]
use crate::float::Float as _;

/// How an area is divided into two parts that are compared.
#[derive(Debug, Clone, Copy)]
enum Shape {
    /// All of it with nothing.
    Whole,
    /// The upper half of the notes with the lower one.
    Bands,
    /// The later half with the earlier one.
    Halves,
    /// Two opposite quarters with the others.
    Corners,
    /// The middle third of the notes with the rest.
    MiddleBands,
    /// The middle third of the time with the rest.
    MiddleThird,
}

#[derive(Debug, Clone, Copy)]
struct Classifier {
    shape: Shape,
    /// First note and number of notes.
    note: usize,
    notes: usize,
    /// Number of moments.
    len: usize,
    limits: [f64; 3],
}

const fn classifier(shape: Shape, note: usize, notes: usize, len: usize, limits: [f64; 3]) -> Classifier {
    Classifier {
        shape,
        note,
        notes,
        len,
        limits,
    }
}

#[rustfmt::skip]
const CLASSIFIERS: [Classifier; 16] = [
    classifier(Shape::Whole, 4, 3, 15, [1.98215, 2.35817, 2.63523]),
    classifier(Shape::MiddleBands, 4, 6, 15, [-1.03809, -0.651211, -0.282167]),
    classifier(Shape::Bands, 0, 4, 16, [-0.298702, 0.119262, 0.558497]),
    classifier(Shape::Corners, 8, 2, 12, [-0.105439, 0.0153946, 0.135898]),
    classifier(Shape::Corners, 4, 4, 8, [-0.142891, 0.0258736, 0.200632]),
    classifier(Shape::MiddleBands, 0, 3, 5, [-0.826319, -0.590612, -0.368214]),
    classifier(Shape::Bands, 2, 2, 9, [-0.557409, -0.233035, 0.0534525]),
    classifier(Shape::Halves, 7, 3, 4, [-0.0646826, 0.00620476, 0.0784847]),
    classifier(Shape::Halves, 6, 2, 16, [-0.192387, -0.029699, 0.215855]),
    classifier(Shape::Halves, 1, 3, 2, [-0.0397818, -0.00568076, 0.0292026]),
    classifier(Shape::MiddleThird, 10, 1, 15, [-0.53823, -0.369934, -0.190235]),
    classifier(Shape::Corners, 6, 2, 10, [-0.124877, 0.0296483, 0.139239]),
    classifier(Shape::Halves, 1, 1, 14, [-0.101475, 0.0225617, 0.231971]),
    classifier(Shape::Corners, 5, 6, 4, [-0.0799915, -0.00729616, 0.063262]),
    classifier(Shape::Bands, 9, 2, 12, [-0.272556, 0.019424, 0.302559]),
    classifier(Shape::Corners, 4, 2, 14, [-0.164292, -0.0321188, 0.0846339]),
];

const GRAY: [u32; 4] = [0, 1, 3, 2];

/// The word of an image that is empty.
pub(super) const SILENT_WORD: u32 = silent_word();

#[expect(clippy::indexing_slicing, reason = "computed while compiling")]
const fn silent_word() -> u32 {
    let (mut word, mut index) = (0, 0);
    while index < CLASSIFIERS.len() {
        let limits = CLASSIFIERS[index].limits;
        let step = (0.0 >= limits[0]) as usize + (0.0 >= limits[1]) as usize + (0.0 >= limits[2]) as usize;
        word = word << 2 | GRAY[step];
        index += 1;
    }
    word
}

pub(super) const NOTES: usize = 12;
/// Moments that the longest area takes.
pub(super) const WINDOW: usize = 16;

/// Sums over the rows of an image, of which only as many are kept as the areas need.
#[derive(Debug, Clone, Default)]
pub(super) struct Image {
    /// Sums of everything before a row and before a note.
    sums: [[f64; NOTES + 1]; WINDOW + 1],
    rows: usize,
}

impl Image {
    /// Adds a row and gives the next word of the fingerprint, when there are enough rows.
    pub(super) fn push(&mut self, row: &[f64; NOTES]) -> Option<u32> {
        let last = self.sums.last().copied().unwrap_or_default();
        self.sums.rotate_left(1);
        let mut sum = 0.0;
        if let Some([_, next @ ..]) = self.sums.last_mut() {
            for ((to, before), value) in next.iter_mut().zip(last.iter().skip(1)).zip(row) {
                sum += value;
                *to = before + sum;
            }
        }
        self.rows += 1;
        (self.rows >= WINDOW).then(|| self.word())
    }

    fn word(&self) -> u32 {
        CLASSIFIERS.iter().fold(0, |word, classifier| {
            let value = self.value(classifier);
            let step = classifier.limits.iter().filter(|&&limit| value >= limit).count();
            word << 2 | GRAY.get(step).copied().unwrap_or(0)
        })
    }

    /// Sum of an area, given by the borders of its moments and notes.
    fn area(&self, [from, to]: [usize; 2], [low, high]: [usize; 2]) -> f64 {
        let at = |row: usize, note: usize| self.sums.get(row).and_then(|row| row.get(note)).copied().unwrap_or(0.0);
        at(to, high) - at(from, high) - at(to, low) + at(from, low)
    }

    fn value(&self, classifier: &Classifier) -> f64 {
        let &Classifier {
            shape,
            note,
            notes,
            len,
            ..
        } = classifier;
        let time = [0, len];
        let all = [note, note + notes];
        let (half, middle) = (len / 2, note + notes / 2);
        let (first, second) = match shape {
            Shape::Whole => (self.area(time, all), 0.0),
            Shape::Bands => (self.area(time, [middle, note + notes]), self.area(time, [note, middle])),
            Shape::Halves => (self.area([half, len], all), self.area([0, half], all)),
            Shape::Corners => {
                let (low, high) = ([note, middle], [middle, note + notes]);
                (
                    self.area([0, half], high) + self.area([half, len], low),
                    self.area([0, half], low) + self.area([half, len], high),
                )
            }
            Shape::MiddleBands => {
                let third = notes / 3;
                let part = [note + third, note + 2 * third];
                (
                    self.area(time, part),
                    self.area(time, [note, part[0]]) + self.area(time, [part[1], note + notes]),
                )
            }
            Shape::MiddleThird => {
                let third = len / 3;
                (
                    self.area([third, 2 * third], all),
                    self.area([0, third], all) + self.area([2 * third, len], all),
                )
            }
        };
        ((1.0 + first) / (1.0 + second)).ln()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_gives_the_silent_word() {
        let mut image = Image::default();
        for _ in 0..WINDOW {
            image.push(&[1.0; NOTES]);
        }
        let words: Vec<_> = (0..WINDOW).filter_map(|_| image.push(&[0.0; NOTES])).collect();
        assert_ne!(words.first(), Some(&SILENT_WORD));
        assert_eq!(words.last(), Some(&SILENT_WORD));
    }
}
