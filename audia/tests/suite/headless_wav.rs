//! WAV files whose header is lost, so that only the samples tell how they are stored.

use std::{f64::consts::TAU, io::Cursor, slice};

use audia::{
    Control, Limits,
    check::{CheckOptions, Verdict, check},
    containers::ContainerFormat,
    repair::{ChangeKind, Outcome, Reference, Repair, RepairOptions, repair},
};

const HEADER_BYTES: usize = 44;
const FRAMES: usize = 24_000;
const TAG_PCM: u16 = 1;
const TAG_FLOAT: u16 = 3;
const TAG_MULAW: u16 = 7;
/// Tags, bytes of a sample and numbers of channels.
const FORMS: [(u16, u16, u16); 12] = [
    (TAG_PCM, 1, 1),
    (TAG_PCM, 1, 2),
    (TAG_PCM, 2, 1),
    (TAG_PCM, 2, 2),
    (TAG_PCM, 2, 6),
    (TAG_PCM, 3, 1),
    (TAG_PCM, 3, 2),
    (TAG_PCM, 4, 2),
    (TAG_FLOAT, 4, 1),
    (TAG_FLOAT, 4, 2),
    (TAG_FLOAT, 8, 1),
    (TAG_MULAW, 1, 1),
];

/// Numbers without a pattern.
fn noise(seed: u32) -> impl Iterator<Item = u32> {
    std::iter::successors(Some(seed), |&last| {
        let mut next = last;
        next ^= next << 13;
        next ^= next >> 17;
        next ^= next << 5;
        Some(next)
    })
}

/// Tones that rise, others in each channel, with some noise that also differs.
fn samples(tag: u16, bytes: u16, channels: u16) -> Vec<u8> {
    let mut noise = noise(0x9e37_79b9);
    let mut out = Vec::new();
    for frame in 0..FRAMES {
        let time = frame as f64 / 44_100.0;
        for channel in 0..channels {
            let pitch = 150.0 + 390.0 * f64::from(channel);
            let hiss = f64::from(noise.next().unwrap()) / f64::from(u32::MAX) - 0.5;
            let level = 0.4 / f64::from(channel + 1) * ((pitch + 200.0 * time) * time * TAU).sin()
                + 0.01 / f64::from(channel + 1).powi(2) * hiss;
            match (tag, bytes) {
                (TAG_MULAW, _) => {
                    // Logarithmic steps, which is what the codes are, near enough.
                    let steps = (level.abs() * 255.0).ln_1p() / 256_f64.ln() * 127.0;
                    let sign = if level < 0.0 { 0 } else { 0x80 };
                    out.push(sign | (0x7f - steps as u8));
                }
                (TAG_FLOAT, 4) => out.extend((level as f32).to_le_bytes()),
                (TAG_FLOAT, _) => out.extend(level.to_le_bytes()),
                (_, 1) => out.push((level * 127.0 + 128.0) as u8),
                (_, bytes) => {
                    let whole = (level * f64::from(i32::MAX)) as i32;
                    out.extend(&whole.to_le_bytes()[4 - usize::from(bytes)..]);
                }
            }
        }
    }
    out
}

fn description(tag: u16, bytes: u16, channels: u16, rate: u32) -> Vec<u8> {
    let frame = bytes * channels;
    let mut out = Vec::new();
    out.extend(tag.to_le_bytes());
    out.extend(channels.to_le_bytes());
    out.extend(rate.to_le_bytes());
    out.extend((rate * u32::from(frame)).to_le_bytes());
    out.extend(frame.to_le_bytes());
    out.extend((bytes * 8).to_le_bytes());
    out
}

fn chunk(id: [u8; 4], body: &[u8]) -> Vec<u8> {
    [
        &id[..],
        &(body.len() as u32).to_le_bytes(),
        body,
        &[0][..body.len() % 2],
    ]
    .concat()
}

fn wav(chunks: &[Vec<u8>]) -> Vec<u8> {
    chunk(*b"RIFF", &[b"WAVE", &chunks.concat()[..]].concat())
}

fn file_of((tag, bytes, channels): (u16, u16, u16), rate: u32) -> Vec<u8> {
    wav(&[
        chunk(*b"fmt ", &description(tag, bytes, channels, rate)),
        chunk(*b"data", &samples(tag, bytes, channels)),
    ])
}

