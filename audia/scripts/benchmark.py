"""Makes one long file of every codec with ffmpeg and measures how fast audia, Symphonia and ffmpeg decode it.

The files are made once in `tmp/bench/files/`; the table goes to `docs/results/SPEED.md`.
"""

import os
import platform
import subprocess
from pathlib import Path

import musepack
from programs import ROOT

FILES = ROOT / "tmp" / "bench" / "files"
RESULTS = ROOT / "docs" / "results" / "SPEED.md"
BENCH = ROOT / "bench"
TARGET = ROOT / "target" / "bench"
SECONDS = 120
MUSIC = (
    "0.35*exp(-6*mod(t,0.5))*sin(2*PI*220*t*(1+0.2*floor(mod(t,4))))"
    "+0.2*exp(-3*mod(t+{shift},0.75))*sin(2*PI*660*t)+0.1*sin(2*PI*(1500+900*sin(0.7*t))*t)"
    "+0.15*exp(-25*mod(t,0.25))*(2*random({seed})-1)+0.01*(2*random({seed}+2)-1)"
)
"""Notes, a sweep and strokes of noise: something for every tool of an encoder."""

INTRO = f"""# Speed

Written by `just benchmark`: {SECONDS} seconds of made up stereo music in every codec, decoded from memory to interleaved `f32` by one thread. The numbers tell how many seconds of sound are decoded in a second, the best of 15 runs, the libraries in turns; `audia / X` is our speed divided by that of the other one, so above 1 audia is faster. Other programs on the machine lower all speeds, so compare these columns and not the speeds of two runs. Symphonia 0.6.1 is built with the same settings (`release`); ffmpeg is the one of the system ({{version}}), called through libavformat and libavcodec with one thread, and only decodes: its samples stay in the form of its decoder, while the other two also make interleaved `f32`. The file of Musepack holds random sound, because no encoder is at hand. `bench/` is a crate of its own, so that Symphonia (MPL-2.0) and ffmpeg (LGPL) are no dependencies of the library.
"""

CD = ["-ar", "44100", "-c:a"]
ENCODERS = {
    "pcm_s16.wav": [*CD, "pcm_s16le"],
    "pcm_s24.wav": [*CD, "pcm_s24le"],
    "pcm_f32.wav": [*CD, "pcm_f32le"],
    "pcm_s16.aiff": [*CD, "pcm_s16be"],
    "alaw.wav": [*CD, "pcm_alaw"],
    "adpcm_ms.wav": [*CD, "adpcm_ms"],
    "adpcm_ima.wav": [*CD, "adpcm_ima_wav"],
    "flac_16.flac": [*CD, "flac", "-sample_fmt", "s16"],
    "flac_24_96k.flac": ["-ar", "96000", "-c:a", "flac", "-sample_fmt", "s32", "-bits_per_raw_sample", "24"],
    "flac_16.mka": [*CD, "flac", "-sample_fmt", "s16"],
    "flac_16.ogg": [*CD, "flac", "-sample_fmt", "s16"],
    "alac_16.m4a": [*CD, "alac", "-sample_fmt", "s16p"],
    "alac_24.caf": [*CD, "alac", "-sample_fmt", "s32p"],
    "wavpack_16.wv": [*CD, "wavpack", "-sample_fmt", "s16p"],
    "mp3_128k.mp3": [*CD, "libmp3lame", "-b:a", "128k"],
    "mp3_320k.mp3": [*CD, "libmp3lame", "-b:a", "320k"],
    "layer_2.mp2": [*CD, "mp2", "-b:a", "256k"],
    "aac_lc.m4a": [*CD, "aac", "-b:a", "160k"],
    "aac_lc.aac": [*CD, "aac", "-b:a", "160k"],
    "vorbis.ogg": [*CD, "libvorbis", "-q:a", "5"],
    "vorbis.webm": [*CD, "libvorbis", "-q:a", "5"],
    "opus_128k.opus": ["-ar", "48000", "-c:a", "libopus", "-b:a", "128k"],
    "opus_speech_24k.opus": ["-ar", "16000", "-c:a", "libopus", "-application", "voip", "-b:a", "24k"],
    "ac3.ac3": ["-ar", "48000", "-c:a", "ac3", "-b:a", "256k"],
    "eac3.eac3": ["-ar", "48000", "-c:a", "eac3", "-b:a", "192k"],
    "adx.adx": [*CD, "adpcm_adx"],
    "g722.wav": ["-ar", "16000", "-ac", "1", "-c:a", "g722"],
    "sbc.sbc": ["-ar", "48000", "-c:a", "sbc", "-b:a", "320k"],
    "nellymoser.flv": ["-ar", "44100", "-ac", "1", "-c:a", "nellymoser"],
    "speex_8k.ogg": ["-ar", "8000", "-ac", "1", "-c:a", "libspeex", "-cbr_quality", "8"],
    "speex_32k.ogg": ["-ar", "32000", "-c:a", "libspeex", "-cbr_quality", "8"],
}
MUSEPACK = "musepack_8.mpc"
MUSEPACK_RATE = 44100


def ffmpeg(*arguments: str | Path) -> None:
    subprocess.run(["ffmpeg", "-v", "error", "-y", *arguments], check=True)


def make_files() -> list[Path]:
    FILES.mkdir(parents=True, exist_ok=True)
    master = FILES / "master.w64"
    if not master.exists():
        channels = "|".join(MUSIC.format(shift=shift, seed=seed) for shift, seed in ((0, 0), (0.1, 1)))
        graph = f"aevalsrc='{channels}':s=96000:c=stereo:d={SECONDS}"
        ffmpeg("-f", "lavfi", "-i", graph, "-c:a", "pcm_s32le", master)
    files = []
    for name, options in ENCODERS.items():
        path = FILES / name
        if not path.exists():
            ffmpeg("-i", master, *options, path)
        files.append(path)
    path = FILES / MUSEPACK
    if not path.exists():
        musepack.write_long(path, least_samples=SECONDS * MUSEPACK_RATE)
    return [*files, path]


def processor() -> str:
    lines = Path("/proc/cpuinfo").read_text(encoding="utf-8").splitlines()
    names = (line.split(":", 1)[1].strip() for line in lines if line.startswith("model name"))
    return next(names, platform.machine())


def ffmpeg_version() -> str:
    text = subprocess.run(["ffmpeg", "-version"], check=True, stdout=subprocess.PIPE, text=True).stdout
    return " ".join(text.split()[:3])


def main() -> None:
    files = make_files()
    environment = {**os.environ, "CARGO_TARGET_DIR": str(TARGET)}
    subprocess.run(
        ["cargo", "build", "--release", "-q", "--features", "ffmpeg"], cwd=BENCH, env=environment, check=True
    )
    program = TARGET / "release" / "audia-bench"
    table = subprocess.run([program, *files], check=True, stdout=subprocess.PIPE, text=True).stdout
    RESULTS.write_text(
        f"{INTRO.format(version=ffmpeg_version())}\nProcessor: {processor()}\n\n{table}", encoding="utf-8"
    )
    print(table)


if __name__ == "__main__":
    main()
