//! Videos encoded again next to what they were before.
#![cfg(all(
    feature = "transcode",
    feature = "encode",
    feature = "check",
    feature = "containers",
    feature = "codecs"
))]

use std::{fs, io::Cursor, path::PathBuf, time::Duration};

use vidia::{
    Cancel, ContainerFormat, Control, Error, Existing, Limits, Threads, VideoReader,
    check::{CheckOptions, Verdict, check},
    containers,
    edit::Parts,
    encode::{
        self, EncoderConfig, EncoderInfo, Quality, Rate, Speed,
        mux::{Muxer, VideoStream},
    },
    media::{Chroma, Frame, PixelAspect, Plane, Scanning, TrackKind, VideoCodec, VideoTrack},
    pictures::{BorderKind, BorderOptions, Crop, PictureSize, find_borders},
    transcode::{Deinterlacing, Outcome, Summary, Target, TranscodeOptions, transcode},
};

use crate::support::corpus;

fn rgb(width: u32, height: u32, pixels: Vec<u8>) -> vidia::Image {
    vidia::Image::from_u8(width, height, imagia::ColorType::Rgb, pixels).unwrap()
}

/// Two ticks of the coarsest containers.
const TOLERANCE: f64 = 0.0021;

struct Seen {
    times: Vec<f64>,
    frames: Vec<Frame>,
    video: VideoTrack,
}

fn seen(data: &[u8]) -> Seen {
    let mut reader = VideoReader::open(data, Limits::default(), &Cancel::default()).unwrap();
    let (mut times, mut frames) = (Vec::new(), Vec::new());
    while let Some((time, frame)) = reader.next_frame().unwrap() {
        times.push(time);
        frames.push(encode::to_yuv420(&frame, 8));
    }
    Seen {
        times,
        frames,
        video: *reader.track().video().unwrap(),
    }
}

/// All packets that are not video.
fn others(data: &[u8]) -> Vec<(u32, Option<i64>, Vec<u8>)> {
    let mut demuxer = containers::open(data, Limits::default(), &Cancel::default()).unwrap();
    let tracks = demuxer.info().tracks.clone();
    let mut packets = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        let track = tracks.iter().find(|track| track.id == packet.track).unwrap();
        if !matches!(track.kind, TrackKind::Video(_)) {
            packets.push((packet.track, packet.pts, packet.data.into_owned()));
        }
    }
    packets.sort();
    packets
}

/// Mean difference of the luma samples.
fn difference(a: &Frame, b: &Frame) -> f64 {
    let (Plane::U8(a), Plane::U8(b)) = (&a.planes[0], &b.planes[0]) else {
        panic!("not 8 bit");
    };
    assert_eq!(a.len(), b.len());
    let sum: u64 = a.iter().zip(b).map(|(&a, &b)| u64::from(a.abs_diff(b))).sum();
    sum as f64 / a.len() as f64
}

fn encoded(data: &[u8], options: &TranscodeOptions) -> Result<(Vec<u8>, Summary), Error> {
    let mut file = Vec::new();
    match transcode(data, options)?.write_to(&mut file, &Control::default())? {
        Outcome::Written(summary) => Ok((file, summary)),
        Outcome::NotSmaller => panic!("nobody asked for a smaller file"),
    }
}

/// The same through a file, which is encoded again when it is too large.
fn saved(data: &[u8], options: &TranscodeOptions, name: &str) -> (u64, Summary) {
    let target = std::env::temp_dir().join(format!("vidia-{}-{name}.mkv", std::process::id()));
    let job = transcode(data, options).unwrap();
    let outcome = job.save(&target, Existing::Keep, &Control::default()).unwrap();
    let bytes = fs::metadata(&target).unwrap().len();
    fs::remove_file(&target).unwrap();
    match outcome {
        Outcome::Written(summary) => (bytes, summary),
        Outcome::NotSmaller => panic!("nobody asked for a smaller file"),
    }
}

fn samples(folders: &[&str]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for folder in folders {
        for entry in fs::read_dir(corpus().join(folder)).unwrap() {
            let path = entry.unwrap().path();
            let extension = path.extension().and_then(|extension| extension.to_str());
            if extension.is_some_and(|extension| ["mp4", "mov", "mkv", "webm"].contains(&extension)) {
                paths.push(path);
            }
        }
    }
    paths.sort();
    assert!(!paths.is_empty());
    paths
}