fn repaired_with(data: &[u8], options: &RepairOptions) -> (Vec<u8>, Repair) {
    let mut out = Cursor::new(Vec::new());
    let report = repair(data, &mut out, options).unwrap();
    let out = out.into_inner();
    if report.outcome.is_written() {
        assert_eq!(
            check(out.as_slice(), &CheckOptions::default()).unwrap().verdict,
            Verdict::Intact
        );
    }
    (out, report)
}

fn called_wav() -> RepairOptions {
    RepairOptions {
        expected_format: Some(ContainerFormat::Wav),
        ..RepairOptions::default()
    }
}

fn kinds(report: &Repair) -> Vec<ChangeKind> {
    report.changes.listed().iter().map(|change| change.kind).collect()
}

/// Tag, bytes of a frame and channels, whatever the rate is.
fn form_of(file: &[u8]) -> (&[u8], &[u8], &[u8]) {
    (&file[20..22], &file[32..34], &file[22..24])
}

fn sound_of(file: &[u8]) -> &[u8] {
    let bytes = u32::from_le_bytes(file[HEADER_BYTES - 4..HEADER_BYTES].try_into().unwrap());
    &file[HEADER_BYTES..][..bytes as usize]
}

#[test]
fn a_file_without_its_start_is_described_by_its_samples() {
    // Neither a whole sample nor a whole frame of any form.
    const CUT: usize = HEADER_BYTES + 1009;
    for form in FORMS {
        let file = file_of(form, 44_100);
        let (new, report) = repaired_with(&file[CUT..], &called_wav());
        assert_eq!(report.outcome, Outcome::Improved, "{form:?} {report:?}");
        assert_eq!(kinds(&report), [ChangeKind::DescriptionGuessed], "{form:?}");
        assert_eq!(form_of(&new), form_of(&file), "{form:?}");
        let frame = usize::from(form.1 * form.2);
        let sound = sound_of(&new);
        assert!(
            file.ends_with(sound) && file.len() - CUT - sound.len() < frame,
            "{form:?}"
        );
    }
}

#[test]
fn an_overwritten_header_leaves_the_sound_at_its_time() {
    const NOISE: usize = 4096;
    for form in FORMS {
        let mut file = file_of(form, 44_100);
        let healthy = file.clone();
        for (byte, noise) in file.iter_mut().zip(noise(77)).take(NOISE) {
            *byte = noise as u8;
        }
        let (new, report) = repaired_with(&file, &called_wav());
        assert_eq!(
            kinds(&report),
            [ChangeKind::DescriptionGuessed, ChangeKind::Silenced],
            "{form:?}"
        );
        assert_eq!(
            (new.len(), form_of(&new)),
            (healthy.len(), form_of(&healthy)),
            "{form:?}"
        );
        // The first block with sound may only be known by its next ones.
        assert_eq!(new[NOISE + 1024..], healthy[NOISE + 1024..], "{form:?}");

        file[..NOISE].fill(0);
        let (new, _) = repaired_with(&file, &called_wav());
        assert_eq!(
            (new.len(), form_of(&new)),
            (healthy.len(), form_of(&healthy)),
            "{form:?}"
        );
        assert_eq!(new[HEADER_BYTES..], file[HEADER_BYTES..], "{form:?}");
    }
}

#[test]
fn what_is_left_of_the_header_is_believed() {
    let healthy = file_of((TAG_PCM, 2, 1), 22_050);
    let mut file = healthy.clone();
    // Up to the sample rate, which stands there twice.
    file[..28].fill(0x5a);
    let (new, report) = repaired_with(&file, &called_wav());
    assert_eq!(
        (report.outcome.clone(), kinds(&report)),
        (Outcome::Repaired, vec![ChangeKind::DescriptionRewritten])
    );
    assert_eq!(new, healthy);
    file[28..32].fill(0x5a);
    let (new, report) = repaired_with(&file, &called_wav());
    assert_eq!(
        (report.outcome.clone(), kinds(&report)),
        (Outcome::Improved, vec![ChangeKind::DescriptionGuessed])
    );
    assert_eq!((form_of(&new), &new[36..]), (form_of(&healthy), &healthy[36..]));
}

