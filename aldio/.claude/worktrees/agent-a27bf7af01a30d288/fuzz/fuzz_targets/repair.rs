//! What the repair writes has to be without damage, and with silence in the place of damage it sounds as the damaged file does.
#![no_main]

use std::io::Cursor;

use aldio::{
    ReaderOptions,
    check::Report,
    containers::ContainerFormat,
    decode,
    media::{AdpcmKind, Codec, Track},
    repair::{ChangeKind, DamagedSound, Outcome, RepairOptions, repair},
};
use libfuzzer_sys::fuzz_target;

const LOSSY: [Codec; 13] = [
    Codec::Mp1,
    Codec::Mp2,
    Codec::Mp3,
    Codec::Aac,
    Codec::Ac3,
    Codec::Eac3,
    Codec::Vorbis,
    Codec::Opus,
    Codec::Sbc,
    Codec::Nellymoser,
    Codec::Musepack7,
    Codec::Musepack8,
    Codec::Adpcm(AdpcmKind::Adx),
];

fuzz_target!(|data: &[u8]| {
    // The length chooses the options, so that every file is a seed as it is.
    let trim = data.len() / 3 % 4;
    let options = RepairOptions {
        control: aldio_fuzz::control(),
        damaged_sound: [DamagedSound::Silence, DamagedSound::Remove, DamagedSound::Keep][data.len() % 3],
        trim_start: trim & 1 != 0,
        trim_end: trim & 2 != 0,
        reference: None,
    };
    let mut repaired = Cursor::new(Vec::new());
    let report = repair(data, &mut repaired, &options).expect("nothing cancels it");
    if options.damaged_sound == DamagedSound::Keep {
        return;
    }
    let is_same_sound = options.damaged_sound == DamagedSound::Silence && trim == 0;
    // The free format tells the length of its frames only by several of them, so without some of them, or in a tiny file, another format may be recognized.
    let is_tiny = data.len() < 1 << 13;
    let is_mpeg = |report: &Report| match report.format {
        Some(ContainerFormat::Mpeg) => true,
        Some(ContainerFormat::Wav | ContainerFormat::Wave64) => {
            let mut codecs = report.tracks.iter().map(|track| track.codec);
            codecs.any(|codec| matches!(codec, Codec::Mp1 | Codec::Mp2 | Codec::Mp3))
        }
        _ => false,
    };
    let may_change = (is_tiny || !is_same_sound) && report.after.as_ref().is_some_and(is_mpeg);
    // What is searched for whole frames, because its format is not known or its headers are lost, may give some that are none.
    let is_search = report.before.format.is_none();
    // A wrong table of MP4 may leave too little room for silence.
    let is_kept = report
        .changes
        .listed()
        .iter()
        .any(|change| change.kind == ChangeKind::Kept);
    assert!(
        may_change || is_kept || is_search || report.outcome != Outcome::Improved,
        "{report:?}"
    );
    // More silence than the limit allows is left out, together with damaged frames next to it.
    let is_shorter = report
        .changes
        .listed()
        .iter()
        .any(|change| change.kind == ChangeKind::Removed);
    // Behind wrong tables a repair finds more than the reader does, and where a wrong byte is put right as well.
    let has_more = report
        .changes
        .listed()
        .iter()
        .any(|change| matches!(change.kind, ChangeKind::TablesRewritten | ChangeKind::ByteCorrected));
    if report.outcome != Outcome::Repaired || !is_same_sound || is_shorter || has_more || report.before.format.is_none()
    {
        return;
    }
    // The description of MPEG audio tells how much is missing, which the reader only guesses; and the reader skips pages of Ogg whose positions go back, while the repair takes them for sound that was put in.
    let has_change = |kind| report.changes.listed().iter().any(|change| change.kind == kind);
    let has_other_length = is_mpeg(&report.before) && has_change(ChangeKind::DescriptionRewritten)
        || report.before.format == Some(ContainerFormat::Ogg) && has_change(ChangeKind::ForeignBytesRemoved);
    if has_other_length {
        return;
    }
    let options = ReaderOptions {
        control: options.control,
        ..ReaderOptions::default()
    };
    if let (Ok(old), Ok(new)) = (
        decode::<i32>(data, &options),
        decode::<i32>(repaired.get_ref().as_slice(), &options),
    ) {
        assert_eq!(
            old.samples.len(),
            new.samples.len(),
            "the repaired file has another length"
        );
        // Lossy sound fades into the silence instead of being cut.
        let is_lossy = report.before.tracks.iter().any(|track| LOSSY.contains(&track.codec));
        // A block of QuickTime goes on from the last one when its header, which hides the lower bits, allows it.
        const HIDDEN: u32 = 0x7f;
        let is_quicktime = |track: &Track| track.codec == Codec::Adpcm(AdpcmKind::QuickTime);
        let tolerance = if report.before.tracks.iter().any(is_quicktime) {
            HIDDEN << 16
        } else {
            0
        };
        // The reader makes a whole packet of WavPack silent, a repair keeps its good start.
        let keeps_starts = report.before.format == Some(ContainerFormat::WavPack);
        let is_near = |(old, new): (&i32, &i32)| old.abs_diff(*new) <= tolerance || keeps_starts && *old == 0;
        assert!(
            is_lossy || old.samples.iter().zip(&new.samples).all(is_near),
            "the repaired file sounds different"
        );
    }
});
