"""Check the files of `widoe encode` with ffmpeg: every codec in every container, odd sizes, extreme pictures and frame rates.

Usage: uv run scripts/verify_encoding.py [--codec NAME ...] [--speed NAME ...] [--quick]

For every file ffmpeg must decode as many pictures as went in, without a warning, to the same samples and times as widoe, and
`widoe check` must find it intact. Prints one line for each file that fails, then the total. Needs `cargo build --release --workspace`
first; WIDOE_BINARY names another build. Everything it writes goes to tmp/verify_encoding.
"""

import argparse
import os
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from itertools import product
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WIDOE = Path(os.environ.get("WIDOE_BINARY", ROOT.parent / "target" / "release" / "widoe"))
SCRATCH = ROOT / "tmp" / "verify_encoding"
JOBS = 4
TIMEOUT_SECONDS = 900
# a key picture, two of the longest groups of the encoders with hidden pictures and the beginning of one
FRAMES = 35
LARGE_FRAMES = 3
# containers round times to their own ticks, milliseconds in Matroska
TIME_TOLERANCE = 0.002

CONTAINERS = {
    "h264": ("mp4", "mkv", "avi"),
    "hevc": ("mp4", "mkv"),
    "av1": ("mp4", "mkv", "ivf"),
    "vp9": ("mp4", "mkv", "ivf"),
    "vp8": ("mp4", "mkv", "ivf"),
    "mjpeg": ("mp4", "mkv", "avi"),
    "mpeg4": ("mp4", "mkv", "avi"),
    "mpeg2": ("mp4", "mkv", "avi"),
    "ffv1": ("mkv", "avi"),
}
# codecs whose standard does not say how to round the inverse transform, and how far apart single samples may be: the pictures of a group
# add up their differences, and the decoder of JPEG in widoe converts to and from RGB
TOLERANCES = {"mpeg2": 3, "mpeg4": 3, "mjpeg": 12}
# H.264 and HEVC in 4:2:0 have even sides only; the last column and row of other pictures are dropped
EVEN_ONLY = {"h264", "hevc"}
# MPEG-2 cannot say these, and ffmpeg believes the stream more than the container
WITHOUT_RATE = {"mpeg2": ("1/2", "1000")}
# what ffmpeg also says about its own files: raw video of a tiny picture, short scans of JPEG; and about the zeros that RFC 9043 demands for
# an unknown shape of the samples
HARMLESS = ("The bitrate parameter is set too low", "EOI missing, emulating", "ignoring invalid SAR: 0/0")
SIZES = ("1x1", "2x2", "17x33", "64x48", "130x66")
SPEEDS = ("fast", "balanced", "slow")
RATES = ("25", "30000/1001", "10", "1/2", "120", "1000")
LARGE = "1920x1080"
CONTENTS = {
    "noise": "nullsrc=size={size}:rate={rate},format=yuv420p,geq=lum='random(1)*255':cb='random(2)*255':cr='random(3)*255'",
    "board": "nullsrc=size={size}:rate={rate},format=yuv420p,geq=lum='255*mod(X+Y+N,2)':cb='255*mod(X+N,2)':cr='255*mod(Y+N,2)'",
    "flat": "color=white:size={size}:rate={rate},format=yuv420p,geq=lum=255:cb=0:cr=255",
    "cuts": "nullsrc=size={size}:rate={rate},format=yuv420p,geq=lum='mod(X*(3+floor(N/3)*5)+Y*7+N,256)':cb='mod(X+90*floor(N/3),256)':cr='128+Y/4'",
    "motion": "testsrc2=size={size}:rate={rate},format=yuv420p",
}


@dataclass(frozen=True)
class Case:
    codec: str
    container: str
    content: str
    size: str
    rate: str
    quality: int
    speed: str
    frames: int

    def name(self) -> str:
        rate = self.rate.replace("/", "over")
        return f"{self.codec}_{self.content}_{self.size}_{rate}_{self.quality}_{self.speed}.{self.container}"


def run(command: list[str | Path]) -> subprocess.CompletedProcess[str]:
    return subprocess.run(command, capture_output=True, text=True, timeout=TIMEOUT_SECONDS, check=False)


def source_of(content: str, size: str, rate: str, frames: int) -> Path:
    path = SCRATCH / f"source_{content}_{size}_{rate.replace('/', 'over')}_{frames}.mkv"
    if not path.exists():
        # testsrc2 needs some room, smaller pictures are cut out of it
        smallest = "64x64"
        width, height = map(int, size.split("x"))
        is_cut = content == "motion" and (width < 64 or height < 64 or width % 2 or height % 2)
        graph = CONTENTS[content].format(size=smallest if is_cut else size, rate=rate)
        if is_cut:
            graph += f",crop={width}:{height}:0:0:exact=1"
        command = ["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", graph, "-frames:v", str(frames)]
        run([*command, "-c:v", "ffv1", "-pix_fmt", "yuv420p", path]).check_returncode()
    return path


