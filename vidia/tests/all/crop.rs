//! Pictures of H.264 and HEVC samples cropped by the settings of the stream.
#![cfg(all(feature = "convert", feature = "check", feature = "containers", feature = "codecs"))]

use std::fs;

use vidia::{
    Cancel, ContainerFormat, Control, Error, Limits, VideoReader,
    check::{CheckOptions, Verdict, check},
    edit::{TrimOptions, trim},
    media::{Frame, Plane},
    pictures::Crop,
};

use crate::support::{corpus, samples_with};

const WANTED: Crop = Crop {
    left: 3,
    top: 5,
    width: 0,
    height: 0,
};
/// Of the wanted crop, on the right and at the bottom.
const LEFT_OUT: (u32, u32) = (7, 3);
/// Borders of interlaced 4:2:0 pictures lie so many rows apart.
const LARGEST_STEP: u32 = 4;

fn frames(data: &[u8]) -> Result<Vec<Frame>, Error> {
    let mut reader = VideoReader::open(data, Limits::default(), &Cancel::default())?;
    std::iter::from_fn(|| reader.next_frame().transpose())
        .map(|frame| Ok(frame?.1))
        .collect()
}

fn cropped(data: &[u8], crop: Crop, container: Option<ContainerFormat>) -> Result<(Vec<u8>, Crop), Error> {
    let mut options = TrimOptions::default();
    (options.crop, options.container) = (Some(crop), container);
    let trimmed = trim(data, &options)?;
    let mut file = Vec::new();
    trimmed.write_to(&mut file, &Control::default())?;
    Ok((file, trimmed.crop().unwrap()))
}

/// The samples of all planes inside.
fn part_of(frame: &Frame, crop: Crop) -> Vec<u16> {
    let mut samples = Vec::new();
    for (index, plane) in frame.planes.iter().enumerate() {
        let (width, height) = if index == 0 {
            (frame.width, frame.height)
        } else {
            frame.chroma.plane_size(frame.width, frame.height)
        };
        let all: Vec<u16> = match plane {
            Plane::U8(samples) => samples.iter().copied().map(u16::from).collect(),
            Plane::U16(samples) => samples.clone(),
        };
        if all.is_empty() {
            continue;
        }
        let (across, down) = (frame.width.div_ceil(width), frame.height.div_ceil(height));
        let rows = crop.top / down..(crop.top + crop.height).div_ceil(down);
        let columns = crop.left / across..(crop.left + crop.width).div_ceil(across);
        for row in rows {
            let part = columns.start + row * width..columns.end + row * width;
            samples.extend_from_slice(&all[part.start as usize..part.end as usize]);
        }
    }
    samples
}

#[test]
fn the_pictures_are_a_part_of_the_old_ones() {
    let mut count = 0;
    for (path, _) in samples_with("frames") {
        let is_ours = ["h264", "hevc"]
            .iter()
            .any(|folder| path.parent().unwrap().ends_with(folder));
        if !is_ours {
            continue;
        }
        let data = fs::read(&path).unwrap();
        let old = frames(&data).unwrap();
        let (width, height) = (old[0].width, old[0].height);
        if width.min(height) < 32 {
            continue;
        }
        let wanted = Crop {
            width: width - WANTED.left - LEFT_OUT.0,
            height: height - WANTED.top - LEFT_OUT.1,
            ..WANTED
        };
        let own = ContainerFormat::detect(&data);
        let can_be_changed = matches!(own, Some(ContainerFormat::Mp4 | ContainerFormat::Matroska));
        let containers = [None, Some(ContainerFormat::Mp4), Some(ContainerFormat::Matroska)];
        for container in containers.into_iter().skip(usize::from(!can_be_changed)) {
            let name = format!("{} into {container:?}", path.display());
            let (file, crop) = cropped(&data, wanted, container).unwrap_or_else(|error| panic!("{name}: {error}"));
            assert!(
                crop.left <= wanted.left && wanted.left - crop.left < LARGEST_STEP,
                "{name}: {crop:?}"
            );
            assert!(
                crop.top <= wanted.top && wanted.top - crop.top < LARGEST_STEP,
                "{name}: {crop:?}"
            );
            assert!(crop.left + crop.width >= wanted.left + wanted.width, "{name}: {crop:?}");
            assert!(crop.top + crop.height >= wanted.top + wanted.height, "{name}: {crop:?}");
            let new = frames(&file).unwrap();
            assert_eq!(new.len(), old.len(), "{name}");
            for (old, new) in old.iter().zip(&new) {
                assert_eq!((new.width, new.height), (crop.width, crop.height), "{name}");
                let whole = Crop {
                    left: 0,
                    top: 0,
                    ..crop
                };
                assert!(part_of(new, whole) == part_of(old, crop), "{name}: other samples");
            }
            let report = check(&file, &CheckOptions::default()).unwrap();
            assert_ne!(report.verdict, Verdict::Damaged, "{name}: {report:?}");
            count += 1;
        }
    }
    assert!(count > 60, "only {count} files");
}

#[test]
fn what_cannot_be_cropped_is_refused() {
    let refuses = |name: &str, crop: Crop| {
        let data = fs::read(corpus().join(name)).unwrap();
        let result = cropped(&data, crop, None);
        assert!(matches!(result, Err(Error::Unsupported(_))), "{name}: {result:?}");
    };
    let some = Crop {
        left: 0,
        top: 0,
        width: 32,
        height: 32,
    };
    refuses("similar/first_boxed.webm", some);
    refuses("h264/main_cabac_b.mp4", Crop { left: 5000, ..some });
    refuses("h264/main_cabac_b.mp4", Crop { width: 0, ..some });
}
