#![expect(
    clippy::unwrap_used,
    reason = "clippy does not see that helpers behind several conditions belong to tests"
)]

use super::*;
use crate::{codecs, containers};

const MOVIE: &[u8] = include_bytes!("../../../tests/corpus/h264/main_cabac_b.mp4");

/// Hardware that gives up at some point.
struct Fragile {
    inner: BoxedDecoder,
    /// Packets that it still takes.
    left: usize,
}

impl VideoDecoder for Fragile {
    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        self.left = self
            .left
            .checked_sub(1)
            .ok_or_else(|| Error::Unsupported("enough".to_owned()))?;
        self.inner.send(packet)
    }

    fn receive(&mut self) -> Option<Frame> {
        self.inner.receive()
    }

    fn flush(&mut self) -> Result<()> {
        self.inner.flush()
    }
}

fn track() -> Track {
    let demuxer = containers::open(MOVIE, Limits::default(), &Cancel::default()).unwrap();
    let tracks = &demuxer.info().tracks;
    tracks.iter().find(|track| track.video().is_some()).unwrap().clone()
}

/// The movie is decoded `repeats` times in a row, so that there is more than one key picture.
fn decode(decoder: &mut dyn VideoDecoder, repeats: usize) -> Vec<Frame> {
    let mut frames = Vec::new();
    for _ in 0..repeats {
        let mut demuxer = containers::open(MOVIE, Limits::default(), &Cancel::default()).unwrap();
        while let Some(packet) = demuxer.next_packet().unwrap() {
            decoder.send(&packet).unwrap();
            frames.extend(std::iter::from_fn(|| decoder.receive()));
        }
    }
    decoder.flush().unwrap();
    frames.extend(std::iter::from_fn(|| decoder.receive()));
    frames
}

fn with_engine(engine: Engine) -> HardwareDecoder {
    let track = track();
    HardwareDecoder {
        engine,
        backend: None,
        passed_over: Vec::new(),
        without_software: false,
        video: *track.video().unwrap(),
        history: History::new(&track, Limits::default()),
        track,
        limits: Limits::default(),
        cancel: Cancel::default(),
        threads: 1,
        ready: VecDeque::new(),
    }
}

fn software() -> BoxedDecoder {
    codecs::open(&track(), Limits::default(), &Cancel::default()).unwrap()
}

#[test]
fn software_takes_over_at_any_packet() {
    let expected = decode(&mut *software(), 2);
    for left in [0, 1, 3, expected.len() / 2, expected.len() / 2 + 1, expected.len() - 1] {
        let hardware = Fragile {
            inner: software(),
            left,
        };
        let mut decoder = with_engine(Engine::Hardware(Box::new(hardware)));
        assert_eq!(decoder.refusal(), None);
        let frames = decode(&mut decoder, 2);
        assert!(frames == expected, "{left} packets");
        assert_eq!(decoder.refusal(), Some("enough"));
    }
}

#[test]
fn a_refusal_is_final_where_software_is_not_wanted() {
    let hardware = Fragile {
        inner: software(),
        left: 1,
    };
    let mut decoder = with_engine(Engine::Hardware(Box::new(hardware)));
    decoder.without_software = true;
    let mut demuxer = containers::open(MOVIE, Limits::default(), &Cancel::default()).unwrap();
    let mut packets = std::iter::from_fn(|| demuxer.next_packet().unwrap());
    decoder.send(&packets.next().unwrap()).unwrap();
    for packet in packets.by_ref().take(2) {
        assert!(matches!(decoder.send(&packet), Err(Error::Unsupported(reason)) if reason == "enough"));
    }
    assert!(decoder.flush().is_err());
    assert!(decoder.receive().is_none());
    assert_eq!(decoder.refusal(), Some("enough"));
}

#[test]
fn only_what_follows_a_key_picture_is_remembered() {
    let hardware = Fragile {
        inner: software(),
        left: usize::MAX,
    };
    let mut decoder = with_engine(Engine::Hardware(Box::new(hardware)));
    let frames = decode(&mut decoder, 2);
    assert_eq!(decoder.history.packets.as_ref().unwrap().len(), frames.len() / 2);
}