#[test]
fn only_the_video_changes() {
    const MOST_DIFFERENT: f64 = 3.0;
    for path in samples(&["mp4", "mkv", "shape", "prores", "ffv1"]) {
        let name = path.display();
        let data = fs::read(&path).unwrap();
        let old = seen(&data);
        let (file, summary) = encoded(&data, &TranscodeOptions::new(VideoCodec::H264)).unwrap();
        let new = seen(&file);
        assert_eq!(new.video.codec, VideoCodec::H264, "{name}");
        assert_eq!(new.video.orientation, old.video.orientation, "{name}");
        let shape = |seen: &Seen| {
            let shape = seen.video.pixel_aspect_of(&seen.frames[0]);
            f64::from(shape.width()) / f64::from(shape.height())
        };
        // Matroska tells the shape by a size in whole samples
        assert!(
            (shape(&new) - shape(&old)).abs() < 0.02,
            "{name}: {} for {}",
            shape(&new),
            shape(&old)
        );
        assert_eq!(new.times.len(), old.times.len(), "{name}");
        assert_eq!(summary.pictures, old.times.len() as u64, "{name}");
        for (new, old) in new.times.iter().zip(&old.times) {
            assert!((new - old).abs() <= TOLERANCE, "{name}: {new} for {old}");
        }
        for (new, old) in new.frames.iter().zip(&old.frames) {
            let old = encode::crop_to_even(old);
            assert!(
                difference(new, &old) < MOST_DIFFERENT,
                "{name}: {}",
                difference(new, &old)
            );
        }
        assert!(others(&file) == others(&data), "{name}: other tracks");
        let report = check(&file, &CheckOptions::default()).unwrap();
        assert_eq!(report.verdict, Verdict::Intact, "{name}: {:?}", report.problems);
    }
}

