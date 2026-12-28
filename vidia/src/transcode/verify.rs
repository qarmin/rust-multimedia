//! Reading a new file back before it gets its name and takes the place of the old one.

use crate::{
    VideoReader,
    control::{Control, Stage, Unit},
    error::{Error, Result},
    limits::Limits,
};

/// Containers with the coarsest clock round to milliseconds, on both sides of a difference.
const TOLERANCE: f64 = 0.0021;

/// What the new video has to show.
pub(super) struct Expected {
    /// In seconds from the first picture on.
    pub(super) times: Vec<f64>,
    pub(super) size: (u32, u32),
}

fn wrong(what: String) -> Error {
    Error::WrongResult(what)
}

/// Decodes the whole video and compares the number, the times and the size of its pictures.
pub(super) fn verify(
    data: &[u8],
    expected: &Expected,
    limits: Limits,
    threads: usize,
    control: &Control,
) -> Result<()> {
    let total = expected.times.len();
    let meter = control.stage(Stage::Verifying, Unit::Pictures, total as u64, 1.0);
    let mut reader = VideoReader::open(data, limits, control.flag())?;
    reader.set_threads(threads);
    let mut start = None;
    let mut count = 0;
    while let Some((time, frame)) = reader.next_frame()? {
        let shown = time - *start.get_or_insert(time);
        let wanted = *expected
            .times
            .get(count)
            .ok_or_else(|| wrong(format!("more than {total} pictures")))?;
        if (frame.width, frame.height) != expected.size {
            return Err(wrong(format!(
                "picture {count} has {}x{} samples",
                frame.width, frame.height
            )));
        }
        if frame.damaged {
            return Err(wrong(format!("picture {count} is damaged")));
        }
        if (shown - wanted).abs() > TOLERANCE {
            return Err(wrong(format!(
                "picture {count} is shown at {shown:.3} s, not at {wanted:.3} s"
            )));
        }
        count += 1;
        meter.add(1);
    }
    if count != total || reader.skipped_packets() > 0 {
        return Err(wrong(format!("only {count} of {total} pictures can be decoded")));
    }
    Ok(())
}

#[cfg(all(test, feature = "h264", feature = "mp4"))]
mod tests {
    use super::*;

    #[test]
    fn differences_are_found() {
        let data = include_bytes!("../../tests/corpus/h264/main_cabac_b.mp4");
        let verify = |data: &[u8], times: &[f64], size| {
            let expected = Expected {
                times: times.to_vec(),
                size,
            };
            verify(data, &expected, Limits::default(), 1, &Control::default())
        };
        let mut reader = VideoReader::open(data, Limits::default(), &crate::Cancel::default()).unwrap();
        let mut times = Vec::new();
        let mut size = (0, 0);
        while let Some((time, frame)) = reader.next_frame().unwrap() {
            times.push(time);
            size = (frame.width, frame.height);
        }
        let start = times[0];
        let mut times: Vec<_> = times.iter().map(|time| time - start).collect();
        verify(data, &times, size).unwrap();
        let fails = |data: &[u8], times: &[f64], size| {
            let result = verify(data, times, size);
            assert!(matches!(result, Err(Error::WrongResult(_))), "{result:?}");
        };
        fails(data, &times[1..], size);
        fails(data, &[times.as_slice(), &[99.0]].concat(), size);
        fails(data, &times, (size.0, size.1 - 2));
        times[3] += 0.02;
        fails(data, &times, size);
    }
}
