//! Samples that are not square, told by containers and by codecs (see `scripts/make_samples.py`).
#![cfg(all(feature = "containers", feature = "codecs"))]

use std::{fs, path::Path};

use widoe::{Cancel, Limits, VideoReader, media::PixelAspect};

const SAMPLES: [(&str, Option<(u32, u32)>, Option<(u32, u32)>); 9] = [
    ("container.mp4", Some((16, 11)), None),
    ("container.mkv", Some((16, 11)), None),
    ("container.avi", Some((16, 11)), None),
    ("container.wmv", Some((16, 11)), None),
    ("codec.h264", None, Some((16, 11))),
    ("codec.hevc", None, Some((16, 11))),
    ("codec.m4v", None, Some((16, 11))),
    ("codec.m2v", None, Some((4, 3))),
    ("codec.ogv", None, Some((16, 11))),
];

#[test]
fn pixels_that_are_not_square_are_told_and_make_a_wider_thumbnail() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/shape");
    for (name, container, codec) in SAMPLES {
        let data = fs::read(folder.join(name)).unwrap();
        let mut reader = VideoReader::open(&data, Limits::default(), &Cancel::default()).unwrap();
        let sides = |aspect: PixelAspect| (aspect.width(), aspect.height());
        let track = reader.track().video().copied().unwrap();
        let (_, frame) = reader.next_frame().unwrap().unwrap();
        assert_eq!(track.pixel_aspect.map(sides), container, "{name}");
        assert_eq!(frame.pixel_aspect.map(sides), codec, "{name}");
        assert_eq!((frame.width, frame.height), (64, 48), "{name}");

        let (width, height) = container.or(codec).unwrap();
        let shown = reader.thumbnail(0.0, u32::MAX, u32::MAX).unwrap().unwrap();
        let expected = (64.0 * f64::from(width) / f64::from(height)).round() as u32;
        assert_eq!((shown.width(), shown.height()), (expected, 48), "{name}");
        let small = reader.thumbnail(0.0, 40, 40).unwrap().unwrap();
        assert_eq!(small.width(), 40, "{name}");
        assert_eq!(
            small.pixels().len(),
            (small.width() * small.height() * 3) as usize,
            "{name}"
        );
    }
}
