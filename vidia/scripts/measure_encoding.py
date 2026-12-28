"""Size of the encoders at equal picture quality, next to x264, x265, libaom, libvpx and the encoders of ffmpeg.

Usage: uv run scripts/measure_encoding.py [--frames N] [--codec h264|hevc|av1|vp9|vp8|mpeg4|mpeg2|mjpeg|ffv1]

Needs `cargo build --release --workspace` first, and ffmpeg with libx264, libx265, libaom and libvpx. Writes docs/results/ENCODING.md.
The clips are made by ffmpeg from generators, so the numbers can be repeated. The quality of a row is the PSNR that vidia
reaches at quality 65; the size of the other encoder at that PSNR is read from a line through its measured points. FFV1 has no loss,
so only sizes are compared.
"""

import argparse
import itertools
import math
import os
import re
import subprocess
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
VIDIA = Path(os.environ["VIDIA_BIN"]) if os.environ.get("VIDIA_BIN") else ROOT.parent / "target" / "release" / "vidia"
SCRATCH = ROOT / "tmp" / "encoding"
RESULT = ROOT / "docs" / "results" / "ENCODING.md"
SIZE = "320x180"
RATE = 30
DEFAULT_FRAMES = 25
VIDIA_QUALITIES = (45, 55, 65, 75, 85)
TARGET_QUALITY = 65
CLIPS = {
    "testsrc2": f"testsrc2=size={SIZE}:rate={RATE}",
    "mandelbrot": f"mandelbrot=size={SIZE}:rate={RATE}",
    "life": f"life=size={SIZE}:rate={RATE}:random_seed=1",
}


@dataclass(frozen=True)
class Reference:
    codec: str
    name: str
    quality_flag: str
    # none for a codec without loss
    qualities: tuple[int, ...]
    args: tuple[str, ...]


# searches of ffmpeg's own encoders that are as thorough as they can be
THOROUGH = ("-mbd", "rd", "-trellis", "2", "-cmp", "2", "-subcmp", "2")


REFERENCES = (
    Reference(
        "h264",
        "x264 High medium, no adaptive quantisation, no psychovisual tuning",
        "-crf",
        (14, 18, 22, 26, 30, 34, 38, 42),
        (
            "-c:v",
            "libx264",
            "-profile:v",
            "high",
            "-preset",
            "medium",
            "-x264-params",
            "aq-mode=0:no-psy=1:scenecut=0",
        ),
    ),
    Reference(
        "hevc",
        "x265 medium, no adaptive quantisation, no psychovisual tuning",
        "-crf",
        (14, 18, 22, 26, 30, 34, 38, 42),
        (
            "-c:v",
            "libx265",
            "-preset",
            "medium",
            "-x265-params",
            "aq-mode=0:scenecut=0:psy-rd=0:psy-rdoq=0:log-level=error",
        ),
    ),
    Reference(
        "av1",
        "libaom cpu-used 6",
        "-crf",
        (20, 28, 36, 44, 52, 60),
        ("-c:v", "libaom-av1", "-cpu-used", "6", "-b:v", "0"),
    ),
    Reference(
        "vp9",
        "libvpx good, cpu-used 2, hidden frames",
        "-crf",
        (4, 12, 20, 28, 36, 44, 52),
        (
            "-c:v",
            "libvpx-vp9",
            "-deadline",
            "good",
            "-cpu-used",
            "2",
            "-lag-in-frames",
            "25",
            "-auto-alt-ref",
            "1",
            "-b:v",
            "0",
        ),
    ),
    Reference(
        "vp8",
        "libvpx good, cpu-used 2, hidden frames",
        "-crf",
        (4, 10, 16, 24, 32, 40, 50),
        (
            "-c:v",
            "libvpx",
            "-deadline",
            "good",
            "-cpu-used",
            "2",
            "-lag-in-frames",
            "25",
            "-auto-alt-ref",
            "1",
            "-qmin",
            "0",
            "-b:v",
            "100M",
        ),
    ),
    Reference(
        "mpeg4",
        "mpeg4 of ffmpeg, two B pictures, four vectors, AC prediction, decisions by rate and distortion",
        "-qscale:v",
        (1, 2, 3, 4, 6, 9, 14, 22),
        ("-c:v", "mpeg4", "-bf", "2", "-flags", "mv4+aic", *THOROUGH),
    ),
    Reference(
        "mpeg2",
        "mpeg2video of ffmpeg, two B pictures, decisions by rate and distortion",
        "-qscale:v",
        (1, 2, 3, 4, 6, 9, 14, 22),
        ("-c:v", "mpeg2video", "-bf", "2", *THOROUGH),
    ),
    Reference(
        "mjpeg",
        "mjpeg of ffmpeg, Huffman tables for every picture",
        "-qscale:v",
        (1, 2, 3, 4, 6, 9, 14, 22),
        ("-c:v", "mjpeg", "-pix_fmt", "yuvj420p", "-huffman", "optimal", *THOROUGH[:4]),
    ),
    Reference(
        "ffv1",
        "ffv1 of ffmpeg, version 3, small contexts, four slices",
        "",
        (),
        ("-c:v", "ffv1", "-level", "3", "-context", "0", "-slices", "4"),
    ),
)