#[test]
fn files_that_are_right_pass_the_verification() {
    let folder = std::env::temp_dir().join(format!("vidia_verify_{}", std::process::id()));
    fs::create_dir_all(&folder).unwrap();
    for path in samples(&["mp4", "mkv", "shape"]) {
        let data = fs::read(&path).unwrap();
        for container in [ContainerFormat::Mp4, ContainerFormat::Matroska] {
            let mut options = TranscodeOptions::new(VideoCodec::H264);
            (options.verify, options.container) = (true, Some(container));
            let target = folder.join("new");
            let transcoding = match transcode(&data, &options) {
                Err(Error::Unsupported(_)) => continue,
                transcoding => transcoding.unwrap(),
            };
            let outcome = transcoding.save(&target, Existing::Replace, &Control::default());
            let outcome = outcome.unwrap_or_else(|error| panic!("{} into {container}: {error}", path.display()));
            assert!(matches!(outcome, Outcome::Written(_)));
            assert!(target.exists());
        }
    }
    fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn an_encoder_without_loss_keeps_every_sample() {
    let pictures = |data: &[u8]| {
        let mut reader = VideoReader::open(data, Limits::default(), &Cancel::default()).unwrap();
        let mut pictures = Vec::new();
        while let Some((_, frame)) = reader.next_frame().unwrap() {
            pictures.push((frame.chroma, frame.bit_depth, frame.planes, frame.alpha));
        }
        pictures
    };
    for path in [
        "ffv1/range_10bit.mkv",
        "ffv1/version1.avi",
        "ffv1/golomb.mkv",
        "ffv1/rgb_12bit.mp4",
        "prores/alpha_4444.mov",
    ] {
        let Ok(data) = fs::read(corpus().join(path)) else {
            continue;
        };
        let mut options = TranscodeOptions::new(VideoCodec::Ffv1);
        options.container = Some(ContainerFormat::Matroska);
        let (file, summary) = encoded(&data, &options).unwrap();
        assert_eq!(summary.bit_depth, summary.old_bit_depth, "{path}");
        assert!(pictures(&file) == pictures(&data), "{path}");
        options.for_old_players = true;
        let (file, summary) = encoded(&data, &options).unwrap();
        assert_eq!(summary.bit_depth, 8, "{path}");
        assert!(
            pictures(&file).iter().all(|&(chroma, ..)| chroma == Chroma::Yuv420),
            "{path}"
        );
    }
}

#[test]
fn chroma_is_kept_when_asked_for() {
    let Ok(data) = fs::read(corpus().join("ffv1/range_10bit.mkv")) else {
        return;
    };
    let chroma = |options: &TranscodeOptions| {
        let (file, _) = encoded(&data, options).unwrap();
        let mut reader = VideoReader::open(&file, Limits::default(), &Cancel::default()).unwrap();
        reader.next_frame().unwrap().unwrap().1.chroma
    };
    for (codec, kept) in [(VideoCodec::Mjpeg, Chroma::Yuv422), (VideoCodec::H264, Chroma::Yuv420)] {
        let mut options = TranscodeOptions::new(codec);
        assert_eq!(chroma(&options), Chroma::Yuv420, "{codec}");
        options.keeps_chroma = true;
        assert_eq!(chroma(&options), kept, "{codec}");
    }
}

#[test]
fn every_codec_fits_into_both_containers() {
    let codecs = [
        VideoCodec::H264,
        VideoCodec::Hevc,
        VideoCodec::Av1,
        VideoCodec::Vp8,
        VideoCodec::Vp9,
        VideoCodec::Mpeg4Part2,
        VideoCodec::Mpeg2,
        VideoCodec::Mjpeg,
        VideoCodec::Ffv1,
    ];
    for path in ["mp4/variable_rate.mp4", "mkv/audio.mkv", "vp9/profile0.webm"] {
        let Ok(data) = fs::read(corpus().join(path)) else {
            continue;
        };
        let old = seen(&data);
        for codec in codecs {
            let (file, _) = encoded(&data, &TranscodeOptions::new(codec)).unwrap();
            let new = seen(&file);
            assert_eq!(new.video.codec, codec, "{path}");
            assert_eq!(new.times.len(), old.times.len(), "{path} {codec}");
            let off = new.times.iter().zip(&old.times).map(|(new, old)| (new - old).abs());
            assert!(off.fold(0.0, f64::max) <= TOLERANCE, "{path} {codec}: {:?}", new.times);
        }
    }
}

#[test]
fn the_last_picture_of_matroska_is_no_key_picture() {
    let data = fs::read(corpus().join("mkv/audio.mkv")).unwrap();
    for codec in [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Mpeg4Part2] {
        let (file, _) = encoded(&data, &TranscodeOptions::new(codec)).unwrap();
        let mut demuxer = containers::open(&file, Limits::default(), &Cancel::default()).unwrap();
        let mut tracks = demuxer.info().tracks.iter();
        let video = tracks.find(|track| track.video().is_some()).unwrap().id;
        let mut keys = Vec::new();
        while let Some(packet) = demuxer.next_packet().unwrap() {
            if packet.track == video {
                keys.push(packet.key);
            }
        }
        assert_eq!((keys.first(), keys.last()), (Some(&true), Some(&false)), "{codec}");
    }
}

/// Times in seconds and data of the only track with sound, whatever the container calls it.
fn sound(data: &[u8]) -> (Vec<f64>, Vec<u8>) {
    let mut demuxer = containers::open(data, Limits::default(), &Cancel::default()).unwrap();
    let track = demuxer
        .info()
        .tracks
        .iter()
        .find(|track| track.video().is_none())
        .unwrap();
    let (id, base) = (track.id, track.time_base);
    let (mut times, mut bytes) = (Vec::new(), Vec::new());
    while let Some(packet) = demuxer.next_packet().unwrap() {
        if packet.track == id {
            times.extend(packet.pts.map(|pts| base.seconds(pts)));
            bytes.extend_from_slice(&packet.data);
        }
    }
    (times, bytes)
}

#[test]
fn sound_moves_into_other_containers() {
    /// Seconds of the longest frame of sound.
    const FRAME: f64 = 0.04;
    const MP4: ContainerFormat = ContainerFormat::Mp4;
    const MKV: ContainerFormat = ContainerFormat::Matroska;
    // whether MP4 has a place for the sound, and whether frames come out as they went in
    let files = [
        ("avi/audio_mp3.avi", true, true),
        ("avi/audio_pcm.avi", true, true),
        ("asf/h264.wmv", true, true),
        ("asf/mpeg4.asf", false, true),
        ("flv/audio_aac.flv", true, true),
        ("mpegts/hevc.ts", true, true),
        ("mpegts/mpeg2.m2ts", true, true),
        ("mpegts/h264_open_gop.ts", true, false),
        ("mpegps/ac3.vob", true, false),
        ("mpegps/mpeg2.vob", true, true),
        ("mkv/audio_opus.mkv", true, true),
        ("mkv/audio_flac.mkv", true, true),
        ("mkv/audio_eac3.mkv", true, true),
        ("mkv/audio_mp3.mkv", true, true),
        ("mp4/audio_ac3.mp4", true, true),
        ("mp4/rotated.mp4", true, true),
    ];
    for (path, fits_mp4, keeps_data) in files {
        let data = fs::read(corpus().join(path)).unwrap();
        let old = seen(&data);
        let has_sound = !path.contains("rotated");
        for container in [MKV, MP4] {
            let mut options = TranscodeOptions::new(VideoCodec::H264);
            options.container = Some(container);
            let result = encoded(&data, &options);
            if container == MP4 && !fits_mp4 {
                assert!(matches!(result, Err(Error::Unsupported(_))), "{path}");
                continue;
            }
            let (file, summary) = result.unwrap();
            assert_eq!(ContainerFormat::detect(&file), Some(container), "{path}");
            let report = check(&file, &CheckOptions::default()).unwrap();
            assert_eq!(report.verdict, Verdict::Intact, "{path} in {container}: {report:?}");
            let new = seen(&file);
            assert_eq!(new.times.len(), old.times.len(), "{path} in {container}");
            assert_eq!(summary.pictures, new.times.len() as u64);
            assert!(new.times.is_sorted_by(|a, b| a < b), "{path}: {:?}", new.times);
            assert_eq!(new.video.orientation, old.video.orientation);
            let worst = old
                .frames
                .iter()
                .zip(&new.frames)
                .map(|(old, new)| difference(old, new));
            assert!(worst.fold(0.0, f64::max) < 6.0, "{path}: other pictures");
            if !has_sound {
                continue;
            }
            let ((old_times, old_data), (times, bytes)) = (sound(&data), sound(&file));
            let gaps = times.windows(2).map(|pair| pair[1] - pair[0]);
            assert!(gaps.clone().fold(0.0, f64::max) < 3.0 * FRAME, "{path}: {times:?}");
            assert!(gaps.fold(1.0, f64::min) > 0.0, "{path}: {times:?}");
            let ends = |times: &[f64], first: f64| times.last().unwrap() - first;
            let late = ends(&times, new.times[0]) - ends(&old_times, old.times[0]);
            // half a second may go by between two times of a program stream
            assert!(late.abs() < 0.5, "{path} in {container}: {late}");
            if keeps_data {
                assert!(
                    memchr::memmem::find(&old_data, &bytes).is_some(),
                    "{path} in {container}"
                );
                assert!(bytes.len() * 10 > old_data.len() * 9, "{path} in {container}");
            }
        }
    }
}

#[test]
fn other_containers_are_refused_before_any_work() {
    let data = fs::read(corpus().join("mkv/audio.mkv")).unwrap();
    let mut options = TranscodeOptions::new(VideoCodec::H264);
    assert!(transcode(&data, &options).unwrap().lost_tracks().is_empty());
    options.container = Some(ContainerFormat::Avi);
    assert!(matches!(transcode(&data, &options), Err(Error::Unsupported(_))));
    let data = fs::read(corpus().join("avi/audio_mp3.avi")).unwrap();
    options.container = None;
    assert!(matches!(encoded(&data, &options), Err(Error::Unsupported(_))));
}

#[test]
fn parts_begin_with_any_picture() {
    let data = fs::read(corpus().join("h264/open_gop.mp4")).unwrap();
    let old = seen(&data);
    let mut options = TranscodeOptions::new(VideoCodec::H264);
    options.target = Quality::nearest(95).into();
    let time = |index: usize| Duration::from_secs_f64(old.times[index]);
    options.parts = Parts::Keep(vec![time(3)..time(5), time(9)..time(17)]);
    let job = transcode(&data, &options).unwrap();
    assert_eq!(job.parts().len(), 2);
    let (file, _) = encoded(&data, &options).unwrap();
    let new = seen(&file);
    let kept: Vec<usize> = (3..5).chain(9..17).collect();
    assert_eq!(new.frames.len(), kept.len());
    let step = old.times[1] - old.times[0];
    for (place, &index) in kept.iter().enumerate() {
        assert!(
            (new.times[place] - place as f64 * step).abs() <= TOLERANCE,
            "{:?}",
            new.times
        );
        let nearest = (0..old.frames.len()).min_by(|&a, &b| {
            let distance = |index: usize| difference(&new.frames[place], &old.frames[index]);
            distance(a).total_cmp(&distance(b))
        });
        assert_eq!(nearest, Some(index));
    }
}

#[test]
fn smaller_and_cropped_pictures() {
    let data = fs::read(corpus().join("mp4/rotated.mp4")).unwrap();
    let old = seen(&data);
    let mut options = TranscodeOptions::new(VideoCodec::H264);
    options.size = PictureSize::Within {
        width: 100,
        height: 100,
    };
    let (file, summary) = encoded(&data, &options).unwrap();
    let new = seen(&file);
    assert_eq!(new.video.orientation, old.video.orientation);
    assert_eq!(
        (summary.width, summary.height),
        (new.frames[0].width, new.frames[0].height)
    );
    assert_eq!(new.frames[0].width.max(new.frames[0].height), 100);

    options.size = PictureSize::Same;
    options.crop = Some(Crop {
        left: 16,
        top: 8,
        width: 64,
        height: 48,
    });
    let (file, _) = encoded(&data, &options).unwrap();
    let new = seen(&file);
    let wanted = encode::crop(&old.frames[0], (16, 8), (64, 48));
    assert!(difference(&new.frames[0], &wanted) < 3.0);
    assert_eq!(
        new.video.pixel_aspect.unwrap_or(PixelAspect::SQUARE),
        PixelAspect::SQUARE
    );
}

#[test]
fn fewer_pictures_keep_their_times() {
    let data = fs::read(corpus().join("mkv/audio.mkv")).unwrap();
    let old = seen(&data);
    let mut options = TranscodeOptions::new(VideoCodec::H264);
    // 25 a second, rounded to milliseconds
    for (most, kept) in [(25.0, 25), (12.5, 13), (5.0, 5)] {
        options.max_frame_rate = Some(most);
        let (file, summary) = encoded(&data, &options).unwrap();
        let new = seen(&file);
        assert_eq!(new.times.len(), kept, "{most}: {:?}", new.times);
        assert_eq!(summary.pictures, kept as u64);
        assert!(
            new.times
                .iter()
                .all(|new| old.times.iter().any(|old| (new - old).abs() <= TOLERANCE))
        );
        assert!(others(&file) == others(&data), "other tracks at {most}");
    }
}

/// Grey pictures of these samples as H.264 in MP4.
fn grey_video(size: (u32, u32), count: u32, quality: Quality, mut pixel: impl FnMut(u32, u32, u32) -> u8) -> Vec<u8> {
    let mut config = EncoderConfig::new(size.0, size.1, 10);
    config.rate = quality.into();
    let mut encoder = encode::open(VideoCodec::H264, config).unwrap();
    let mut packets = Vec::new();
    for index in 0..count {
        let places = (0..size.1).flat_map(|y| (0..size.0).map(move |x| (x, y)));
        let pixels = places.flat_map(|(x, y)| [pixel(index, x, y); 3]).collect();
        encoder
            .send(&encode::frame_from_rgb(&rgb(size.0, size.1, pixels)))
            .unwrap();
        packets.extend(std::iter::from_fn(|| encoder.receive()));
    }
    encoder.flush().unwrap();
    packets.extend(std::iter::from_fn(|| encoder.receive()));
    let stream = VideoStream::new(VideoCodec::H264, &config, encoder.codec_config());
    let mut muxer = Muxer::new(ContainerFormat::Mp4, Cursor::new(Vec::new()), &stream).unwrap();
    for packet in &packets {
        muxer.write(packet).unwrap();
    }
    muxer.finish().unwrap().into_inner()
}

/// A bright pattern that moves, between black bars above and below it.
fn letterbox(size: (u32, u32), bar: u32, count: u32) -> Vec<u8> {
    grey_video(size, count, Quality::default(), |index, x, y| {
        if y < bar || y >= size.1 - bar {
            0
        } else {
            90 + ((x + y + index * 5) % 100) as u8
        }
    })
}

#[test]
fn black_bars_are_found_and_cut_off() {
    let data = letterbox((160, 120), 18, 30);
    for kind in [BorderKind::Black, BorderKind::Still] {
        let crop = find_borders(
            &data,
            &BorderOptions {
                kind,
                threads: Threads::new(3),
                ..BorderOptions::default()
            },
        );
        let wanted = Crop {
            left: 0,
            top: 18,
            width: 160,
            height: 84,
        };
        assert_eq!(crop.unwrap(), Some(wanted));
        let mut options = TranscodeOptions::new(VideoCodec::H264);
        options.crop = Some(wanted);
        let (file, summary) = encoded(&data, &options).unwrap();
        assert_eq!((summary.width, summary.height), (160, 84));
        assert_eq!(find_borders(&file, &BorderOptions::default()).unwrap(), None);
    }
    let whole = letterbox((160, 120), 0, 30);
    assert_eq!(find_borders(&whole, &BorderOptions::default()).unwrap(), None);
}

#[test]
fn pictures_without_noise_take_fewer_bytes() {
    const NOISE: u32 = 13;
    let mut state = 1_u32;
    let data = grey_video((160, 96), 12, Quality::nearest(95), |_, x, y| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (60 + x / 2 + y / 2 + (state >> 16) % NOISE) as u8
    });
    let mut options = TranscodeOptions::new(VideoCodec::H264);
    let sizes = [None, Some(2.0), Some(4.0)].map(|strength| {
        options.noise_reduction = strength;
        encoded(&data, &options).unwrap().1.new_video_bytes
    });
    assert!(sizes[1] < sizes[0] && sizes[2] * 4 < sizes[0], "{sizes:?}");
}

