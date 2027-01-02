//! `Decode::repair` of animations: every frame that is still whole stays as it is, in GIF, APNG and WebP files.
#![allow(clippy::unwrap_used)]

use imagia::{ColorType, Decode, Encode, FillMode, Format, Frame, FrameCounts, Image, Repaired, Verdict};

const SIDE: usize = 48;
const FRAMES: usize = 6;
const LOOPS: u16 = 3;
const FORMATS: [Encode; 4] = [
    Encode::Gif,
    Encode::Png,
    Encode::Webp,
    Encode::WebpLossy { quality: 80 },
];

/// A noisy square in front of stripes that move, so that every frame has a few hundred bytes and differs from the others.
fn frame(n: usize) -> Frame {
    let mut state = n as u32 + 1;
    let pixels = (0..SIDE * SIDE).flat_map(|i| {
        let (x, y) = (i % SIDE, i / SIDE);
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
        let noise = (state >> 16) as u8 & 0x3F;
        if x.abs_diff(24) < 12 && y.abs_diff(24) < 12 {
            [noise, 200, 40]
        } else {
            [((x + n * 5) / 8 * 30) as u8, (y / 8 * 30) as u8, 128]
        }
    });
    Frame {
        image: Image::from_u8(SIDE as u32, SIDE as u32, ColorType::Rgb, pixels.collect()).unwrap(),
        delay_ms: 100 + 10 * n as u32,
    }
}

fn animation(how: Encode) -> Vec<u8> {
    let frames: Vec<Frame> = (0..FRAMES).map(frame).collect();
    imagia::encode_frames(&frames, how, LOOPS).unwrap()
}

fn frames(file: &[u8]) -> Vec<Frame> {
    Decode::new(file).strict(true).frames().unwrap()
}

fn repair(file: &[u8]) -> Repaired {
    Decode::new(file).repair(FillMode::Gray).unwrap()
}

const fn counts(whole: usize, damaged: usize, lost: usize) -> FrameCounts {
    FrameCounts { whole, damaged, lost }
}

/// Offsets where the frames start: at the control chunk in front of the image, if there is one.
fn starts(file: &[u8], how: Encode) -> Vec<usize> {
    let mark: &[u8] = match how {
        Encode::Gif => b"\x21\xF9\x04",
        Encode::Png => b"fcTL",
        _ => b"ANMF",
    };
    let found = file.windows(mark.len()).enumerate().filter(|(_, bytes)| *bytes == mark);
    let starts: Vec<usize> = found
        .map(|(at, _)| if how == Encode::Png { at - 4 } else { at })
        .collect();
    assert_eq!(starts.len(), FRAMES, "{how:?}");
    starts
}

fn loop_bytes(how: Encode) -> &'static [u8] {
    match how {
        Encode::Gif => b"NETSCAPE2.0\x03\x01\x03\x00\x00",
        Encode::Png => b"\x00\x00\x00\x03",
        _ => b"ANIM\x06\x00\x00\x00\x00\x00\x00\x00\x03\x00",
    }
}

fn has(file: &[u8], part: &[u8]) -> bool {
    file.windows(part.len()).any(|bytes| bytes == part)
}

#[test]
fn a_healthy_animation_comes_back_unchanged() {
    for how in FORMATS {
        let file = animation(how);
        let fixed = repair(&file);
        assert_eq!(
            (fixed.verdict, fixed.frames),
            (Verdict::Intact, Some(counts(FRAMES, 0, 0))),
            "{how:?}"
        );
        assert!(fixed.bytes == file, "{how:?}");
    }
}

#[test]
fn a_cut_animation_keeps_the_frames_in_front_of_the_cut() {
    for how in FORMATS {
        let file = animation(how);
        let starts = starts(&file, how);
        let fixed = repair(&file[..starts[4]]);
        assert_eq!(
            (fixed.verdict, fixed.frames),
            (Verdict::Partial, Some(counts(4, 0, 0))),
            "{how:?}"
        );
        assert_eq!(Format::detect(&fixed.bytes), Format::detect(&file));
        assert!(frames(&fixed.bytes) == frames(&file)[..4], "{how:?}");
        assert!(has(&fixed.bytes, loop_bytes(how)), "{how:?}");
    }
}

