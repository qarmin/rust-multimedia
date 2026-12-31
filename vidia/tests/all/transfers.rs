//! Files that a transfer changed in a way that can be taken back.
#![cfg(all(feature = "repair", feature = "containers", feature = "codecs", feature = "sound"))]

use vidia::repair::{Method, Outcome, RepairOptions, Repaired, repair};

use crate::repair::read;

const SAMPLES: [&str; 6] = [
    "mp4/audio_faststart.mp4",
    "mp4/fragmented.mp4",
    "mpegts/hevc.ts",
    "avi/audio_mp3.avi",
    "mkv/audio_aac_5_1.mkv",
    "mpegps/mpeg2.vob",
];

fn in_chunks(data: &[u8]) -> Vec<u8> {
    const SIZE: usize = 5000;
    let chunks = data
        .chunks(SIZE)
        .map(|part| [format!("{:x}\r\n", part.len()).as_bytes(), part, b"\r\n"].concat());
    let mut changed = chunks.collect::<Vec<_>>().concat();
    changed.extend_from_slice(b"0\r\n\r\n");
    changed
}

fn as_text(data: &[u8]) -> Vec<u8> {
    let lines: Vec<_> = data.split(|&byte| byte == b'\n').collect();
    lines.join(&b"\r\n"[..])
}

fn repaired(data: &[u8]) -> Repaired<'_> {
    match repair(data, &RepairOptions::default()).unwrap() {
        Outcome::Repaired(result) => *result,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_changed_file_becomes_the_original() {
    for name in SAMPLES {
        let data = read(name);
        let answer = [
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec(),
            in_chunks(&data),
        ]
        .concat();
        for changed in [in_chunks(&data), answer, as_text(&data)] {
            let result = repaired(&changed);
            assert_eq!(result.method, Method::TransferUndone, "{name}");
            assert!(result.output.to_bytes() == data, "{name}");
            assert!(result.frames_kept > 0 && result.verified, "{name}");
        }
    }
}

#[test]
fn the_rest_of_a_cut_answer_is_repaired_like_that_of_the_original() {
    for name in SAMPLES {
        let data = read(name);
        let half = &data[..data.len() / 2];
        let changed = in_chunks(half);
        let Outcome::Repaired(wanted) = repair(half, &RepairOptions::default()).unwrap() else {
            continue;
        };
        assert!(
            repaired(&changed).output.to_bytes() == wanted.output.to_bytes(),
            "{name}"
        );
    }
}
