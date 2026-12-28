use aldio::{
    ProblemKind,
    check::{CheckOptions, Depth, Report, Verdict, check},
};

use crate::samples::{LOSSLESS, LOSSY, Sample, samples};

fn checked(file: &[u8]) -> Report {
    check(file, &CheckOptions::default()).unwrap()
}

fn sample(directory: &str, name: &str) -> Sample {
    let found = samples(directory).into_iter().find(|sample| sample.name == name);
    found.unwrap_or_else(|| panic!("no sample {name}"))
}

#[test]
fn the_verdict_follows_the_corpus() {
    for sample in LOSSLESS.into_iter().chain(LOSSY).flat_map(samples) {
        let report = checked(&sample.data);
        let problems = sample.number("problems");
        let expected = if problems == 0 {
            Verdict::Intact
        } else {
            Verdict::Damaged
        };
        assert_eq!(report.verdict, expected, "{}: {report:?}", sample.name);
        assert_eq!(report.problems.count(), problems, "{}", sample.name);
        assert!(report.unsupported.is_empty(), "{}", sample.name);
    }
}

#[test]
fn a_missing_codec_is_no_damage() {
    for sample in samples("unsupported") {
        let report = checked(&sample.data);
        assert_eq!(report.verdict, Verdict::Unsupported, "{}", sample.name);
        assert_eq!(report.unsupported.len(), 1);
    }
    assert_eq!(checked(b"some text that is no sound").verdict, Verdict::Unsupported);
}

#[test]
fn files_without_content_are_damaged() {
    for file in [&[][..], &[0; 100], &[0; 10_000]] {
        let report = checked(file);
        assert_eq!((report.verdict, report.format), (Verdict::Damaged, None));
    }
}

#[test]
fn every_single_wrong_bit_of_a_flac_frame_is_found() {
    let intact = sample("flac", "s16_silent_and_coarse.flac").data;
    let first_frame = 4 + 4 + 34 + 4 + 14;
    assert_eq!(intact[first_frame..first_frame + 2], [0xff, 0xf8]);
    for position in first_frame..intact.len() {
        let mut file = intact.clone();
        file[position] ^= 1 << (position % 8);
        assert_eq!(checked(&file).verdict, Verdict::Damaged, "byte {position}");
    }
}

#[test]
fn a_wrong_md5_is_found() {
    const MD5: usize = 26;
    let mut file = sample("flac", "s16_stereo.flac").data;
    file[MD5] ^= 1;
    let report = checked(&file);
    assert_eq!(report.verdict, Verdict::Damaged);
    assert_eq!(report.problems.listed()[0].kind, ProblemKind::Sound);
    let options = CheckOptions {
        depth: Depth::Structure,
        ..CheckOptions::default()
    };
    assert_eq!(check(file.as_slice(), &options).unwrap().verdict, Verdict::Intact);
}

#[test]
fn a_damaged_tag_leaves_the_file_intact() {
    let mut file = sample("flac", "s16_stereo.flac").data;
    const COMMENT: usize = 4 + 4 + 34 + 4;
    file[COMMENT] = 0xff;
    let report = checked(&file);
    assert_eq!(report.verdict, Verdict::Intact);
    assert_eq!(report.problems.listed()[0].kind, ProblemKind::Tag);
}

#[test]
fn an_early_stop_finds_one_problem() {
    let mut file = sample("flac", "s16_mid_side.flac").data;
    let len = file.len();
    file.iter_mut()
        .skip(200)
        .step_by(len / 20)
        .for_each(|byte| *byte ^= 0xff);
    let options = CheckOptions {
        stop_early: true,
        ..CheckOptions::default()
    };
    assert_eq!(check(file.as_slice(), &options).unwrap().problems.count(), 1);
    assert!(checked(&file).problems.count() > 3);
}