#[test]
fn a_frame_that_is_cut_shows_an_earlier_one_where_it_ends() {
    // the damage of a lossy picture reaches back over the filter, and this one has too few rows for that
    for how in [Encode::Gif, Encode::Png, Encode::Webp] {
        let file = animation(how);
        let starts = starts(&file, how);
        let fixed = repair(&file[..starts[3] + (starts[4] - starts[3]) * 3 / 4]);
        assert_eq!(
            (fixed.verdict, fixed.frames),
            (Verdict::Partial, Some(counts(3, 1, 0))),
            "{how:?}"
        );
        let (found, original) = (frames(&fixed.bytes), frames(&file));
        assert!(found[..3] == original[..3], "{how:?}");
        assert_eq!(found[3].delay_ms, original[3].delay_ms);
        let row = |frame: &Frame, y: usize| {
            let image = frame.image.to_color(ColorType::Rgb);
            image.as_u8().unwrap()[y * SIDE * 3..(y + 1) * SIDE * 3].to_vec()
        };
        assert_eq!(row(&found[3], 0), row(&original[3], 0), "{how:?}");
        let last = row(&found[3], SIDE - 1);
        assert!(
            original[..3].iter().any(|below| row(below, SIDE - 1) == last),
            "{how:?}"
        );
    }
}

#[test]
fn frames_behind_a_hole_stay_and_come_in_time() {
    for how in FORMATS {
        let file = animation(how);
        let starts = starts(&file, how);
        let mut damaged = file.clone();
        // the control data and the first half of a frame, so that nothing of it can be read
        damaged[starts[2]..starts[2] + (starts[3] - starts[2]) / 2].fill(0);
        let fixed = repair(&damaged);
        assert_eq!(fixed.verdict, Verdict::Partial, "{how:?}");
        let written = fixed.frames.unwrap();
        assert!(written.whole >= FRAMES - 1, "{how:?} {written:?}");
        let (found, original) = (frames(&fixed.bytes), frames(&file));
        assert!(found[..2] == original[..2], "{how:?}");
        assert_eq!(found.last().unwrap().delay_ms, original[FRAMES - 1].delay_ms, "{how:?}");
    }
}

#[test]
fn bytes_behind_the_end_go_and_no_frame_with_them() {
    for how in FORMATS {
        let file = animation(how);
        let fixed = repair(&[&file[..], b"bytes that belong to another file"].concat());
        assert_eq!(fixed.verdict, Verdict::Tolerated, "{how:?}");
        assert_eq!(fixed.frames, Some(counts(FRAMES, 0, 0)), "{how:?}");
        assert!(frames(&fixed.bytes) == frames(&file), "{how:?}");
    }
}

#[test]
fn damage_behind_the_first_frame_is_noticed() {
    // the containers of these are sound, only the data of the frame is not
    for how in [Encode::Gif, Encode::Webp] {
        let mut file = animation(how);
        let starts = starts(&file, how);
        let len = starts[4] - starts[3];
        for byte in &mut file[starts[3] + len / 2..][..len / 8] {
            *byte ^= 0x5A;
        }
        let fixed = repair(&file);
        if how == Encode::Webp {
            assert_eq!(Decode::new(&file).run_report().verdict, Verdict::Intact);
        }
        assert_eq!(fixed.verdict, Verdict::Partial, "{how:?}");
        assert_eq!(fixed.frames.unwrap().whole, FRAMES - 1, "{how:?}");
    }
}