/// Every kind of target is followed or refused by each codec as its description says.
#[test]
fn encoders_do_what_they_say() {
    let mut state = 1_u32;
    let data = grey_video((96, 64), 32, Quality::HIGHEST, |index, x, y| {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (40 + (x + index) % 100 + y / 2 + (state >> 16) % 25) as u8
    });
    let infos = EncoderInfo::all();
    assert_eq!(infos.len(), 9);
    for info in infos {
        let codec = info.codec;
        for &container in &info.containers {
            let mut options = TranscodeOptions::new(codec);
            options.container = Some(container);
            let is_written = matches!(container, ContainerFormat::Mp4 | ContainerFormat::Matroska);
            assert_eq!(
                transcode(&data, &options).is_ok(),
                is_written,
                "{codec} into {container}"
            );
        }
        for speed in Speed::ALL {
            let mut options = TranscodeOptions::new(codec);
            options.container = Some(ContainerFormat::Matroska);
            options.speed = speed;
            options.for_old_players = info.has_old_form;
            let (file, _) = encoded(&data, &options).unwrap();
            assert_eq!(seen(&file).frames.len(), 32, "{codec} {speed}");
        }
        let mut options = TranscodeOptions::new(codec);
        options.container = Some(ContainerFormat::Matroska);
        options.target = Rate::Lossless.into();
        assert_eq!(encoded(&data, &options).is_ok(), info.is_lossless, "{codec}");
        options.target = Target::ShareOfSource(0.5);
        assert_eq!(transcode(&data, &options).is_ok(), info.obeys_bitrate, "{codec}");
        options.target = Quality::default().into();
        let estimate = transcode(&data, &options).unwrap().estimate(&Control::default());
        let (_, summary) = encoded(&data, &options).unwrap();
        let ratio = estimate.unwrap().new_video_bytes as f64 / summary.new_video_bytes as f64;
        assert!((0.8..1.25).contains(&ratio), "{codec}: {ratio}");
        options.target = Target::ShareOfSource(0.5);
        if !info.obeys_bitrate {
            continue;
        }
        let (_, half) = saved(&data, &options, &codec.short_name());
        assert!(!half.misses_target(), "{codec}: {half:?}");
        assert!(
            half.new_video_bytes * 10 < half.old_video_bytes * 6,
            "{codec}: {half:?}"
        );
        let max_bitrate = transcode(&data, &options).unwrap().rate().bits_per_second().unwrap();
        let quality = Quality::HIGHEST;
        options.target = Rate::Capped { quality, max_bitrate }.into();
        let (_, capped) = saved(&data, &options, &codec.short_name());
        assert!(!capped.misses_target(), "{codec}: {capped:?}");
        options.target = Target::FileSize(12_000);
        let expected = transcode(&data, &options).unwrap().expected_bytes().unwrap();
        assert!(expected.abs_diff(12_000) < 10, "{expected}");
        let (bytes, summary) = saved(&data, &options, &codec.short_name());
        assert!(!summary.misses_target(), "{codec}: {bytes} {summary:?}");
        assert!((6_000..14_500).contains(&bytes), "{codec}: {bytes} {summary:?}");
    }
}

