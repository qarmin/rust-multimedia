//! Decoding only what a few pictures need against decoding everything.

use std::{fs, iter, path::Path};

use super::{codec_of, samples_with};
use crate::{
    Limits, containers,
    decoders::common::{
        VideoDecoder,
        links::{Follower, Links, Need, Plan},
    },
    media::{Frame, Packet, Track, VideoCodec},
};

/// How to make the two halves that have to agree with each other for a track.
#[derive(Clone, Copy)]
pub struct Maker {
    pub follower: fn(&Track) -> Box<dyn Follower>,
    pub decoder: fn(&Track) -> Box<dyn VideoDecoder>,
}

/// Packets on the way to one picture after the other, and those of them that had to be decoded.
#[derive(Debug, Default, Clone, Copy)]
pub struct Saving {
    pub packets: usize,
    pub decoded: usize,
}

fn packets(data: &[u8]) -> (Track, Vec<Packet<'_>>) {
    let mut demuxer = containers::open(data, Limits::default(), &crate::Cancel::default()).unwrap();
    let mut tracks = demuxer.info().tracks.iter();
    let track = tracks.find(|track| track.video().is_some()).cloned().unwrap();
    let packets = iter::from_fn(|| demuxer.next_packet().ok().flatten());
    let packets = packets.filter(|packet| packet.track == track.id).enumerate();
    let numbered = packets.map(|(index, packet)| Packet {
        pts: Some(index as i64),
        ..packet
    });
    let packets = numbered.collect();
    (track, packets)
}

/// The frames of the packets, which have the numbers of these as their times.
fn decode(decoder: &mut dyn VideoDecoder, packets: &[Packet<'_>], needs: impl Fn(usize) -> Vec<Need>) -> Vec<Frame> {
    let mut frames = Vec::new();
    for (index, packet) in packets.iter().enumerate() {
        // a picture tells by itself that it is damaged
        let _ = decoder.send_needed(packet, &needs(index));
        frames.extend(iter::from_fn(|| decoder.receive()));
    }
    let _ = decoder.flush();
    frames.extend(iter::from_fn(|| decoder.receive()));
    frames
}

/// Decodes a file once for each of about `count` pictures.
pub fn check_needs_of_file(path: &Path, maker: Maker, count: usize) -> Saving {
    let data = fs::read(path).unwrap();
    let (track, packets) = packets(&data);
    let all = decode(&mut *(maker.decoder)(&track), &packets, |_| Vec::new());
    let mut saving = Saving::default();
    let mut check = |plans: &[(usize, Plan)], end: usize, wanted: &dyn Fn(usize) -> bool| {
        let needs = |index: usize| {
            let (start, plan) = plans.iter().rfind(|(start, _)| *start <= index).unwrap();
            plan.of_packet(index - start).to_vec()
        };
        let frames = decode(&mut *(maker.decoder)(&track), &packets[..end], needs);
        let of_wanted = |frame: &&Frame| frame.pts.is_some_and(|pts| pts < end as i64 && wanted(pts as usize));
        let expected: Vec<_> = all.iter().filter(of_wanted).collect();
        // a picture behind the end can take back earlier ones that were not shown yet
        let is_taken_back = |frame: &&Frame| end < packets.len() && all.iter().all(|other| other.pts != frame.pts);
        let found: Vec<_> = frames
            .iter()
            .filter(of_wanted)
            .filter(|frame| !is_taken_back(frame))
            .collect();
        assert!(expected == found, "{}: other frames without the rest", path.display());
        saving.packets += end;
        saving.decoded += (0..end)
            .filter(|&index| needs(index).contains(&Need::Everything))
            .count();
    };
    let links = |follower: &mut Box<dyn Follower>, range: std::ops::Range<usize>, wanted: &dyn Fn(usize) -> bool| {
        let follow = |index: usize| (follower.follow(&packets[index].data), wanted(index));
        range.map(follow).collect::<Vec<_>>()
    };
    for index in (0..packets.len()).step_by(packets.len().div_ceil(count).max(1)) {
        let is_wanted = |other: usize| other == index;
        // the next packet may bring the other field
        let end = packets.len().min(index + 2);
        let links = links(&mut (maker.follower)(&track), 0..end, &is_wanted);
        check(&[(0, Plan::new(&links, 0, &Links::default()))], end, &is_wanted);
    }
    // in two parts, the second of which may need anything of the first
    let middle = packets.len() / 2;
    let is_wanted = |index: usize| index >= middle && index.is_multiple_of(3);
    let mut follower = (maker.follower)(&track);
    let before = links(&mut follower, 0..middle, &is_wanted);
    let first = before
        .iter()
        .flat_map(|(frames, _)| frames)
        .map(Vec::len)
        .sum::<usize>() as u64;
    let plan = Plan::new(&before, 0, &follower.stored());
    let behind = links(&mut follower, middle..packets.len(), &is_wanted);
    let rest = Plan::new(&behind, first, &Links::default());
    check(&[(0, plan), (middle, rest)], packets.len(), &is_wanted);
    saving
}

/// Decodes the samples of a codec once for every picture with only the frames that this needs, which has to give the same
/// picture and to spare the given share of all packets.
pub fn check_needs(codec: VideoCodec, maker: Maker, spared: f64) {
    let samples = samples_with("frames").into_iter().map(|(path, _)| path);
    let mut sum = Saving::default();
    for path in samples.filter(|path| codec_of(path) == Some(codec)) {
        let saving = check_needs_of_file(&path, maker, usize::MAX);
        sum.packets += saving.packets;
        sum.decoded += saving.decoded;
    }
    let share = 1.0 - sum.decoded as f64 / sum.packets.max(1) as f64;
    assert!(share >= spared, "only {share:.3} of all packets are left out");
}