#[test]
fn a_whole_description_behind_the_damage_makes_the_file_exact() {
    let form = (TAG_PCM, 3, 2);
    let list = chunk(*b"LIST", &[&b"INFO"[..], &chunk(*b"INAM", b"a name\0")].concat());
    let chunks = [
        chunk(*b"fmt ", &description(form.0, form.1, form.2, 96_000)),
        chunk(*b"data", &samples(form.0, form.1, form.2)),
        list,
    ];
    let padding = chunk(*b"JUNK", &[0; 100]);
    let mut file = wav(&[slice::from_ref(&padding), &chunks].concat());
    file[..60].fill(0xa5);
    let (new, report) = repaired_with(&file, &called_wav());
    assert_eq!(
        (report.outcome.clone(), kinds(&report)),
        (Outcome::Repaired, vec![ChangeKind::DescriptionRewritten])
    );
    assert_eq!(new, wav(&chunks));
}

#[test]
fn chunks_behind_the_sound_stay_behind_it() {
    let form = (TAG_PCM, 2, 2);
    let tail = [
        chunk(*b"cue ", &[0; 28]),
        chunk(*b"LIST", b"adtllabl\x04\0\0\0\x01\0\0\0"),
    ]
    .concat();
    let file = wav(&[
        chunk(*b"fmt ", &description(form.0, form.1, form.2, 44_100)),
        chunk(*b"data", &samples(form.0, form.1, form.2)),
        tail.clone(),
    ]);
    let (new, _) = repaired_with(&file[1001..], &called_wav());
    let sound = sound_of(&new);
    assert_eq!(new[HEADER_BYTES + sound.len()..], tail);
    assert!(samples(form.0, form.1, form.2).ends_with(sound));
}

#[test]
fn a_reference_tells_what_the_samples_do_not() {
    let form = (TAG_PCM, 3, 2);
    let file = file_of(form, 96_000);
    let reference = wav(&[
        chunk(*b"fmt ", &description(form.0, form.1, form.2, 96_000)),
        chunk(*b"data", &[0; 12]),
    ]);
    let options = RepairOptions {
        references: vec![Reference::read(reference.as_slice(), &Control::default()).unwrap()],
        ..called_wav()
    };
    let (new, report) = repaired_with(&file[1001..], &options);
    assert_eq!(
        (report.outcome.clone(), kinds(&report)),
        (Outcome::Repaired, vec![ChangeKind::DescriptionRewritten])
    );
    assert_eq!(new[8..40], file[8..40]);
}

#[test]
fn what_is_no_sound_stays_what_it_is() {
    let noise: Vec<u8> = noise(1).map(|value| value as u8).take(100_000).collect();
    let text = b"The quick brown fox jumps over the lazy dog, and nobody hears it. ".repeat(1000);
    let picture = [b"\x89PNG\r\n\x1a\n".as_slice(), &samples(TAG_PCM, 2, 2)].concat();
    for data in [&noise, &text, &picture, &vec![0; 100_000]] {
        let (_, report) = repaired_with(data, &called_wav());
        assert!(!report.outcome.is_written(), "{:?} {report:?}", &data[..8]);
    }
    // Nothing says that it was a WAV file.
    let sound = &file_of((TAG_PCM, 2, 2), 44_100)[1001..];
    let (_, report) = repaired_with(sound, &RepairOptions::default());
    assert!(matches!(report.outcome, Outcome::Unsupported(_)), "{report:?}");
}

#[test]
fn damaged_headers_do_no_harm() {
    let limits = Limits::default();
    let mut noise = noise(5);
    for form in FORMS {
        let file = file_of(form, 44_100);
        for _ in 0..20 {
            let mut file = file[..file.len().min(20_000)].to_vec();
            for _ in 0..6 {
                let place = noise.next().unwrap() as usize % 64;
                file[place] = noise.next().unwrap() as u8;
            }
            file.drain(..noise.next().unwrap() as usize % 8);
            let options = RepairOptions {
                control: Control {
                    limits,
                    ..Control::default()
                },
                ..called_wav()
            };
            let mut out = Cursor::new(Vec::new());
            repair(file.as_slice(), &mut out, &options).unwrap();
            assert!(out.get_ref().len() < file.len() + 100);
        }
    }
}
