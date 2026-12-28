//! Batches of pictures against decoding everything from the start.
#![cfg(all(feature = "containers", feature = "codecs"))]

use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use vidia::{
    Cancel, Control, Error, Limits, Threads, VideoReader,
    media::{Frame, Orientation, PixelAspect},
    pictures::{Accuracy, Moments, PictureOptions, PictureSize, SheetOptions, collect, contact_sheet, pictures},
};

const WIDTH: u32 = 50;
const HEIGHT: u32 = 40;

/// Its pictures come back row by row behind a key picture.
const UNLIKE: &str = "zerolatency_refresh.mp4";

fn samples() -> Vec<PathBuf> {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let folders = fs::read_dir(corpus).unwrap().map(|entry| entry.unwrap().path());
    let folders = folders.filter(|folder| !folder.ends_with("unsupported") && !folder.ends_with("bare"));
    folders
        .flat_map(|folder| fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()))
        .filter(|path| {
            let extension = path.extension().unwrap_or_default().to_string_lossy();
            let is_video = !["packets", "frames", "blocks"].contains(&extension.as_ref());
            is_video && !path.ends_with(UNLIKE)
        })
        .collect()
}

fn options(threads: usize) -> PictureOptions {
    PictureOptions {
        size: PictureSize::Within {
            width: WIDTH,
            height: HEIGHT,
        },
        threads: Threads::new(threads),
        ..PictureOptions::default()
    }
}

/// All frames of the video, and how it has to be turned.
fn all_frames(data: &[u8]) -> (Vec<(f64, Frame)>, Orientation, Vec<PixelAspect>) {
    let mut reader = VideoReader::open(data, Limits::default(), &Cancel::default()).unwrap();
    let video = *reader.track().video().unwrap();
    let frames: Vec<_> = std::iter::from_fn(|| reader.next_frame().unwrap()).collect();
    let aspects = frames.iter().map(|(_, frame)| video.pixel_aspect_of(frame)).collect();
    (frames, video.orientation, aspects)
}

fn duration(seconds: f64) -> Duration {
    Duration::try_from_secs_f64(seconds).unwrap_or_default()
}

