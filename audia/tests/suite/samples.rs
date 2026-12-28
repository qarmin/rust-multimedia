use std::{
    fs,
    path::{Path, PathBuf},
};

use serde_json::Value;

/// Directories whose samples have to match ffmpeg bit for bit.
pub(crate) const LOSSLESS: [&str; 18] = [
    "wav",
    "aiff",
    "au",
    "flac",
    "oggflac",
    "m4a",
    "caf",
    "adpcm",
    "gsm",
    "matroska",
    "wavpack",
    "ape",
    "truehd",
    AVI,
    FLV_NEW,
    MPEG_PS_PCM,
    MPEG_PS_MUSIC,
    MPEG_TS_PCM,
];

/// Directories whose samples nearly sound as with ffmpeg.
pub(crate) const LOSSY: [&str; 23] = [
    "mpeg",
    "aac",
    "ac3",
    AC3_SWAPPED,
    "mp4",
    "vorbis",
    "adpcm_ima",
    "flv_lossy",
    "mpegts",
    MPEG_TS_LATM,
    MPEG_PS,
    AVI_LOSSY,
    FLV_NEW_LOSSY,
    NELLYMOSER,
    "sbc",
    "wav_frames",
    "wav_aac",
    "wav_latm",
    "wav_packed",
    "webm",
    MUSEPACK,
    OPUS,
    SPEEX,
];

/// The file in `matroska` whose program never wrote the length, although all sound is there.
pub(crate) const UNFINISHED: &str = "flac_live.mka";

/// Its sound can only be compared in the low tones.
pub(crate) const OPUS: &str = "opus";

/// Nothing writes these.
pub(crate) const AVI: &str = "avi";
pub(crate) const AVI_LOSSY: &str = "avi_lossy";
/// With a list of tags, which the others do not have.
pub(crate) const AVI_TAGS: &str = "avi_tags";
/// Codecs that only the newer form of FLV has.
pub(crate) const FLV_NEW: &str = "flv_new";
pub(crate) const FLV_NEW_LOSSY: &str = "flv_new_lossy";
pub(crate) const FLV_NEW_OPUS: &str = "flv_new_opus";
/// Words of 16 bits with the other order of bytes.
pub(crate) const AC3_SWAPPED: &str = "ac3_swapped";
pub(crate) const MP4_OPUS: &str = "mp4_opus";
/// MPEG audio in MP4 and CAF.
pub(crate) const MPEG_BOXES: &str = "mpeg_boxes";
pub(crate) const MPEG_TS_LATM: &str = "mpegts_latm";
/// ffmpeg does not leave out what is not to be played, so `samples` and the sound to compare with are too long.
pub(crate) const MPEG_TS_OPUS: &str = "mpegts_opus";
pub(crate) const MPEG_TS_PCM: &str = "mpegts_pcm";
pub(crate) const MPEG_PS: &str = "mpegps";
pub(crate) const MPEG_PS_PCM: &str = "mpegps_pcm";
/// Like discs of DVD-Audio.
pub(crate) const MPEG_PS_MUSIC: &str = "mpegps_music";

pub(crate) const MUSEPACK: &str = "musepack";

/// Noise takes the place of the bands of a frame that are only heard as such, and every decoder makes another one: what ffmpeg plays is the sound without it.
pub(crate) const MUSEPACK_NOISE: &str = "musepack_noise";

/// Its filters never forget completely, and its noise depends on all frames before.
pub(crate) const SPEEX: &str = "speex";

/// Lines of its spectrum without a value have a random sign, and every decoder chooses another one.
pub(crate) const NELLYMOSER: &str = "nellymoser";

/// End of the name of a file with the sound that ffmpeg decodes from a lossy sample.
const EXPECTED_SOUND: &str = ".expected.flac";

pub(crate) struct Sample {
    pub(crate) name: String,
    pub(crate) path: PathBuf,
    pub(crate) data: Vec<u8>,
    pub(crate) expected: Value,
}

impl Sample {
    pub(crate) fn number(&self, key: &str) -> u64 {
        self.expected[key]
            .as_u64()
            .unwrap_or_else(|| panic!("{}: no {key}", self.name))
    }

    pub(crate) fn text(&self, key: &str) -> &str {
        self.expected[key]
            .as_str()
            .unwrap_or_else(|| panic!("{}: no {key}", self.name))
    }

    /// What ffmpeg decodes from a lossy sample.
    pub(crate) fn expected_sound(&self) -> Vec<u8> {
        fs::read(self.path.with_file_name(format!("{}{EXPECTED_SOUND}", self.name))).unwrap()
    }
}

/// Samples of one directory of the corpus, written by `scripts/make_samples.py`.
pub(crate) fn samples(directory: &str) -> Vec<Sample> {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/corpus")
        .join(directory);
    let mut paths: Vec<_> = fs::read_dir(&directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.retain(|path| {
        let name = path.to_string_lossy();
        !name.ends_with(".json") && !name.ends_with(EXPECTED_SOUND)
    });
    paths.sort();
    assert!(!paths.is_empty(), "no samples in {directory:?}");
    paths
        .into_iter()
        .map(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let expected = fs::read(path.with_file_name(format!("{name}.json"))).unwrap();
            Sample {
                data: fs::read(&path).unwrap(),
                expected: serde_json::from_slice(&expected).unwrap(),
                name,
                path,
            }
        })
        .collect()
}

pub(crate) fn sample(directory: &str, name: &str) -> Sample {
    let found = samples(directory).into_iter().find(|sample| sample.name == name);
    found.unwrap_or_else(|| panic!("no sample {name}"))
}
