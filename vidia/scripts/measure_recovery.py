"""Damage the generated samples, repair them with `vidia repair` and measure how much of the video comes back.

Usage: uv run scripts/measure_recovery.py

Needs `cargo build --release --workspace` first (VIDIA_BINARY names another build), and ffmpeg to
compare the pictures. Writes docs/results/RECOVERY.md; the damage is the same in every run.
"""

import json
import os
import random
import subprocess
import sys
from collections import Counter, defaultdict
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
VIDIA = Path(os.environ.get("VIDIA_BINARY", ROOT.parent / "target" / "release" / "vidia"))
CORPUS = ROOT / "tests" / "corpus"
SCRATCH = ROOT / "tmp" / "recovery"
RESULT = ROOT / "docs" / "results" / "RECOVERY.md"
FOLDERS = (
    "mp4",
    "mkv",
    "avi",
    "flv",
    "ogg",
    "asf",
    "h264",
    "hevc",
    "vp8",
    "vp9",
    "av1",
    "mjpeg",
    "mpeg4",
    "h263",
    "msmpeg4",
    "mpeg2",
    "mpeg1",
    "mpegts",
    "mpegps",
)
SUFFIXES = {
    ".mp4",
    ".mov",
    ".mkv",
    ".webm",
    ".avi",
    ".ivf",
    ".h264",
    ".hevc",
    ".ts",
    ".m2ts",
    ".mpg",
    ".vob",
    ".flv",
    ".ogg",
    ".ogv",
    ".asf",
    ".wmv",
}
TIMEOUT_SECONDS = 300
HEADER_BYTES = 32
BLOCK_BYTES = 4096
BLOCK_SHARE = 10
WORKERS = 4


def cut(percent: int) -> Callable[[bytes, random.Random], bytes]:
    return lambda data, _: data[: len(data) * percent // 100]


def block(share: float, *, zeros: bool) -> Callable[[bytes, random.Random], bytes]:
    def damage(data: bytes, rng: random.Random) -> bytes:
        length = min(BLOCK_BYTES, len(data) // BLOCK_SHARE)
        start = int(len(data) * share)
        return data[:start] + (bytes(length) if zeros else rng.randbytes(length)) + data[start + length :]

    return damage


def header(data: bytes, rng: random.Random) -> bytes:
    return rng.randbytes(HEADER_BYTES) + data[HEADER_BYTES:]


def missing(data: bytes, _: random.Random) -> bytes:
    start = len(data) * 2 // 5
    return data[:start] + data[start + min(BLOCK_BYTES, len(data) // BLOCK_SHARE) :]


def three_bits(data: bytes, rng: random.Random) -> bytes:
    damaged = bytearray(data)
    for _ in range(3):
        damaged[rng.randrange(len(data) // 5, len(data))] ^= 1 << rng.randrange(8)
    return bytes(damaged)


KINDS: dict[str, Callable[[bytes, random.Random], bytes]] = {
    "cut 80%": cut(80),
    "cut 50%": cut(50),
    "cut 20%": cut(20),
    "zeros": block(0.5, zeros=True),
    "noise": block(0.3, zeros=False),
    "missing block": missing,
    "header": header,
    "three bits": three_bits,
}


@dataclass
class Result:
    sample: str
    kind: str
    outcome: str
    share: float = 0.0
    wrong: int = 0


def pictures(path: Path) -> list[str]:
    command = ["ffmpeg", "-v", "quiet", "-threads", "1", "-noautorotate", "-i", str(path), "-map", "0:v:0"]
    command += ["-fps_mode", "passthrough", "-f", "framemd5", "-"]
    result = subprocess.run(command, capture_output=True, text=True, timeout=TIMEOUT_SECONDS, check=False)
    return [line.split(",")[-1].strip() for line in result.stdout.splitlines() if not line.startswith("#")]


def measure(task: tuple[Path, str]) -> Result:
    sample, kind = task
    name = f"{sample.parent.name}/{sample.name}"
    rng = random.Random(f"{name} {kind}")
    folder = SCRATCH / sample.parent.name / kind.replace(" ", "_").replace("%", "")
    folder.mkdir(parents=True, exist_ok=True)
    damaged = folder / sample.name
    damaged.write_bytes(KINDS[kind](sample.read_bytes(), rng))
    command = [
        str(VIDIA),
        "repair",
        "--only-whole",
        "--force",
        "--verify",
        "--json",
        "--reference",
        str(sample),
        str(damaged),
    ]
    result = subprocess.run(command, capture_output=True, text=True, timeout=TIMEOUT_SECONDS, check=False)
    report = json.loads(result.stdout)
    if report["result"] != "repaired":
        return Result(name, kind, report["result"])
    known = Counter(pictures(sample))
    found = Counter(pictures(Path(report["output"])))
    same = sum((known & found).values())
    outcome = "repaired" if report["verdict"] == "intact" else "still damaged"
    return Result(name, kind, outcome, same / known.total(), found.total() - same)


def cell(result: Result) -> str:
    if result.outcome == "intact":
        return "intact"
    if result.outcome not in {"repaired", "still damaged"}:
        return "-"
    marks = (f" ({result.wrong} wrong)" if result.wrong else "") + ("!" if result.outcome == "still damaged" else "")
    return f"{100 * result.share:.0f}%{marks}"


def main() -> None:
    paths = (path for name in FOLDERS for path in sorted((CORPUS / name).glob("*")))
    samples = [path for path in paths if path.suffix in SUFFIXES]
    with ThreadPoolExecutor(WORKERS) as pool:
        results = list(pool.map(measure, [(sample, kind) for sample in samples for kind in KINDS]))
    rows: dict[str, dict[str, Result]] = defaultdict(dict)
    for result in results:
        rows[result.sample][result.kind] = result
    intro = (
        "Written by `uv run scripts/measure_recovery.py`: the generated samples with damage at fixed places. Each cell is "
        "the share of the pictures of the sample that the repaired file shows with `--only-whole`, compared bit by bit after decoding with "
        "ffmpeg. `-` means that nothing was recovered, `intact` that the damage has no effect that `check` can see, "
        '"wrong" counts pictures that differ from all of the original, and `!` marks files that `check` still calls '
        "damaged. The sample itself is the `--reference`, which only files without any description of their video need. "
        f"The damaged block is {BLOCK_BYTES} bytes long, or a tenth of the file."
    )
    lines = ["# Recovery of damaged files", "", intro, ""]
    lines += [f"| sample | {' | '.join(KINDS)} |", "|---" * (len(KINDS) + 1) + "|"]
    lines += [f"| {name} | {' | '.join(cell(row[kind]) for kind in KINDS)} |" for name, row in rows.items()]
    counted = {kind: [result.share for result in results if result.kind == kind] for kind in KINDS}
    means = (f"{100 * sum(shares) / len(shares):.0f}%" for shares in counted.values())
    lines += [f"| **mean** | {' | '.join(means)} |", ""]
    RESULT.parent.mkdir(parents=True, exist_ok=True)
    RESULT.write_text("\n".join(lines))
    sys.stdout.write("\n".join(lines))


if __name__ == "__main__":
    main()
