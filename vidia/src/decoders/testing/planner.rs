//! What planners tell hardware, next to what the decoders of the same codecs do.

use std::{collections::BTreeSet, fs, iter, path::Path};

use crate::{
    Cancel, Limits, containers,
    decoders::{
        common::{
            VideoDecoder,
            accelerated::{PicturePlanner, ShownPicture, Step},
        },
        testing::{codec_of, samples_with},
    },
    media::{Frame, Packet, Track, VideoCodec},
};

/// No codec keeps more pictures, and they may stay when a stream ends.
const MOST_REFERENCES: usize = 16;

/// Makes both for a track, and tells what matters of a job: the surface it decodes into and those it reads.
pub struct Planning<P: PicturePlanner> {
    pub planner: fn(&Track) -> P,
    pub decoder: fn(&Track) -> Box<dyn VideoDecoder>,
    pub surfaces: fn(&P::Job) -> (u32, Vec<u32>),
}

fn for_packets(path: &Path, mut work: impl FnMut(&Track, Option<&Packet<'_>>)) {
    let data = fs::read(path).unwrap();
    let mut demuxer = containers::open(&data, Limits::default(), &Cancel::default()).unwrap();
    let tracks = &demuxer.info().tracks;
    let track = tracks.iter().find(|track| track.video().is_some()).unwrap().clone();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        if packet.track == track.id {
            work(&track, Some(&packet));
        }
    }
    work(&track, None);
}

fn decode(path: &Path, open: fn(&Track) -> Box<dyn VideoDecoder>) -> Vec<Frame> {
    let mut decoder = None;
    let mut frames = Vec::new();
    for_packets(path, |track, packet| {
        let decoder = decoder.get_or_insert_with(|| open(track));
        match packet {
            Some(packet) => decoder.send(packet),
            None => decoder.flush(),
        }
        .unwrap();
        frames.extend(iter::from_fn(|| decoder.receive()));
    });
    frames
}

/// Follows the steps like hardware would, and fails when one asks for a surface that is not there.
fn plan<P: PicturePlanner>(path: &Path, planning: &Planning<P>) -> Vec<ShownPicture> {
    let mut planner = None;
    let mut shown = Vec::new();
    let mut held = BTreeSet::new();
    for_packets(path, |track, packet| {
        let planner = planner.get_or_insert_with(|| (planning.planner)(track));
        match packet {
            Some(packet) => planner.send(packet),
            None => planner.flush(),
        }
        .unwrap();
        while let Some(step) = planner.next_step() {
            match step {
                Step::Decode(job) => {
                    let (target, needed) = (planning.surfaces)(&job);
                    for surface in needed {
                        assert!(held.contains(&surface), "{}: no surface {surface}", path.display());
                    }
                    held.insert(target);
                }
                Step::Show(picture) => {
                    assert!(held.contains(&picture.surface), "{}: shown early", path.display());
                    shown.push(picture);
                }
                Step::Release(surface) => assert!(held.remove(&surface), "{}: released twice", path.display()),
            }
        }
    });
    let is_bounded = held.len() <= MOST_REFERENCES;
    assert!(is_bounded, "{}: surfaces {held:?} are left", path.display());
    shown
}

/// Every sample of the codec has to give the same pictures in the same order with the planner as with the decoder.
pub fn check_planner<P: PicturePlanner>(codec: VideoCodec, planning: &Planning<P>) {
    let samples = samples_with("frames").into_iter().map(|(path, _)| path);
    for path in samples.filter(|path| codec_of(path) == Some(codec)) {
        let expected = decode(&path, planning.decoder);
        let shown = plan(&path, planning);
        assert_eq!(shown.len(), expected.len(), "{}", path.display());
        for (picture, frame) in shown.iter().zip(&expected) {
            let shape = &picture.shape;
            let planned = (
                (shape.width, shape.height, shape.chroma, shape.bit_depth),
                (shape.color, shape.pixel_aspect, picture.pts, picture.damaged),
            );
            let decoded = (
                (frame.width, frame.height, frame.chroma, frame.bit_depth),
                (frame.color, frame.pixel_aspect, frame.pts, frame.damaged),
            );
            assert_eq!(planned, decoded, "{}", path.display());
        }
    }
}
