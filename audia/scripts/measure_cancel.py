"""Makes files of more than 800 MB, healthy and damaged, and measures how long every operation goes on after it was told to stop.

Usage: uv run scripts/measure_cancel.py [part of the name of a file ...]

The files are made in `tmp/cancel/`, a few at a time, and deleted when they are measured. Writes docs/results/CANCEL.md when all of them are measured.
"""

import json
import os
import random
import shutil
import subprocess
import sys
from collections.abc import Callable, Iterator
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path

import musepack
from programs import ROOT

RESULT = ROOT / "docs" / "results" / "CANCEL.md"
SCRATCH = ROOT / "tmp" / "cancel"
BENCH = ROOT / "bench"
TARGET = ROOT / "target" / "bench"
LEAST_BYTES = 800_000_000
SPEECH_BYTES = 100_000_000
"""Of codecs for speech, which put hours of sound into it."""
MUSEPACK = "musepack.mpc"
LOOP_SECONDS = 60
LIMIT = 50
"""Milliseconds."""
WRONG_BYTES = 64
WORKERS = 6
ONLY_HEALTHY = ["cut", "write tags", "decode", "hash decoded", "fingerprint", "analyze"]
"""Operations that work on damaged files in the same way as reading, or not at all."""
PLACES = 12
CD = ["-ar", "44100", "-ac", "2", "-c:a"]
TRUEHD = ["-ar", "48000", "-ac", "6", "-strict", "-2", "-c:a"]
SOUND = "anoisesrc=color=pink:amplitude=0.4:sample_rate=44100:duration={seconds}:seed={seed}"

INTRO = f"""# Stopping

Written by `just cancel`: files of more than 800 MB (Speex and Nellymoser 100 MB, which is hours of sound), healthy and damaged, on which every operation is stopped from another thread. All times are in milliseconds.

- "longest gap": the longest time between two looks at the flag over a whole run, so the worst delay for a stop at any moment. It includes the way to the first look and from the last one to the end.
- "own", behind both kinds of delay: the same without the time in which the thread was ready to run while other programs had all processors, which no library can shorten.
- "read": the slowest single read of the disk in the same run, for which a stopped operation does not wait. Repairs and tags open the file themselves, so it is not known for them.
- "stops": the longest time from setting the flag to the return of the function, of real stops at 3 moments, with everything that is cleaned up. "-" when the operation is too short to be stopped.
- "pause": the longest time in which the progress did not move.

Damaged files have {PLACES} wrong places of {WRONG_BYTES} bytes. Those called "cut" also miss the last tenth, which holds the description of an M4A. All of them have the picture that was written into the healthy file. What works on the sound of damaged files as "read" does is only measured on healthy ones.

"""


@dataclass(frozen=True)
class Kind:
    name: str
    encoder: list[str]
    options: tuple[str, ...] = ()
    """For the container."""
    is_encoded: bool = False
    """Copied packets would not fit to the numbers of the frames and the MD5 of the file."""
    least_bytes: int = LEAST_BYTES


KINDS = [
    Kind("pcm.wav", [*CD, "pcm_s16le"]),
    Kind("flac.flac", [*CD, "flac"], is_encoded=True),
    Kind("mp3.mp3", [*CD, "libmp3lame", "-b:a", "320k"]),
    Kind("aac.m4a", [*CD, "aac", "-b:a", "320k"]),
    Kind("alac.m4a", [*CD, "alac"]),
    Kind("vorbis.ogg", [*CD, "libvorbis", "-q:a", "10"]),
    Kind("flac.mka", [*CD, "flac"]),
    Kind("aac.mkv", [*CD, "aac", "-b:a", "320k"]),
    Kind("aac.ts", [*CD, "aac", "-b:a", "320k"]),
    Kind("mp3.flv", [*CD, "libmp3lame", "-b:a", "320k"]),
    Kind(
        "fragments.mp4",
        [*CD, "aac", "-b:a", "320k"],
        ("-movflags", "frag_keyframe+empty_moov", "-frag_duration", "1000000"),
    ),
    Kind("wavpack.wv", [*CD, "wavpack"], is_encoded=True),
    Kind("ac3.ac3", ["-ar", "48000", "-c:a", "ac3", "-b:a", "640k"]),
    Kind("opus.opus", ["-ar", "48000", "-ac", "2", "-c:a", "libopus", "-b:a", "510k"]),
    Kind(
        "speex.ogg",
        ["-ar", "32000", "-ac", "2", "-c:a", "libspeex", "-cbr_quality", "10"],
        least_bytes=SPEECH_BYTES,
    ),
    Kind("sbc.sbc", ["-ar", "48000", "-ac", "2", "-c:a", "sbc", "-b:a", "512k"]),
    Kind(
        "nellymoser.flv",
        ["-ar", "44100", "-ac", "1", "-c:a", "nellymoser"],
        least_bytes=SPEECH_BYTES,
    ),
    Kind(MUSEPACK, []),
    Kind("truehd.thd", [*TRUEHD, "truehd"], is_encoded=True),
    Kind("truehd.mka", [*TRUEHD, "truehd"], is_encoded=True),
    Kind("mlp.mlp", [*TRUEHD, "mlp"], is_encoded=True),
    Kind("wma.wma", [*CD, "wmav2", "-b:a", "320k"]),
]