#[test]
fn a_size_without_room_for_the_video_is_refused() {
    let data = fs::read(corpus().join("mkv/audio.mkv")).unwrap();
    let mut options = TranscodeOptions::new(VideoCodec::H264);
    options.target = Target::FileSize(3000);
    let error = transcode(&data, &options).unwrap_err();
    assert!(matches!(error, Error::TargetTooSmall { wanted: 3000, .. }), "{error}");
}

#[test]
fn the_old_video_is_a_cap() {
    let data = fs::read(corpus().join("h264/open_gop.mp4")).unwrap();
    let mut options = TranscodeOptions::new(VideoCodec::H264);
    options.target = Quality::HIGHEST.into();
    let (_, free) = encoded(&data, &options).unwrap();
    options.never_above_source = true;
    let (_, capped) = saved(&data, &options, "capped");
    assert!(free.new_video_bytes > free.old_video_bytes);
    assert!(!capped.misses_target(), "{capped:?}");
    assert!(capped.max_video_bytes.unwrap().abs_diff(capped.old_video_bytes) < 10);
}

#[test]
fn a_file_that_would_grow_is_not_written() {
    let data = fs::read(corpus().join("h264/open_gop.mp4")).unwrap();
    let mut options = TranscodeOptions::new(VideoCodec::Mjpeg);
    options.target = Quality::HIGHEST.into();
    options.only_smaller = true;
    let target = std::env::temp_dir().join(format!("vidia-{}.mp4", std::process::id()));
    let job = transcode(&data, &options).unwrap();
    let outcome = job.save(&target, Existing::Keep, &Control::default()).unwrap();
    assert_eq!(outcome, Outcome::NotSmaller);
    assert!(!target.exists());

    let control = Control::default();
    control.cancel();
    assert!(matches!(
        job.save(&target, Existing::Keep, &control),
        Err(Error::Cancelled)
    ));
    assert!(!target.exists());
}

