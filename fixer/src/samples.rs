//! Healthy files of many formats for `mmfix all`, made with ffmpeg from generated picture and sound. ffmpeg is only used here, to make
//! the inputs; every repair and every measurement is done by audia, imagia and vidia. An encoder that this ffmpeg lacks skips its sample.

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use log::{info, warn};

use crate::kind::Kind;

const SECONDS: u32 = 10;

pub struct Sample {
    pub name: &'static str,
    pub kind: Kind,
    pub extension: &'static str,
    /// Arguments of ffmpeg between the inputs and the output.
    pub args: Vec<&'static str>,
}

const H264: &[&str] = &[
    "-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p", "-b:v", "2M", "-g", "50",
];
const AAC: &[&str] = &["-c:a", "aac", "-b:a", "128k"];

pub fn samples() -> Vec<Sample> {
    vec![
        Sample {
            name: "mp4_h264",
            kind: Kind::Video,
            extension: "mp4",
            args: [H264, AAC].concat(),
        },
        Sample {
            name: "mp4_faststart",
            kind: Kind::Video,
            extension: "mp4",
            args: [H264, AAC, &["-movflags", "+faststart"][..]].concat(),
        },
        Sample {
            name: "mp4_fragmented",
            kind: Kind::Video,
            extension: "mp4",
            args: [
                H264,
                AAC,
                &["-movflags", "+frag_keyframe+empty_moov+default_base_moof"][..],
            ]
            .concat(),
        },
        Sample {
            name: "mp4_hevc",
            kind: Kind::Video,
            extension: "mp4",
            args: [
                &[
                    "-c:v",
                    "libx265",
                    "-preset",
                    "ultrafast",
                    "-pix_fmt",
                    "yuv420p",
                    "-b:v",
                    "2M",
                    "-x265-params",
                    "log-level=error:keyint=50",
                    "-tag:v",
                    "hvc1",
                ],
                AAC,
            ]
            .concat(),
        },
        Sample {
            name: "mov_h264",
            kind: Kind::Video,
            extension: "mov",
            args: [H264, AAC].concat(),
        },
        Sample {
            name: "mkv_h264",
            kind: Kind::Video,
            extension: "mkv",
            args: [H264, AAC].concat(),
        },
        Sample {
            name: "webm_vp9",
            kind: Kind::Video,
            extension: "webm",
            args: vec![
                "-c:v",
                "libvpx-vp9",
                "-deadline",
                "realtime",
                "-cpu-used",
                "8",
                "-pix_fmt",
                "yuv420p",
                "-b:v",
                "2M",
                "-g",
                "50",
                "-c:a",
                "libopus",
            ],
        },
        Sample {
            name: "avi_mpeg4",
            kind: Kind::Video,
            extension: "avi",
            args: vec![
                "-c:v",
                "mpeg4",
                "-pix_fmt",
                "yuv420p",
                "-b:v",
                "2M",
                "-g",
                "50",
                "-bf",
                "1",
                "-c:a",
                "libmp3lame",
            ],
        },
        Sample {
            name: "flv_h264",
            kind: Kind::Video,
            extension: "flv",
            args: [H264, AAC].concat(),
        },
        Sample {
            name: "ts_h264",
            kind: Kind::Video,
            extension: "ts",
            args: [H264, AAC].concat(),
        },
        Sample {
            name: "mpg_mpeg2",
            kind: Kind::Video,
            extension: "mpg",
            args: vec![
                "-c:v",
                "mpeg2video",
                "-pix_fmt",
                "yuv420p",
                "-b:v",
                "3M",
                "-g",
                "15",
                "-bf",
                "2",
                "-c:a",
                "mp2",
            ],
        },
        Sample {
            name: "ogv_theora",
            kind: Kind::Video,
            extension: "ogv",
            args: vec![
                "-c:v",
                "libtheora",
                "-pix_fmt",
                "yuv420p",
                "-b:v",
                "2M",
                "-c:a",
                "libvorbis",
            ],
        },
        Sample {
            name: "flac",
            kind: Kind::Audio,
            extension: "flac",
            args: vec![],
        },
        Sample {
            name: "wav",
            kind: Kind::Audio,
            extension: "wav",
            args: vec!["-c:a", "pcm_s16le"],
        },
        Sample {
            name: "aiff",
            kind: Kind::Audio,
            extension: "aiff",
            args: vec!["-c:a", "pcm_s16be"],
        },
        Sample {
            name: "mp3",
            kind: Kind::Audio,
            extension: "mp3",
            args: vec!["-c:a", "libmp3lame", "-b:a", "192k"],
        },
        Sample {
            name: "ogg_vorbis",
            kind: Kind::Audio,
            extension: "ogg",
            args: vec!["-c:a", "libvorbis"],
        },
        Sample {
            name: "opus",
            kind: Kind::Audio,
            extension: "opus",
            args: vec!["-c:a", "libopus"],
        },
        Sample {
            name: "m4a_aac",
            kind: Kind::Audio,
            extension: "m4a",
            args: AAC.to_vec(),
        },
        Sample {
            name: "png",
            kind: Kind::Image,
            extension: "png",
            args: vec![],
        },
        Sample {
            name: "jpg",
            kind: Kind::Image,
            extension: "jpg",
            args: vec!["-q:v", "3"],
        },
        Sample {
            name: "gif",
            kind: Kind::Image,
            extension: "gif",
            args: vec![],
        },
        Sample {
            name: "webp",
            kind: Kind::Image,
            extension: "webp",
            args: vec![],
        },
        Sample {
            name: "bmp",
            kind: Kind::Image,
            extension: "bmp",
            args: vec![],
        },
        Sample {
            name: "tiff",
            kind: Kind::Image,
            extension: "tiff",
            args: vec![],
        },
        Sample {
            name: "qoi",
            kind: Kind::Image,
            extension: "qoi",
            args: vec![],
        },
    ]
}

