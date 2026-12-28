//! Every sample of this decoder in `tests/corpus` against ffmpeg.

use std::{fs, thread, time::Duration};

use crate::{
    Cancel, Limits, containers,
    decoders::{
        common::{VideoDecoder, interrupt},
        testing::{Maker, Planning},
        vp9::{Vp9Decoder, Vp9Follower, Vp9Planner},
    },
    media::VideoCodec,
};

#[test]
fn samples_match_ffmpeg() {
    crate::decoders::testing::check_codecs(&[VideoCodec::Vp9]);
}

#[test]
fn damage_gives_the_same_on_threads() {
    crate::decoders::testing::check_damage_on_threads(VideoCodec::Vp9);
}

#[test]
fn frames_that_nobody_needs_change_nothing() {
    const SPARED: f64 = 0.01;
    let maker = Maker {
        follower: |_| Box::new(Vp9Follower::default()),
        decoder: |_| Box::new(Vp9Decoder::new(Limits::default())),
    };
    crate::decoders::testing::check_needs(VideoCodec::Vp9, maker, SPARED);
}

/// The flag goes up in different places, also while bands of the loop filter wait for the one above them.
#[test]
fn stopping_at_any_moment_ends_all_threads() {
    const ROUNDS: u64 = 40;
    let data = fs::read(crate::decoders::testing::corpus().join("vp9/profile0.webm")).unwrap();
    for round in 0..ROUNDS {
        let cancel = Cancel::default();
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_micros(500 * round));
                cancel.cancel();
            });
            interrupt::watching(&cancel, || {
                let mut demuxer = containers::open(&data, Limits::default(), &Cancel::default()).unwrap();
                let mut decoder = Vp9Decoder::new(Limits::default());
                decoder.set_threads(4);
                while let Ok(Some(packet)) = demuxer.next_packet() {
                    let sent = decoder.send(&packet);
                    assert!(sent.is_ok() || interrupt::requested());
                    decoder.receive();
                }
            });
        });
    }
}

#[test]
fn hardware_would_show_the_same_pictures() {
    let planning = Planning {
        planner: |_| Vp9Planner::new(Limits::default()),
        decoder: |_| Box::new(Vp9Decoder::new(Limits::default())),
        surfaces: |job| (job.surface, job.stored.into_iter().flatten().collect()),
    };
    crate::decoders::testing::check_planner(VideoCodec::Vp9, &planning);
}