#[test]
fn marked_videos_lose_their_fields() {
    for (name, is_interlaced) in [("h264/interlaced_cavlc.mp4", true), ("h264/main_cabac_b.mp4", false)] {
        let data = fs::read(corpus().join(name)).unwrap();
        let mut options = TranscodeOptions::new(VideoCodec::H264);
        options.deinterlacing = Deinterlacing::WhereMarked;
        let job = transcode(&data, &options).unwrap();
        assert_eq!(job.is_deinterlaced(), is_interlaced, "{name}");
        let mut file = Vec::new();
        let outcome = job.write_to(&mut file, &Control::default()).unwrap();
        assert!(matches!(outcome, Outcome::Written(_)), "{name}");
        assert_eq!(seen(&file).times.len(), seen(&data).times.len(), "{name}");
        assert_eq!(seen(&file).video.scanning, None, "{name}");
    }
}

/// Films on DVDs are interlaced streams of pictures that were taken in one go.
#[test]
fn whole_pictures_keep_their_lines() {
    const EXTENSION: [u8; 5] = [0, 0, 1, 0xB5, 0x8F];
    const PROGRESSIVE_FRAME: usize = 8;
    let first_picture = |data: &[u8]| {
        let mut options = TranscodeOptions::new(VideoCodec::Ffv1);
        options.deinterlacing = Deinterlacing::WhereMarked;
        let job = transcode(data, &options).unwrap();
        let mut file = Vec::new();
        let outcome = job.write_to(&mut file, &Control::default()).unwrap();
        assert!(matches!(outcome, Outcome::Written(_)));
        let mut reader = VideoReader::open(&file, Limits::default(), &Cancel::default()).unwrap();
        (job.is_deinterlaced(), reader.next_frame().unwrap().unwrap().1.planes)
    };
    let data = fs::read(corpus().join("mpeg2/interlaced.mkv")).unwrap();
    let mut reader = VideoReader::open(&data, Limits::default(), &Cancel::default()).unwrap();
    let old = reader.next_frame().unwrap().unwrap().1.planes;
    let (is_deinterlaced, planes) = first_picture(&data);
    assert!(is_deinterlaced);
    assert_ne!(planes, old);

    let places = data.windows(EXTENSION.len()).enumerate();
    let mut places = places.filter(|(_, bytes)| *bytes == EXTENSION).map(|(place, _)| place);
    let first = places.next().unwrap();
    let mut marked = data.clone();
    marked[first + PROGRESSIVE_FRAME] |= 0x80;
    let (is_deinterlaced, planes) = first_picture(&marked);
    assert!(is_deinterlaced);
    assert_eq!(planes, old);
}

