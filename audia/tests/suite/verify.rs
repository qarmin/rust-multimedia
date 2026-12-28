//! Reading packets without making sound of them finds the same damage as decoding them.

use std::borrow::Cow;

use audia::{Control, codecs, containers, media::Track, samples::AudioBuffer};

use crate::{hostile::Random, samples::samples};

/// Every so many packets one is damaged.
const DAMAGED: usize = 3;
const DIRECTORIES: &[&str] = &[
    "aac",
    "ac3",
    "ac3_swapped",
    "adpcm",
    "adpcm_ima",
    "aiff",
    "ape",
    "au",
    "avi",
    "avi_lossy",
    "avi_tags",
    "caf",
    "chain",
    "flac",
    "flv",
    "flv_lossy",
    "flv_new",
    "flv_new_lossy",
    "flv_new_opus",
    "gsm",
    "labels",
    "m4a",
    "matroska",
    "mp4",
    "mp4_opus",
    "mpeg",
    "mpeg_boxes",
    "mpegps",
    "mpegps_music",
    "mpegps_pcm",
    "mpegts",
    "mpegts_latm",
    "mpegts_opus",
    "mpegts_pcm",
    "musepack",
    "musepack_noise",
    "nellymoser",
    "oggflac",
    "opus",
    "sbc",
    "speex",
    "truehd",
    "unsupported",
    "vorbis",
    "wav",
    "wav_aac",
    "wav_frames",
    "wav_latm",
    "wav_packed",
    "wavpack",
    "webm",
];
const ROUNDS: u64 = 4;

#[test]
fn packets_are_judged_as_if_they_were_decoded() {
    let mut damaged = 0;
    for sample in DIRECTORIES.iter().flat_map(|directory| samples(directory)) {
        for round in 0..ROUNDS {
            damaged += compare(&sample.name, &sample.data, round);
        }
    }
    assert!(damaged > 1000);
}

/// Returns how many packets were found to be damaged.
fn compare(name: &str, data: &[u8], round: u64) -> usize {
    let control = Control::default();
    let Ok(mut demuxer) = containers::open(data.to_vec(), &control) else {
        return 0;
    };
    let Some(track) = demuxer.tracks().first().cloned() else {
        return 0;
    };
    let open = |track: &Track| codecs::open(track, &control);
    let (Ok(mut decoder), Ok(mut verifier)) = (open(&track), open(&track)) else {
        return 0;
    };
    let mut random = Random(round + 1);
    let (mut sound, mut nothing) = (AudioBuffer::default(), AudioBuffer::default());
    let mut damaged = 0;
    let mut number = 0;
    while let Ok(Some(mut packet)) = demuxer.next_packet() {
        if packet.track != track.id {
            continue;
        }
        if let Some(track) = &packet.new_track {
            (decoder, verifier) = (open(track).unwrap(), open(track).unwrap());
        }
        number += 1;
        // The first round has healthy packets only.
        if round > 0 && !packet.data.is_empty() && random.below(DAMAGED) == 0 {
            let mut data = packet.data.to_vec();
            let place = random.below(data.len());
            data[place] ^= 1 << random.below(8);
            if random.below(4) == 0 {
                data.truncate(random.below(data.len()) + 1);
            }
            packet.data = Cow::Owned(data);
        }
        let [expected, found] = [
            decoder.decode(&packet, &mut sound),
            verifier.verify(&packet, &mut nothing),
        ]
        .map(|result| result.map_err(|error| error.to_string()));
        assert_eq!(found, expected, "{name}, round {round}, packet {number}");
        if expected.is_ok() {
            assert_eq!(
                (nothing.len(), nothing.spec()),
                (sound.len(), sound.spec()),
                "{name}, round {round}, packet {number}"
            );
        } else {
            damaged += 1;
        }
    }
    damaged
}