def run(command: list[str | Path]) -> subprocess.CompletedProcess[str]:
    return subprocess.run(command, check=True, capture_output=True, text=True)


def raw(path: Path, frames: int) -> bytes:
    out = subprocess.run(
        [
            "ffmpeg",
            "-v",
            "error",
            "-i",
            path,
            "-frames:v",
            str(frames),
            # Motion JPEG has the full range, the sources have not
            "-vf",
            "scale=out_range=tv",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "yuv420p",
            "-",
        ],
        check=True,
        capture_output=True,
    )
    return out.stdout


def psnr(encoded: Path, original: bytes, frames: int) -> float:
    decoded = raw(encoded, frames)
    error = sum((a - b) ** 2 for a, b in zip(decoded, original, strict=False)) / max(1, len(original))
    return 99.0 if error == 0 else 10 * math.log10(255 * 255 / error)


def at_target(points: list[tuple[float, int]], target: float) -> float:
    """Size at a PSNR between two measured points; outside of them the nearest one counts."""
    points = sorted(points)
    for (p0, s0), (p1, s1) in itertools.pairwise(points):
        if p0 <= target <= p1 and p0 < p1:
            return math.exp(math.log(s0) + (math.log(s1) - math.log(s0)) * (target - p0) / (p1 - p0))
    return points[0][1] if target < points[0][0] else points[-1][1]


def processor_seconds() -> float:
    times = os.times()
    return times.children_user + times.children_system


@dataclass(frozen=True)
class Encoded:
    path: Path
    size: int
    seconds: float


def encode(command: list[str | Path], out: Path) -> Encoded:
    out.unlink(missing_ok=True)
    started = processor_seconds()
    run([*command, out])
    return Encoded(out, out.stat().st_size, processor_seconds() - started)