def ffmpeg(*arguments: str | Path) -> None:
    subprocess.run(["ffmpeg", "-v", "error", "-y", *arguments], check=True)


def make(kind: Kind, path: Path) -> None:
    """Encodes a minute and repeats its packets, which is faster than encoding hours."""
    if kind.name == MUSEPACK:
        musepack.write_long(path, least_bytes=kind.least_bytes)
        return
    part = path.with_name(f"part{path.suffix}")
    ffmpeg("-f", "lavfi", "-i", SOUND.format(seconds=LOOP_SECONDS, seed=1), *kind.encoder, part)
    loops = kind.least_bytes // part.stat().st_size + 1
    ffmpeg(
        "-stream_loop",
        str(loops),
        "-i",
        part,
        *(kind.encoder if kind.is_encoded else ["-c", "copy"]),
        *kind.options,
        path,
    )
    part.unlink()


def damage(path: Path) -> None:
    size = path.stat().st_size
    rng = random.Random(1)
    with path.open("r+b") as file:
        for index in range(PLACES):
            file.seek(size * (index + 1) // (PLACES + 1))
            file.write(rng.randbytes(WRONG_BYTES))


STATES: dict[str, Callable[[Path], None]] = {
    "healthy": lambda _path: None,
    "damaged": damage,
    "cut": lambda path: os.truncate(path, path.stat().st_size * 9 // 10),
}


def run(path: Path | str, *left_out: str) -> Iterator[dict]:
    command = [TARGET / "release" / "cancel", path, *left_out]
    with subprocess.Popen(command, stdout=subprocess.PIPE, text=True) as process:
        if not process.stdout:
            raise RuntimeError(command)
        for line in process.stdout:
            row = json.loads(line)
            print(f"{worst(row):8.1f} ms  {path}: {line.strip()}", file=sys.stderr, flush=True)
            yield row
    if process.returncode:
        raise subprocess.CalledProcessError(process.returncode, command)


def measure(kind: Kind) -> list[dict]:
    """All states of a file, one after the other, without a copy of it."""
    directory = SCRATCH / kind.name
    shutil.rmtree(directory, ignore_errors=True)
    directory.mkdir(parents=True)
    path = directory / kind.name
    rows = []
    try:
        make(kind, path)
        for state, change in STATES.items():
            change(path)
            size = path.stat().st_size
            # Not `os.sync`, which also waits for everything that other programs write.
            with path.open("rb") as file:
                os.fsync(file.fileno())
            left_out = [] if state == "healthy" else ONLY_HEALTHY
            rows += [{**row, "state": state, "size": size} for row in run(path, *left_out)]
    finally:
        shutil.rmtree(directory)
    return rows


def worst(row: dict) -> float:
    return max([row["longest_own_gap"], *row["own_stops"]])


def table(rows: list[dict]) -> Iterator[str]:
    yield "| file | state | operation | result | seconds | longest gap | own | read | stops | own | pause |"
    yield "|---|---|---|---|---|---|---|---|---|---|---|"
    for row in rows:
        stops = " | ".join(f"{max(row[key]):.1f}" if row[key] else "-" for key in ("stops", "own_stops"))
        name = f"{row['file']}, {row['size'] // 1_000_000} MB" if row["size"] else "fingerprints"
        numbers = f"{row['seconds']:.1f} | {row['longest_gap']:.1f} | {row['longest_own_gap']:.1f} | {row['slowest_read']:.1f} | {stops} | {row['longest_pause']:.0f}"
        yield f"| {name} | {row['state']} | {row['operation']} | {row['result']} | {numbers} |"


def report(rows: list[dict]) -> str:
    late = [row for row in rows if worst(row) > LIMIT]
    slowest = max(rows, key=worst)
    summary = (
        f"The longest delay by 'own' is {worst(slowest):.1f} ms ({slowest['operation']}, {slowest['file']}, {slowest['state']}). "
        f"{len(late)} of {len(rows)} operations took more than {LIMIT} ms.\n\n"
    )
    return INTRO + summary + "\n".join(table(rows)) + "\n"


def main() -> None:
    wanted = sys.argv[1:]
    environment = {**os.environ, "CARGO_TARGET_DIR": str(TARGET)}
    subprocess.run(["cargo", "build", "--release", "-q", "--bin", "cancel"], cwd=BENCH, env=environment, check=True)
    kinds = [kind for kind in KINDS if not wanted or any(part in kind.name for part in wanted)]
    with ThreadPoolExecutor(WORKERS) as pool:
        rows = [row for rows in pool.map(measure, kinds) for row in rows]
    if not wanted:
        rows += [{**row, "state": "made up", "size": 0} for row in run("-")]
    raw = SCRATCH / "rows.json"
    SCRATCH.mkdir(parents=True, exist_ok=True)
    raw.write_text(json.dumps(rows, indent=1), encoding="utf-8")
    if wanted:
        print(report(rows))
    else:
        RESULT.write_text(report(rows), encoding="utf-8")
    if any(worst(row) > LIMIT for row in rows):
        sys.exit(1)


if __name__ == "__main__":
    main()