#[test]
fn the_frames_are_the_same_with_and_without_a_graphics_card() {
    let mut decoder = open(&track(), Limits::default(), &Cancel::default(), &Choice::default()).unwrap();
    let frames = decode(&mut decoder, 1);
    assert_eq!(frames, decode(&mut *software(), 1));
}

#[test]
fn many_decoders_share_a_graphics_card() {
    const AT_ONCE: usize = 4;
    let expected = decode(&mut *software(), 2);
    std::thread::scope(|scope| {
        for _ in 0..AT_ONCE {
            scope.spawn(|| {
                let mut decoder = open(&track(), Limits::default(), &Cancel::default(), &Choice::default()).unwrap();
                let frames = decode(&mut decoder, 2);
                assert!(frames == expected, "other pictures");
            });
        }
    });
}

/// Leading pictures behind a clean random access picture would be lost when a decoder began there.
#[test]
fn streams_are_only_parted_where_nothing_is_lost() {
    const CLOSED: &[u8] = include_bytes!("../../../tests/corpus/hevc/closed_gop.mkv");
    const OPEN: &[u8] = include_bytes!("../../../tests/corpus/hevc/open_gop.mp4");
    let parts = |data| {
        let mut demuxer = containers::open(data, Limits::default(), &Cancel::default()).unwrap();
        let track = demuxer.info().tracks.first().unwrap().clone();
        let mut follower = codecs::follower(&track, Limits::default()).unwrap();
        let mut parts = Vec::new();
        while let Some(packet) = demuxer.next_packet().unwrap() {
            follower.follow(&packet.data).unwrap();
            if packet.key {
                parts.push(follower.may_part());
            }
        }
        parts
    };
    assert_eq!(parts(CLOSED), [true; 3]);
    assert_eq!(parts(OPEN), [true, false, false]);
}

/// The settings are moved from the container into the first packet, where a decoder that begins later does not see them.
#[test]
fn software_learns_the_settings_of_earlier_packets() {
    const HEAD: usize = 5;
    const NO_SETS: [u8; 2] = [0xE0, 0];
    let mut bare = track();
    let head = bare.codec_config.get(..HEAD).unwrap().to_vec();
    let mut segmenter = Segmenter::new(&bare);
    let mut rest = bare.codec_config.get(HEAD + 1..).unwrap();
    let mut settings = Vec::new();
    for is_last in [false, true] {
        let (length, behind) = rest.split_first_chunk::<2>().unwrap();
        let (set, behind) = behind.split_at(u16::from_be_bytes(*length).into());
        settings.extend((set.len() as u32).to_be_bytes());
        settings.extend_from_slice(set);
        // the number of picture parameter sets lies between
        rest = if is_last { behind } else { behind.get(1..).unwrap() };
    }
    bare.codec_config = [&head[..], &NO_SETS].concat();
    let mut packets = Vec::new();
    for _ in 0..2 {
        let mut demuxer = containers::open(MOVIE, Limits::default(), &Cancel::default()).unwrap();
        while let Some(packet) = demuxer.next_packet().unwrap() {
            packets.push(owned(&packet));
        }
    }
    let first = packets.first_mut().unwrap();
    first.data = Cow::Owned([&settings[..], &first.data].concat());
    segmenter.observe(first);
    assert!(segmenter.known().data.starts_with(&settings));

    let open = || codecs::open(&bare, Limits::default(), &Cancel::default()).unwrap();
    let decode = |decoder: &mut dyn VideoDecoder| {
        let mut frames = Vec::new();
        for packet in &packets {
            decoder.send(packet).unwrap();
            frames.extend(std::iter::from_fn(|| decoder.receive()));
        }
        decoder.flush().unwrap();
        frames.extend(std::iter::from_fn(|| decoder.receive()));
        frames
    };
    let expected = decode(&mut *open());
    let hardware = Fragile {
        inner: open(),
        left: packets.len() - 2,
    };
    let mut decoder = with_engine(Engine::Hardware(Box::new(hardware)));
    decoder.history = History::new(&bare, Limits::default());
    decoder.track = bare.clone();
    assert_eq!(decode(&mut decoder), expected);
    assert_eq!(decoder.refusal(), Some("enough"));
}