#[test]
fn pictures_are_those_shown_at_the_time() {
    const TIMES: [u64; 8] = [410, 0, 130, 420, 700, 950, 200, 50_000];
    /// Programs are told times that are rounded to nanoseconds.
    const ROUNDING: f64 = 1e-9;
    let times = TIMES.map(Duration::from_millis);
    let (mut checked, mut wrong) = (0, Vec::new());
    for path in samples() {
        let name = path.display();
        let data = fs::read(&path).unwrap();
        let (frames, orientation, aspects) = all_frames(&data);
        for threads in [1, 4] {
            let taken = collect(&data, &Moments::At(times.to_vec()), &options(threads)).unwrap();
            assert_eq!(taken.len(), TIMES.len(), "{name}");
            for (index, (picture, wanted)) in taken.iter().zip(times).enumerate() {
                // as a player that shows one frame after the other
                let shown = frames
                    .iter()
                    .position(|(time, _)| *time > wanted.as_secs_f64() + ROUNDING)
                    .unwrap_or(frames.len());
                let shown = shown.saturating_sub(1);
                let (time, frame) = &frames[shown];
                let place = format!("{name} at {wanted:?} with {threads} threads, frame {shown}");
                assert_eq!((picture.index, picture.wanted), (index, wanted));
                let expected = frame.to_rgb_fitted(orientation, aspects[shown], WIDTH, HEIGHT).unwrap();
                if picture.time != duration(*time) {
                    wrong.push(format!("{place}: {:?} for {time}", picture.time));
                } else if *picture.image.as_ref().unwrap() != expected {
                    wrong.push(place);
                }
                checked += 1;
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert!(checked > 500);
}

#[test]
fn key_pictures_need_no_others() {
    let mut wrong = Vec::new();
    for path in samples() {
        let name = path.display();
        let data = fs::read(&path).unwrap();
        let (frames, orientation, aspects) = all_frames(&data);
        let keys = collect(&data, &Moments::KeyPictures { apart: Duration::ZERO }, &options(3)).unwrap();
        assert!(!keys.is_empty(), "{name}");
        for key in &keys {
            let Some(place) = frames.iter().position(|(time, _)| duration(*time) == key.time) else {
                wrong.push(format!("{name}: no frame at {:?}", key.time));
                continue;
            };
            let expected = frames[place]
                .1
                .to_rgb_fitted(orientation, aspects[place], WIDTH, HEIGHT)
                .unwrap();
            if key.image.as_ref().ok() != Some(&expected) {
                wrong.push(format!(
                    "{name} at {:?}: {:?}",
                    key.time,
                    key.image.as_ref().map(|_| "another picture")
                ));
            }
        }
        let again = Moments::At(keys.iter().map(|key| key.time).collect());
        let again = collect(&data, &again, &options(2)).unwrap();
        if !again.iter().zip(&keys).all(|(again, key)| again.time == key.time) {
            wrong.push(format!("{name}: not found by the time that was told"));
        }
        let apart = collect(
            &data,
            &Moments::KeyPictures {
                apart: Duration::from_secs(1_000_000),
            },
            &options(1),
        )
        .unwrap();
        assert_eq!(apart.len(), 1, "{name}");
        let nearest = PictureOptions {
            accuracy: Accuracy::KeyPicture,
            ..options(2)
        };
        for picture in collect(
            &data,
            &Moments::At([0, 500, 9000].map(Duration::from_millis).to_vec()),
            &nearest,
        )
        .unwrap()
        {
            let is_key = keys.iter().any(|key| key.time == picture.time);
            if !is_key || picture.image.is_err() {
                wrong.push(format!(
                    "{name}: key picture for {:?} at {:?}",
                    picture.wanted, picture.time
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

fn sample(name: &str) -> Vec<u8> {
    fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus").join(name)).unwrap()
}

#[test]
fn sheets_have_all_places() {
    const TILE_LINE: usize = 50 * 3;
    let options = SheetOptions {
        columns: 4,
        rows: 2,
        size: PictureSize::Within {
            width: 200,
            height: 200,
        },
        ..SheetOptions::default()
    };
    let sheet = contact_sheet(&sample("similar/first.mp4"), &options).unwrap();
    assert_eq!(sheet.width(), 200);
    assert_eq!(sheet.pixels().len(), (sheet.width() * sheet.height() * 3) as usize);
    let tile = sheet
        .as_u8()
        .unwrap()
        .as_chunks::<TILE_LINE>()
        .0
        .iter()
        .map(|line| line.iter().any(|&sample| sample > 60));
    assert!(tile.filter(|has_content| *has_content).count() > sheet.height() as usize * 3);
}

#[test]
fn a_lost_part_costs_only_its_pictures() {
    let mut data = sample("similar/first.mp4");
    let end = memchr::memmem::find(&data, b"moov").unwrap();
    data[end / 4..end].fill(0xFF);
    let taken = collect(&data, &Moments::Spread(6), &options(2)).unwrap();
    assert!(taken.iter().all(|picture| picture.image.is_ok()));
    let all_lost = {
        data[end / 100..end].fill(0xFF);
        collect(&data, &Moments::Spread(3), &options(2)).unwrap()
    };
    assert_eq!(all_lost.len(), 3);
}

#[test]
fn it_stops_between_pictures() {
    let data = sample("similar/first.mp4");
    let control = Control::default();
    let options = PictureOptions {
        control: control.clone(),
        ..options(1)
    };
    let taken = std::sync::atomic::AtomicUsize::new(0);
    let result = pictures(&data, &Moments::Spread(20), &options, |_| {
        if taken.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 2 {
            control.cancel();
        }
    });
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert!(taken.into_inner() < 20);
}
