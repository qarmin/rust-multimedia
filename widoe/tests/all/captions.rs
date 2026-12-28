//! Closed captions in the pictures of a video that is encoded again.
#![cfg(all(
    feature = "transcode",
    feature = "encode",
    feature = "containers",
    feature = "codecs"
))]

use std::io::Cursor;

use widoe::{
    Cancel, ContainerFormat, Control, Limits,
    captions::{CaptionChannel, CaptionOptions, captions},
    containers,
    edit::{SubtitleOptions, TrimOptions, from_srt, subtitle_tracks, subtitles, to_srt, trim},
    encode::{
        self, EncoderConfig,
        mux::{Muxer, VideoStream},
    },
    media::VideoCodec,
    transcode::{Outcome, TranscodeOptions, transcode},
};

const SIZE: u32 = 64;
const PICTURES: u8 = 20;
const RATE: u32 = 10;
const KEY_INTERVAL: u32 = 10;
/// What stands in front of the number of the picture in its caption.
const BEFORE_NUMBER: &[u8] = b"GA94\x03\x41\xFF\xFC";

/// A message of H.264 with the captions of one picture, as ATSC A/53 has them.
fn caption([first, second]: [u8; 2]) -> Vec<u8> {
    let payload = [&[0xB5, 0, 0x31][..], BEFORE_NUMBER, &[first, second, 0xFF]].concat();
    let unit = [&[6, 4, payload.len() as u8][..], &payload, &[0x80]].concat();
    [&(unit.len() as u32).to_be_bytes()[..], &unit].concat()
}

fn video_with_captions() -> Vec<u8> {
    video_with(|number| [0x80 | number, 0x20])
}

fn video_with(pair_of: impl Fn(u8) -> [u8; 2]) -> Vec<u8> {
    let mut config = EncoderConfig::new(SIZE, SIZE, RATE);
    // captions are in the order of decoding then
    config.reorder = true;
    config.keyframe_interval = KEY_INTERVAL;
    let mut encoder = encode::open(VideoCodec::H264, config).unwrap();
    let mut packets = Vec::new();
    for number in 0..PICTURES {
        let samples = (0..SIZE * SIZE).flat_map(|at| [(at % SIZE) as u8 * 2 + number; 3]);
        let picture = widoe::Image::from_u8(SIZE, SIZE, imagia::ColorType::Rgb, samples.collect()).unwrap();
        encoder.send(&encode::frame_from_rgb(&picture)).unwrap();
        packets.extend(std::iter::from_fn(|| encoder.receive()));
    }
    encoder.flush().unwrap();
    packets.extend(std::iter::from_fn(|| encoder.receive()));
    let stream = VideoStream::new(VideoCodec::H264, &config, encoder.codec_config());
    let mut muxer = Muxer::new(ContainerFormat::Mp4, Cursor::new(Vec::new()), &stream).unwrap();
    for packet in &mut packets {
        packet.data.splice(..0, caption(pair_of(packet.pts as u8)));
        muxer.write(packet).unwrap();
    }
    muxer.finish().unwrap().into_inner()
}

/// The numbers of the captions in the order in which their pictures are shown.
fn captions_in(data: &[u8]) -> Vec<Vec<u8>> {
    let mut demuxer = containers::open(data, Limits::default(), &Cancel::default()).unwrap();
    let mut pictures = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        let windows = packet.data.windows(BEFORE_NUMBER.len() + 1);
        let numbers = windows.filter_map(|window| window.strip_prefix(BEFORE_NUMBER).map(|number| number[0] & 0x7F));
        pictures.push((packet.pts, numbers.collect()));
    }
    pictures.sort_by_key(|&(time, _)| time);
    pictures.into_iter().map(|(_, numbers)| numbers).collect()
}

#[test]
fn captions_stay_at_their_pictures() {
    let data = video_with_captions();
    let every_number: Vec<Vec<u8>> = (0..PICTURES).map(|number| vec![number]).collect();
    assert_eq!(captions_in(&data), every_number);
    for codec in [VideoCodec::H264, VideoCodec::Hevc, VideoCodec::Av1] {
        for most in [None, Some(f64::from(RATE) / 2.0)] {
            let mut options = TranscodeOptions::new(codec);
            options.max_frame_rate = most;
            let mut file = Vec::new();
            let job = transcode(&data, &options).unwrap();
            let outcome = job.write_to(&mut file, &Control::default()).unwrap();
            assert!(matches!(outcome, Outcome::Written(_)));
            let captions = captions_in(&file);
            if most.is_none() {
                assert_eq!(captions, every_number, "{codec}");
            } else {
                assert!(captions.len() < every_number.len(), "{codec}");
                // the text of the pictures between is not lost, only what comes behind the last one
                let numbers = captions.concat();
                assert!(
                    numbers.iter().copied().eq(0..numbers.len() as u8),
                    "{codec}: {numbers:?}"
                );
                assert!(numbers.len() + 2 > usize::from(PICTURES), "{codec}: {numbers:?}");
            }
        }
    }
}

#[test]
fn captions_become_text() {
    // with their odd parity: begin a hidden text, "Hi", show it, erase it
    let data = video_with(|number| match number {
        0 => [0x94, 0x20],
        1 => [0xC8, 0xE9],
        2 => [0x94, 0x2F],
        7 => [0x94, 0x2C],
        _ => [0x80, 0x80],
    });
    let mut options = CaptionOptions::default();
    let found = captions(&data, &options).unwrap();
    assert_eq!(to_srt(&found), "1\n00:00:00,200 --> 00:00:00,700\nHi\n");
    options.channel = CaptionChannel::Third;
    assert_eq!(captions(&data, &options).unwrap(), []);
}

