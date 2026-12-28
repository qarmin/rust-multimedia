use std::{
    fs,
    path::{Path, PathBuf},
};

use serde_json::Value;

/// Directories whose samples have to match ffmpeg bit for bit.
pub(crate) const LOSSLESS: [&str; 10] = [
    "wav", "aiff", "flac", "oggflac", "m4a", "caf", "adpcm", "matroska", "wavpack", "ape",
];

/// Directories whose samples nearly sound as with ffmpeg.
pub(crate) const LOSSY: [&str; 14] = [
    "mpeg",
    "aac",
    "ac3",
    "mp4",
    "vorbis",
    "adpcm_ima",
    "flv_lossy",
    "mpegts",
    NELLYMOSER,
    "sbc",
    "wav_frames",
    "webm",
    MUSEPACK,
    OPUS,
];

/// Its sound can only be compared in the low tones.
pub(crate) const OPUS: &str = "opus";

pub(crate) const MUSEPACK: &str = "musepack";

/// Noise takes the place of the bands of a frame that are only heard as such, and every decoder makes another one: what ffmpeg plays is the sound without it.
pub(crate) const MUSEPACK_NOISE: &str = "musepack_noise";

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