#[test]
fn animations_without_their_header_are_found_by_their_frames() {
    for (how, header) in [(Encode::Gif, 13), (Encode::Webp, 12)] {
        let file = animation(how);
        for damaged in [
            [&vec![0; header], &file[header..]].concat(),
            file[header - 3..].to_vec(),
        ] {
            let fixed = repair(&damaged);
            assert_eq!(
                (fixed.verdict, fixed.frames),
                (Verdict::Partial, Some(counts(FRAMES, 0, 0))),
                "{how:?}"
            );
            assert!(frames(&fixed.bytes) == frames(&file), "{how:?}");
        }
    }
}

#[test]
fn a_gif_without_its_header_takes_the_colours_in_front_of_its_first_block() {
    let file = frame(0).image.encode(Encode::Gif).unwrap();
    let fixed = repair(&file[SCREEN_DESCRIPTOR_END..]);
    assert_eq!(fixed.verdict, Verdict::Partial);
    assert!(Decode::new(&fixed.bytes).strict(true).run().unwrap() == frame(0).image);
}

const SCREEN_DESCRIPTOR_END: usize = 13;

#[test]
fn a_damaged_gif_stays_a_gif_with_its_colours() {
    let file = frame(0).image.encode(Encode::Gif).unwrap();
    for fill in [
        FillMode::Gray,
        FillMode::Zeros,
        FillMode::PreviousRow,
        FillMode::Transparent,
    ] {
        let cut = &file[..file.len() * 3 / 4];
        let fixed = Decode::new(cut).repair(fill).unwrap();
        assert_eq!((fixed.encoder, fixed.lossless), (Some(Encode::Gif), true));
        assert_eq!(fixed.frames, Some(counts(0, 1, 0)));
        let rows = fixed.extent.unwrap().valid_rows;
        assert!(rows > SIDE / 4 && rows < SIDE);
        let image = Decode::new(&fixed.bytes)
            .strict(true)
            .run()
            .unwrap()
            .to_color(ColorType::Rgb);
        let len = rows * SIDE * 3;
        assert_eq!(image.as_u8().unwrap()[..len], frame(0).image.as_u8().unwrap()[..len]);
    }
}

#[test]
fn a_whole_lossy_picture_is_not_encoded_again() {
    let file = frame(0).image.encode(Encode::WebpLossy { quality: 80 }).unwrap();
    let fixed = repair(&[&file[..], b"junk"].concat());
    assert_eq!(
        (fixed.verdict, fixed.frames),
        (Verdict::Tolerated, Some(counts(1, 0, 0)))
    );
    assert!(fixed.bytes == file);
}

#[test]
fn a_webp_whose_header_hides_frames_is_not_intact() {
    let file = animation(Encode::Webp);
    let header = file.windows(4).position(|bytes| bytes == b"VP8X").unwrap() + 8;
    let (mut still, mut small) = (file.clone(), file.clone());
    still[header] = 0;
    small[header + 4] = SIDE as u8 / 2;
    for damaged in [still, small] {
        let fixed = repair(&damaged);
        assert_eq!(
            (fixed.verdict, fixed.frames),
            (Verdict::Partial, Some(counts(FRAMES, 0, 0)))
        );
        assert!(frames(&fixed.bytes) == frames(&file));
    }
}

#[test]
fn frames_in_front_of_the_picture_of_a_png_are_kept() {
    let file = animation(Encode::Png);
    let at = |kind: &[u8; 4]| file.windows(4).position(|bytes| bytes == kind).unwrap() - 4;
    let (image, second) = (at(b"IDAT"), starts(&file, Encode::Png)[1]);
    let third = starts(&file, Encode::Png)[2];
    let moved = [
        &file[..image],
        &file[second..third],
        &file[image..second],
        &file[third..],
    ]
    .concat();
    let fixed = repair(&moved);
    assert_eq!(fixed.verdict, Verdict::Partial);
    assert_eq!(fixed.frames.unwrap().written(), frames(&fixed.bytes).len());
    assert!(fixed.frames.unwrap().whole >= FRAMES - 1);
}
