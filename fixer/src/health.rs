//! How much of a file can be read, measured with the library of its kind.

use std::{fmt, path::Path};

use audia::{MappedFile as AudioFile, ReaderOptions};
use imagia::{Decode, Verdict as ImageVerdict};
use serde::{Deserialize, Serialize};
use vidia::{
    MappedFile as VideoFile,
    check::{CheckOptions, check},
};

use crate::{
    kind::Kind,
    pictures::{Originals, Shown},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    pub kind: Kind,
    /// The file is recognized and gives something: frames, milliseconds of sound or rows of a picture.
    pub readable: bool,
    /// What can be read, in [`Kind::unit`].
    pub units: u64,
    /// Problems that the library found while reading.
    pub errors: u64,
    /// Why nothing could be read, or what was not checked.
    pub note: Option<String>,
    /// For videos and animations whose original is there.
    pub shown: Option<Shown>,
}

impl Health {
    fn unreadable(kind: Kind, note: impl Into<String>) -> Self {
        Self {
            kind,
            readable: false,
            units: 0,
            errors: 0,
            note: Some(note.into()),
            shown: None,
        }
    }

    pub const fn is_clean(&self) -> bool {
        self.readable && self.errors == 0
    }

    /// Adds which pictures of the original the file shows.
    pub fn with_shown(mut self, path: &Path, originals: Option<&Originals>) -> Self {
        self.shown = originals.map(|originals| originals.shown_by(self.kind, path));
        self
    }
}

impl fmt::Display for Health {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.readable {
            return write!(f, "unreadable ({})", self.note.as_deref().unwrap_or("nothing found"));
        }
        match self.kind {
            Kind::Audio => write!(f, "{:.1}s, {} problems", self.units as f64 / 1000.0, self.errors),
            _ => write!(f, "{} {}, {} errors", self.units, self.kind.unit(), self.errors),
        }?;
        match self.shown {
            Some(Shown { exact, wrong, .. }) => write!(f, ", {exact} exact, {wrong} wrong"),
            None => Ok(()),
        }
    }
}

pub fn measure(kind: Kind, path: &Path) -> Health {
    let measured = match kind {
        Kind::Video => video(path),
        Kind::Audio => audio(path),
        Kind::Image => image(path),
    };
    measured.unwrap_or_else(|error| Health::unreadable(kind, error))
}

fn video(path: &Path) -> Result<Health, String> {
    let file = VideoFile::open(path).map_err(|error| error.to_string())?;
    let report = check(&file, &CheckOptions::default()).map_err(|error| error.to_string())?;
    if report.format.is_none() {
        let why = report
            .unsupported
            .first()
            .cloned()
            .unwrap_or_else(|| "unknown container".to_owned());
        return Ok(Health::unreadable(Kind::Video, why));
    }
    Ok(Health {
        kind: Kind::Video,
        readable: true,
        units: report.frames,
        errors: report.problem_count,
        note: report.unsupported.first().cloned(),
        shown: None,
    })
}

fn audio(path: &Path) -> Result<Health, String> {
    let file = AudioFile::open(path).map_err(|error| error.to_string())?;
    let decoded = audia::decode::<f32>(file, &ReaderOptions::default()).map_err(|error| error.to_string())?;
    let channels = u64::from(decoded.spec.channels.count().max(1));
    let samples = decoded.samples.len() as u64 / channels;
    let milliseconds = samples * 1000 / u64::from(decoded.spec.sample_rate.max(1));
    Ok(Health {
        kind: Kind::Audio,
        readable: samples > 0,
        units: milliseconds,
        errors: decoded.problems.count(),
        note: (samples == 0).then(|| "no sound decoded".to_owned()),
        shown: None,
    })
}

/// What an animation shows; the report of a picture is only about its first frame.
struct Frames {
    /// Of all frames together.
    rows: u64,
    /// Fewer frames can be read than the file has.
    is_cut: bool,
}

impl Frames {
    fn of(bytes: &[u8]) -> Option<Self> {
        let expected = imagia::frame_count(bytes).ok().filter(|&count| count > 1)?;
        let heights: Vec<u64> = Decode::new(bytes)
            .frame_iter()
            .ok()?
            .map_while(Result::ok)
            .map(|frame| u64::from(frame.image.height()))
            .collect();
        Some(Self {
            rows: heights.iter().sum(),
            is_cut: heights.len() < expected,
        })
    }
}

fn image(path: &Path) -> Result<Health, String> {
    let bytes = std::fs::read(path).map_err(|error| error.to_string())?;
    let report = Decode::new(&bytes).run_report();
    let rows = |image: Option<&imagia::Image>| image.map_or(0, |image| u64::from(image.height()));
    let (readable, units, errors) = match report.verdict {
        ImageVerdict::Intact => (true, rows(report.image.as_ref()), 0),
        ImageVerdict::Tolerated => (true, rows(report.image.as_ref()), 1),
        ImageVerdict::Partial => {
            let units = report.extent.map_or(0, |extent| extent.valid_rows as u64);
            (true, units, 1)
        }
        ImageVerdict::Lost => (false, 0, 1),
    };
    let (units, errors) = match Frames::of(&bytes) {
        Some(frames) if readable => (frames.rows.max(units), errors.max(u64::from(frames.is_cut))),
        _ => (units, errors),
    };
    let note = report
        .partial_error
        .or(report.error)
        .or(report.strict_error)
        .map(|error| error.to_string());
    Ok(Health {
        kind: Kind::Image,
        readable,
        units,
        errors,
        note,
        shown: None,
    })
}

#[cfg(test)]
mod tests {
    use imagia::{ColorType, Encode, Frame, Image};

    use super::*;

    const SIDE: u32 = 8;

    #[test]
    fn the_rows_of_all_frames_of_an_animation_count() {
        let frames: Vec<Frame> = (0..3_u8)
            .map(|n| Frame {
                image: Image::from_u8(SIDE, SIDE, ColorType::Gray, vec![n * 80; (SIDE * SIDE) as usize]).unwrap(),
                delay_ms: 100,
            })
            .collect();
        let file = imagia::encode_frames(&frames, Encode::Gif, 0).unwrap();
        let found = Frames::of(&file).unwrap();
        assert_eq!((found.rows, found.is_cut), (u64::from(SIDE) * 3, false));
        let still = frames[0].image.encode(Encode::Gif).unwrap();
        assert!(Frames::of(&still).is_none());
    }
}