def distance(path: Path, frames: int) -> int:
    """The largest difference of a sample between the pictures of ffmpeg and of widoe."""
    command = [
        "ffmpeg",
        "-v",
        "error",
        "-i",
        path,
        "-fps_mode",
        "passthrough",
        "-pix_fmt",
        "yuv420p",
        "-f",
        "rawvideo",
        "-",
    ]
    theirs = subprocess.run(command, capture_output=True, timeout=TIMEOUT_SECONDS, check=True).stdout
    y4m = path.with_suffix(".y4m")
    y4m.unlink(missing_ok=True)
    run([WIDOE, "decode", "--y4m", y4m, path]).check_returncode()
    data = y4m.read_bytes()
    y4m.unlink()
    size = len(theirs) // frames
    start = data.index(b"\n") + 1
    marker = len(b"FRAME\n")
    ours = b"".join(data[at + marker : at + marker + size] for at in range(start, len(data), marker + size))
    return max(abs(a - b) for a, b in zip(ours, theirs, strict=True))


def frames_of_ffmpeg(path: Path) -> tuple[list[tuple[float, str]], str]:
    command = ["ffmpeg", "-v", "repeat+warning", "-threads", "1", "-noautorotate", "-i", path, "-map", "0:v:0"]
    result = run([*command, "-fps_mode", "passthrough", "-f", "framemd5", "-"])
    ticks = 1.0
    frames = []
    for line in result.stdout.splitlines():
        if line.startswith("#tb 0:"):
            numerator, denominator = line.split(":")[1].split("/")
            ticks = int(numerator) / int(denominator)
        elif not line.startswith("#"):
            fields = [field.strip() for field in line.split(",")]
            frames.append((int(fields[2]) * ticks, fields[5]))
    warnings = [line for line in result.stderr.splitlines() if not any(known in line for known in HARMLESS)]
    return frames, "\n".join(warnings)


def frames_of_widoe(path: Path) -> tuple[list[tuple[float, str]], str]:
    result = run([WIDOE, "decode", path])
    lines = [line.split("\t") for line in result.stdout.splitlines()]
    return [(float(seconds), digest) for seconds, _, digest in lines], result.stderr.strip()


def problem(case: Case) -> str | None:
    source = source_of(case.content, case.size, case.rate, case.frames)
    output = SCRATCH / case.name()
    output.unlink(missing_ok=True)
    encoded = run(
        [
            WIDOE,
            "encode",
            source,
            "-o",
            output,
            "--codec",
            case.codec,
            "--quality",
            str(case.quality),
            "--speed",
            case.speed,
            "--keyframe-interval",
            "5",
        ]
    )
    if encoded.returncode != 0:
        return f"encoding failed: {encoded.stderr.strip()[-300:]}"
    theirs, warnings = frames_of_ffmpeg(output)
    ours, errors = frames_of_widoe(output)
    checked = run([WIDOE, "check", output])
    found = None
    if warnings:
        found = f"ffmpeg: {warnings.splitlines()[0]}"
    elif errors:
        found = f"widoe: {errors.splitlines()[0]}"
    elif not len(ours) == len(theirs) == case.frames:
        found = f"{case.frames} pictures became {len(theirs)} in ffmpeg and {len(ours)} in widoe"
    elif [digest for _, digest in ours] != [digest for _, digest in theirs] and (
        case.codec not in TOLERANCES or distance(output, case.frames) > TOLERANCES[case.codec]
    ):
        found = "the pictures of ffmpeg and widoe differ"
    elif checked.returncode != 0:
        found = f"check: {checked.stdout.strip()[:300]}"
    else:
        numerator, _, denominator = case.rate.partition("/")
        seconds = int(denominator or 1) / int(numerator)
        times = [index * seconds for index in range(case.frames)]
        for who, frames in (("ffmpeg", theirs), ("widoe", ours)):
            if any(abs(shown - time) > TIME_TOLERANCE for (shown, _), time in zip(frames, times, strict=True)):
                found = f"times of {who}: {[round(shown, 4) for shown, _ in frames]}"
    if found is None:
        output.unlink()
    return found


def cases(codecs: list[str], speeds: list[str], is_quick: bool) -> list[Case]:
    qualities = (1, 60, 100)
    found = []
    for codec, speed in product(codecs, speeds):
        containers = CONTAINERS[codec]
        for content, size, quality in product(CONTENTS, SIZES, qualities):
            if codec in EVEN_ONLY and "1" in size.split("x"):
                continue
            found.append(Case(codec, containers[0], content, size, "25", quality, speed, FRAMES))
        for container in containers:
            rates = [rate for rate in RATES if rate not in WITHOUT_RATE.get(codec, ())]
            found += [Case(codec, container, "motion", "64x48", rate, 50, speed, FRAMES) for rate in rates]
        if not is_quick:
            found += [
                Case(codec, containers[0], content, LARGE, "30", 60, speed, LARGE_FRAMES)
                for content in ("cuts", "motion")
            ]
    return found


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--codec", nargs="+", choices=list(CONTAINERS), default=list(CONTAINERS))
    parser.add_argument("--speed", nargs="+", choices=SPEEDS, default=list(SPEEDS))
    parser.add_argument("--quick", action="store_true", help="without the pictures of 1920x1080")
    args = parser.parse_args()
    SCRATCH.mkdir(parents=True, exist_ok=True)
    chosen = cases(args.codec, args.speed, args.quick)
    for content, size, rate, frames in dict.fromkeys((c.content, c.size, c.rate, c.frames) for c in chosen):
        source_of(content, size, rate, frames)
    with ThreadPoolExecutor(JOBS) as pool:
        problems = list(pool.map(problem, chosen))
    failed = [(case, found) for case, found in zip(chosen, problems, strict=True) if found]
    for case, found in failed:
        print(f"{case.name()}: {found}")
    print(f"{len(chosen) - len(failed)} of {len(chosen)} files are right")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