fn inputs(kind: Kind) -> Vec<String> {
    let video = format!("testsrc2=s=640x360:r=25:d={SECONDS},noise=alls=12:allf=t");
    let sound = format!(
        "aevalsrc='0.3*sin(2*PI*t*(300+200*sin(t)))+0.05*random(0)|0.3*sin(2*PI*t*(500+90*sin(3*t)))':s=48000:d={SECONDS}"
    );
    let image = "testsrc2=s=800x600,noise=alls=20:allf=t".to_owned();
    let lavfi = |source: String| ["-f".to_owned(), "lavfi".to_owned(), "-i".to_owned(), source];
    match kind {
        Kind::Video => [lavfi(video), lavfi(sound)].concat(),
        Kind::Audio => lavfi(sound).to_vec(),
        Kind::Image => [lavfi(image).to_vec(), vec!["-frames:v".to_owned(), "1".to_owned()]].concat(),
    }
}

/// Makes the sample unless it is already there; `None` when ffmpeg cannot.
pub fn make(sample: &Sample, directory: &Path) -> Option<PathBuf> {
    let path = directory.join(format!("{}.{}", sample.name, sample.extension));
    if path.metadata().is_ok_and(|meta| meta.len() > 0) {
        return Some(path);
    }
    let output = Command::new("ffmpeg")
        .args(["-v", "error", "-y"])
        .args(inputs(sample.kind))
        .args(&sample.args)
        .arg(&path)
        .stdin(Stdio::null())
        .output();
    match output {
        Ok(output) if output.status.success() && path.is_file() => {
            info!("sample {} made", path.display());
            Some(path)
        }
        Ok(output) => {
            warn!(
                "sample {} skipped, ffmpeg says: {}",
                sample.name,
                String::from_utf8_lossy(&output.stderr).trim()
            );
            let _partial = std::fs::remove_file(&path);
            None
        }
        Err(error) => {
            warn!("sample {} skipped, cannot run ffmpeg: {error}", sample.name);
            None
        }
    }
}