#[test]
fn every_field_becomes_a_picture() {
    let data = fs::read(corpus().join("h264/interlaced_cavlc.mp4")).unwrap();
    let mut options = TranscodeOptions::new(VideoCodec::H264);
    options.deinterlacing = Deinterlacing::WhereMarked;
    options.picture_per_field = true;
    let old = seen(&data).times;
    let new = |options: &TranscodeOptions| {
        let mut file = Vec::new();
        let job = transcode(&data, options).unwrap();
        let outcome = job.write_to(&mut file, &Control::default()).unwrap();
        assert!(matches!(outcome, Outcome::Written(_)));
        seen(&file).times
    };
    let doubled = new(&options);
    assert_eq!(doubled.len(), old.len() * 2);
    assert!(doubled.is_sorted_by(|before, after| before < after));

    options.max_frame_rate = Some(old.len() as f64 / (old[old.len() - 1] - old[0]));
    assert!(new(&options).len() < doubled.len());

    // without marked fields nothing is doubled
    let progressive = fs::read(corpus().join("h264/main_cabac_b.mp4")).unwrap();
    options.max_frame_rate = None;
    let mut file = Vec::new();
    let job = transcode(&progressive, &options).unwrap();
    let outcome = job.write_to(&mut file, &Control::default()).unwrap();
    assert!(matches!(outcome, Outcome::Written(_)));
    assert_eq!(seen(&file).times.len(), seen(&progressive).times.len());
}

#[test]
fn fields_that_stay_are_marked() {
    let data = fs::read(corpus().join("h264/interlaced_cavlc.mp4")).unwrap();
    let scanning_after = |size: PictureSize| {
        let mut options = TranscodeOptions::new(VideoCodec::H264);
        options.size = size;
        let mut file = Vec::new();
        let job = transcode(&data, &options).unwrap();
        let outcome = job.write_to(&mut file, &Control::default()).unwrap();
        assert!(matches!(outcome, Outcome::Written(_)));
        seen(&file).video.scanning
    };
    let old = vidia::probe::scanning(&data, Limits::default(), &Control::default()).unwrap();
    assert!(matches!(old, Some(Scanning::Interlaced { .. })));
    assert_eq!(scanning_after(PictureSize::Same), old);
    let smaller = PictureSize::Within { width: 48, height: 48 };
    assert_eq!(scanning_after(smaller), None);
}
