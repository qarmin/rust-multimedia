"""Judges the pictures of repaired (or damaged) files with ffmpeg as an independent decoder, next to the original.

Usage: uv run fixer/scripts/compare_frames.py ORIGINAL FILE...

Every picture is a 64x36 gray thumbnail (no rotation applied, so files that lost their rotation still match) and is matched to the
picture of the original with the same presentation time: same = mean difference up to 1.5, close = up to 6, BAD = more, missing =
of the original and not in the file, extra = with a time the original has no picture at (a file whose times were made anew matches
nothing, compare those by eye). ffmpeg_msgs counts what ffmpeg complains about while decoding.
"""

import re
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

WIDTH = 64
HEIGHT = 36
SIZE = WIDTH * HEIGHT
SAME = 1.5
CLOSE = 6.0
WORKERS = 4
COMPLAINT = re.compile(r"error|corrupt|invalid|missing|concealing", re.IGNORECASE)
PTS_TIME = re.compile(r"pts_time:\s*([-\d.]+)")


def frames(path: str) -> tuple[dict[float, bytes], int]:
    """Thumbnails by presentation time, and how many lines of complaint ffmpeg printed."""
    command = [
        "ffmpeg",
        "-v",
        "info",
        "-noautorotate",
        "-i",
        path,
        "-map",
        "0:v:0",
        "-vf",
        f"scale={WIDTH}:{HEIGHT}:flags=area,format=gray,showinfo",
        "-fps_mode",
        "passthrough",
        "-f",
        "rawvideo",
        "-",
    ]
    with tempfile.TemporaryFile() as raw:
        done = subprocess.run(command, stdout=raw, stderr=subprocess.PIPE, text=True, errors="replace", check=False)
        raw.seek(0)
        data = raw.read()
    times = [round(float(found.group(1)), 3) for found in PTS_TIME.finditer(done.stderr)]
    complaints = sum(1 for line in done.stderr.splitlines() if COMPLAINT.search(line) and "showinfo" not in line)
    pictures = {}
    for index, time in enumerate(times):
        chunk = data[index * SIZE : (index + 1) * SIZE]
        if len(chunk) == SIZE:
            pictures[time] = chunk
    return pictures, complaints


def difference(first: bytes, second: bytes) -> float:
    return sum(abs(a - b) for a, b in zip(first, second, strict=True)) / SIZE


def compare(original: dict[float, bytes], path: str) -> str:
    pictures, complaints = frames(path)
    same = close = bad = extra = 0
    for time, chunk in pictures.items():
        reference = original.get(time)
        if reference is None:
            extra += 1
            continue
        distance = difference(reference, chunk)
        if distance <= SAME:
            same += 1
        elif distance <= CLOSE:
            close += 1
        else:
            bad += 1
    missing = len(original) - (same + close + bad)
    name = path.rsplit("/", maxsplit=1)[-1]
    return f"{name:34} decoded={len(pictures):4} same={same:4} close={close:4} BAD={bad:4} missing={missing:4} extra={extra:3} ffmpeg_msgs={complaints}"


def main() -> None:
    original, _ = frames(sys.argv[1])
    print(f"original: {len(original)} frames", flush=True)
    with ThreadPoolExecutor(WORKERS) as pool:
        for line in pool.map(lambda path: compare(original, path), sys.argv[2:]):
            print(line, flush=True)


if __name__ == "__main__":
    main()
