"""Which quality of widoe looks like which crf of x264, x265, SVT-AV1 and libvpx, as programs call them through ffmpeg without a preset.

Usage: uv run scripts/measure_quality_scale.py [--speed fast|balanced|slow] [--threads N] CLIP...

Needs `cargo build --release --workspace` first, and ffmpeg with the four libraries. Takes any files that ffmpeg reads, best ones without loss.
For every crf the quality of widoe is read from a line through its measured points where both have the same SSIM against the source. The
table shows the middle one of all clips and how far the others are from it, and how large and how slow widoe is next to the library there.
Writes docs/results/CRF.md.
"""

import argparse
import itertools
import math
import os
import re
import statistics
import subprocess
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WIDOE = Path(os.environ["WIDOE_BIN"]) if os.environ.get("WIDOE_BIN") else ROOT.parent / "target" / "release" / "widoe"
SCRATCH = ROOT / "tmp" / "quality_scale"
RESULT = ROOT / "docs" / "results" / "CRF.md"
QUALITIES = (15, 30, 45, 60, 75, 90)
SSIM = re.compile(r"All:([0-9.]+)")


@dataclass(frozen=True)
class Library:
    name: str
    codec: str
    args: tuple[str, ...]
    crfs: tuple[int, ...]


LIBRARIES = (
    Library("x264", "h264", ("libx264",), (17, 20, 23, 26, 29, 32, 35)),
    Library("x265", "hevc", ("libx265", "-x265-params", "log-level=error"), (19, 22, 25, 28, 31, 34, 37)),
    Library("SVT-AV1", "av1", ("libsvtav1",), (20, 25, 30, 35, 40, 45, 50)),
    Library("libvpx-vp9", "vp9", ("libvpx-vp9", "-b:v", "0"), (18, 24, 31, 37, 43, 50)),
)


@dataclass(frozen=True)
class Point:
    setting: int
    # SSIM in decibels, on which the quality of an encoder is nearly a line
    likeness: float
    size: int
    seconds: float


def processor_seconds() -> float:
    times = os.times()
    return times.children_user + times.children_system


def encode(command: list[str | Path], source: Path, setting: int, out: Path) -> Point:
    out.unlink(missing_ok=True)
    before = processor_seconds()
    subprocess.run([*command, out], check=True, capture_output=True)
    seconds = processor_seconds() - before
    compared = subprocess.run(
        [
            "ffmpeg",
            "-i",
            out,
            "-i",
            source,
            "-lavfi",
            "[0:v]setpts=N[a];[1:v]setpts=N[b];[a][b]ssim",
            "-f",
            "null",
            "-",
        ],
        check=True,
        capture_output=True,
        text=True,
    )
    found = SSIM.search(compared.stderr)
    if found is None:
        message = f"no SSIM of {out}"
        raise ValueError(message)
    return Point(setting, -10 * math.log10(max(1e-9, 1 - float(found.group(1)))), out.stat().st_size, seconds)


def at(points: list[Point], likeness: float) -> tuple[float, float, float] | None:
    """Setting, size and time where a line through the points has this likeness."""
    points = sorted(points, key=lambda point: point.likeness)
    for one, other in itertools.pairwise(points):
        if one.likeness <= likeness <= other.likeness and one.likeness < other.likeness:
            share = (likeness - one.likeness) / (other.likeness - one.likeness)
            size = math.exp(math.log(one.size) + share * math.log(other.size / one.size))
            return (
                one.setting + share * (other.setting - one.setting),
                size,
                one.seconds + share * (other.seconds - one.seconds),
            )
    return None


def measure(library: Library, clips: list[Path], speed: str, threads: int) -> list[str]:
    matches: dict[int, list[tuple[float, float, float]]] = {crf: [] for crf in library.crfs}
    for clip in clips:
        out = SCRATCH / f"{clip.stem}_{library.codec}.mkv"
        ours = [WIDOE, "encode", clip, "--codec", library.codec, "--speed", speed, "--threads", str(threads)]
        mine = [encode([*ours, "--quality", str(quality), "-o"], clip, quality, out) for quality in QUALITIES]
        for crf in library.crfs:
            command = [
                "ffmpeg",
                "-v",
                "error",
                "-y",
                "-i",
                clip,
                "-pix_fmt",
                "yuv420p",
                "-c:v",
                *library.args,
                "-crf",
                str(crf),
            ]
            theirs = encode(command, clip, crf, out)
            match = at(mine, theirs.likeness)
            if match is not None:
                quality, size, seconds = match
                matches[crf].append((quality, size / theirs.size, seconds / max(theirs.seconds, 0.01)))
        out.unlink(missing_ok=True)
    rows = []
    for crf, found in matches.items():
        if not found:
            continue
        qualities, sizes, seconds = zip(*found, strict=True)
        rows.append(
            f"| {crf} | {statistics.median(qualities):.0f} | {min(qualities):.0f} to {max(qualities):.0f} "
            f"| {statistics.geometric_mean(sizes):.2f} | {statistics.geometric_mean(seconds):.1f} |"
        )
    return rows


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--speed", choices=("fast", "balanced", "slow"), default="balanced")
    parser.add_argument("--threads", type=int, default=1)
    parser.add_argument("clips", nargs="+", type=Path)
    args = parser.parse_args()
    SCRATCH.mkdir(parents=True, exist_ok=True)
    lines = [
        "# Quality of widoe next to crf",
        "",
        (
            f"Generated by `scripts/measure_quality_scale.py` from {len(args.clips)} clips at the speed `{args.speed}`. Every library runs as `ffmpeg -c:v LIBRARY -crf N` without a preset. "
            "`quality` is the setting of widoe with the same SSIM against the source, the middle one of the clips; `size` and `time` are those of widoe divided by those of the library at that point, with the time of all processors together."
        ),
        "",
    ]
    for library in LIBRARIES:
        lines += [f"## {library.name}", "", "| crf | quality | of all clips | size | time |", "|---|---|---|---|---|"]
        lines += [*measure(library, args.clips, args.speed, args.threads), ""]
    RESULT.write_text("\n".join(lines))


if __name__ == "__main__":
    main()
