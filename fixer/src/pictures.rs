//! Whether a video or an animation shows the pictures of the original. Counts of frames and errors do not tell: a picture may decode without an
//! error and still show something else.

use std::{
    collections::HashMap,
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::Path,
};

use imagia::{ColorType, Decode};
use serde::{Deserialize, Serialize};
use vidia::{
    Cancel, Limits, MappedFile, VideoReader,
    media::{Frame, Plane},
};

use crate::kind::Kind;

/// Decoding threads of one worker, of which several run at once.
const THREADS: usize = 4;

/// The pictures of a video next to those of the original.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shown {
    /// Equal to one of the original in every sample.
    pub exact: u64,
    /// Different from all of the original, by a single sample or in everything.
    pub wrong: u64,
    /// Pictures of the original.
    pub of: u64,
}

impl Shown {
    pub const fn is_whole(self) -> bool {
        self.exact == self.of && self.wrong == 0
    }
}

/// How often each picture is in the original, by its digest.
pub struct Originals(HashMap<u64, u64>);

fn digest(frame: &Frame) -> u64 {
    let mut hasher = DefaultHasher::new();
    (frame.width, frame.height, frame.bit_depth).hash(&mut hasher);
    for plane in &frame.planes {
        match plane {
            Plane::U8(samples) => samples.hash(&mut hasher),
            Plane::U16(samples) => samples.hash(&mut hasher),
        }
    }
    hasher.finish()
}

fn digests_of(kind: Kind, path: &Path, use_digest: impl FnMut(u64)) -> Result<(), String> {
    match kind {
        Kind::Video => digests(path, use_digest),
        Kind::Image => animation_digests(path, use_digest),
        Kind::Audio => Err("sound has no pictures".to_owned()),
    }
}

fn digests(path: &Path, mut use_digest: impl FnMut(u64)) -> Result<(), String> {
    let file = MappedFile::open(path).map_err(|error| error.to_string())?;
    let mut reader =
        VideoReader::open(&file, Limits::default(), &Cancel::default()).map_err(|error| error.to_string())?;
    reader.set_threads(THREADS);
    while let Some((_, frame)) = reader.next_frame().map_err(|error| error.to_string())? {
        use_digest(digest(&frame));
    }
    Ok(())
}

/// Composed onto the canvas, so a frame behind a lost one differs from that of the original.
fn animation_digests(path: &Path, mut use_digest: impl FnMut(u64)) -> Result<(), String> {
    let bytes = fs::read(path).map_err(|error| error.to_string())?;
    let frames = Decode::new(&bytes).frame_iter().map_err(|error| error.to_string())?;
    for frame in frames {
        let image = frame
            .map_err(|error| error.to_string())?
            .image
            .to_color(ColorType::Rgba);
        let mut hasher = DefaultHasher::new();
        (image.width(), image.height(), image.bits(), image.samples_u16()).hash(&mut hasher);
        use_digest(hasher.finish());
    }
    Ok(())
}

impl Originals {
    /// `None` for a picture that is not an animation, whose rows tell more than one digest.
    pub fn of_file(kind: Kind, path: &Path) -> Result<Option<Self>, String> {
        let mut counts = HashMap::new();
        digests_of(kind, path, |digest| *counts.entry(digest).or_insert(0) += 1)?;
        let originals = Self(counts);
        Ok((kind == Kind::Video || originals.count() > 1).then_some(originals))
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        let json = serde_json::to_vec(&self.0).map_err(|error| error.to_string())?;
        fs::write(path, json).map_err(|error| format!("{}: {error}", path.display()))
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let json = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
        serde_json::from_slice(&json)
            .map(Self)
            .map_err(|error| error.to_string())
    }

    fn count(&self) -> u64 {
        self.0.values().sum()
    }

    /// What can be read of a file that cannot be read to its end counts.
    pub fn shown_by(&self, kind: Kind, path: &Path) -> Shown {
        let mut left = self.0.clone();
        let mut shown = Shown {
            of: self.count(),
            ..Shown::default()
        };
        let _ends_early = digests_of(kind, path, |digest| count(&mut left, digest, &mut shown));
        shown
    }
}

/// One that comes more often than in the original is a copy, neither found again nor wrong.
fn count(left: &mut HashMap<u64, u64>, digest: u64, shown: &mut Shown) {
    match left.get_mut(&digest) {
        Some(0) => {}
        Some(left) => {
            *left -= 1;
            shown.exact += 1;
        }
        None => shown.wrong += 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_are_counted_as_often_as_the_original_has_them() {
        let mut left = HashMap::from([(1, 2), (2, 1)]);
        let mut shown = Shown::default();
        for digest in [1, 1, 1, 2, 3] {
            count(&mut left, digest, &mut shown);
        }
        assert_eq!((shown.exact, shown.wrong), (3, 1));
    }
}