/// AVI and bare streams only number their packets in the order of decoding.
#[test]
fn captions_are_read_in_the_order_of_the_pictures() {
    const SLICE: [u8; 4] = [0, 0, 1, 1];
    const TEXT: &[u8] = b"One two three four five.";
    let mut config = EncoderConfig::new(SIZE, SIZE, RATE);
    config.reorder = true;
    let mut encoder = encode::open(VideoCodec::Mpeg2, config).unwrap();
    let mut packets = Vec::new();
    for number in 0..PICTURES {
        let samples = (0..SIZE * SIZE).flat_map(|at| [(at % SIZE) as u8 * 2 + number; 3]);
        let picture = widoe::Image::from_u8(SIZE, SIZE, imagia::ColorType::Rgb, samples.collect()).unwrap();
        encoder.send(&encode::frame_from_rgb(&picture)).unwrap();
        packets.extend(std::iter::from_fn(|| encoder.receive()));
    }
    encoder.flush().unwrap();
    packets.extend(std::iter::from_fn(|| encoder.receive()));
    assert!(!packets.is_sorted_by_key(|packet| packet.pts));

    let with_parity = |byte: u8| byte | u8::from(byte.count_ones().is_multiple_of(2)) << 7;
    let words: Vec<[u8; 2]> = TEXT.as_chunks().0.to_vec();
    for packet in &mut packets {
        let pair = match packet.pts as usize {
            0 => [0x94, 0x20],
            number if number <= words.len() => words[number - 1].map(with_parity),
            number if number == words.len() + 1 => [0x94, 0x2F],
            _ => [0x80, 0x80],
        };
        let captions = [&[0, 0, 1, 0xB2][..], BEFORE_NUMBER, &pair, &[0xFF]].concat();
        let slice = packet.data.windows(SLICE.len()).position(|window| window == SLICE);
        let slice = slice.unwrap();
        packet.data.splice(slice..slice, captions);
    }
    let bare: Vec<u8> = packets.iter().flat_map(|packet| packet.data.clone()).collect();
    let found = captions(&bare, &CaptionOptions::default()).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].text.as_bytes(), TEXT);
    let mut file = Vec::new();
    let mut options = TranscodeOptions::new(VideoCodec::H264);
    options.container = Some(ContainerFormat::Mp4);
    let job = transcode(&bare, &options).unwrap();
    let outcome = job.write_to(&mut file, &Control::default()).unwrap();
    assert!(matches!(outcome, Outcome::Written(_)));
    assert_eq!(captions(&file, &CaptionOptions::default()).unwrap(), found);
}

#[test]
fn subtitles_get_a_track_of_their_own() {
    let data = video_with_captions();
    let mut options = TrimOptions {
        subtitles: from_srt("1\n00:00:00,200 --> 00:00:00,700\n<i>Hi</i>\n\n2\n00:00:09,000 --> 00:00:10,000\nlate\n"),
        ..TrimOptions::default()
    };
    assert!(matches!(trim(&data, &options), Err(widoe::Error::Unsupported(_))));
    options.container = Some(ContainerFormat::Matroska);
    let mut file = Vec::new();
    let cut = trim(&data, &options).unwrap();
    cut.write_to(&mut file, &Control::default()).unwrap();
    let mut demuxer = containers::open(&file, Limits::default(), &Cancel::default()).unwrap();
    let tracks = demuxer.info().tracks.clone();
    assert_eq!(tracks.len(), 2);
    let texts = tracks.iter().find(|track| track.video().is_none()).unwrap();
    let mut found = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        if packet.track == texts.id {
            let start = texts.time_base.seconds(packet.pts.unwrap());
            found.push(((start * 1000.0).round() as i64, packet.data.into_owned()));
        }
    }
    assert_eq!(found, [(200, b"<i>Hi</i>".to_vec())]);
    let listed = subtitle_tracks(&file, Limits::default(), &Cancel::default()).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!((listed[0].id, listed[0].language.as_deref()), (texts.id, None));
    let read = subtitles(&file, &SubtitleOptions::default()).unwrap();
    assert_eq!(to_srt(&read), "1\n00:00:00,200 --> 00:00:00,700\n<i>Hi</i>\n");
}

#[cfg(feature = "smart-cut")]
#[test]
fn captions_stay_where_only_the_cut_is_encoded() {
    use std::time::Duration;

    use widoe::edit::Precision;

    const FIRST: u8 = 5;
    let data = video_with_captions();
    let start = Duration::from_secs_f64(f64::from(FIRST) / f64::from(RATE));
    let mut options = TrimOptions::keep([start..Duration::from_secs(1000)]);
    options.precision = Precision::Encoded;
    let cut = trim(&data, &options).unwrap();
    assert!((1..usize::from(PICTURES - FIRST)).contains(&cut.encoded_pictures()));
    let mut file = Vec::new();
    cut.write_to(&mut file, &Control::default()).unwrap();
    let wanted: Vec<Vec<u8>> = (FIRST..PICTURES).map(|number| vec![number]).collect();
    assert_eq!(captions_in(&file), wanted);
}