def measure(clip: str, source: str, reference: Reference, frames: int) -> str:
    """A row of the table."""
    # without loss: a source that x264 had encoded before would favour encoders with the same grid and rounding
    original_file = SCRATCH / f"{clip}.mkv"
    run(
        [
            "ffmpeg",
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            source,
            "-frames:v",
            str(frames),
            "-pix_fmt",
            "yuv420p",
            "-c:v",
            "ffv1",
            original_file,
        ]
    )
    original = raw(original_file, frames)
    vidia = [VIDIA, "encode", original_file, "--codec", reference.codec]
    ffmpeg = ["ffmpeg", "-v", "error", "-y", "-i", original_file, *reference.args]
    our_file, their_file = (SCRATCH / f"{clip}_{reference.codec}_{name}.mkv" for name in ("vidia", "reference"))
    if not reference.qualities:
        mine, other = encode([*vidia, "-o"], our_file), encode(ffmpeg, their_file)
        if raw(our_file, frames) != original:
            message = f"{our_file} is not the source"
            raise ValueError(message)
        return row(clip, "no loss", (mine.size, other.size), (mine.seconds, other.seconds))
    points, seconds = [], []
    for command, flag, qualities, out in (
        (vidia, "--quality", VIDIA_QUALITIES, our_file),
        (ffmpeg, reference.quality_flag, reference.qualities, their_file),
    ):
        measured = []
        for quality in qualities:
            tail = ["-o"] if command is vidia else ["-g", "250"]
            done = encode([*command, flag, str(quality), *tail], out)
            measured.append((psnr(out, original, frames), done))
        points.append([(quality, done.size) for quality, done in measured])
        seconds.append(sum(done.seconds for _, done in measured) / len(measured))
    best_reference = max(quality for quality, _ in points[1])
    target = min(points[0][VIDIA_QUALITIES.index(TARGET_QUALITY)][0], best_reference)
    sizes = (at_target(points[0], target), at_target(points[1], target))
    return row(clip, f"{target:.1f} dB", sizes, (seconds[0], seconds[1]))


def row(clip: str, quality: str, sizes: tuple[float, float], seconds: tuple[float, float]) -> str:
    (mine, other), (my_time, other_time) = sizes, seconds
    return (
        f"| {clip} | {quality} | {mine / 1024:.1f} KB | {other / 1024:.1f} KB | {mine / other:.2f} "
        f"| {my_time:.1f} s | {other_time:.1f} s |"
    )


def merge_sections(existing: str, fresh: str, codec: str) -> str:
    """The file `existing` with the section of `codec` replaced by `fresh`."""
    head, *old = re.split(r"(?m)^(?=## )", existing)
    merged = [fresh.rstrip("\n") + "\n\n" if section.startswith(f"## {codec}:") else section for section in old]
    if not any(section.startswith(f"## {codec}:") for section in old):
        merged.append(fresh.rstrip("\n") + "\n")
    return head + "".join(section if section.endswith("\n") else section + "\n" for section in merged)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--frames", type=int, default=DEFAULT_FRAMES)
    parser.add_argument(
        "--codec",
        choices=[reference.codec for reference in REFERENCES],
        help="measure one codec and keep the other sections of the file",
    )
    args = parser.parse_args()
    frames = args.frames
    SCRATCH.mkdir(parents=True, exist_ok=True)
    sections = []
    for reference in REFERENCES:
        if args.codec and reference.codec != args.codec:
            continue
        rows = [measure(clip, source, reference, frames) for clip, source in CLIPS.items()]
        sections += [
            f"## {reference.codec}: against {reference.name}",
            "",
            "| clip | PSNR | vidia | reference | vidia / reference | time of vidia | time of the reference |",
            "|---|---|---|---|---|---|---|",
            *rows,
            "",
        ]
    intro = (
        f"Generated by `scripts/measure_encoding.py`. Clips of ffmpeg generators without loss, {SIZE}, {RATE} frames per second, {frames} frames, one key picture, vidia at its speed `balanced`. "
        "Quality is the PSNR of all planes against the source, read back through ffmpeg as raw pictures. The size of both encoders is read from a line "
        f"through the measured points at the PSNR that vidia reaches at quality {TARGET_QUALITY}, or at the best one of the reference where that is lower. Times are those of all processors together, the mean of the runs."
    )
    if args.codec and RESULT.exists():
        sections = merge_sections(RESULT.read_text(), "\n".join(sections), args.codec)
        RESULT.write_text(sections)
        return
    RESULT.write_text("\n".join(["# Encoders: size at equal quality", "", intro, "", *sections]))


if __name__ == "__main__":
    main()
