"""Damage the video data of the generated samples and measure who notices it: `vidia check` or ffmpeg.

Usage: uv run scripts/measure_detection.py [damages for each sample and kind, default 40]

Needs `cargo build --release --workspace` first. Damage that leaves every frame decoded by ffmpeg unchanged is not
counted, because nothing was lost. Writes docs/results/DETECTION.md; the same seed gives the same table.
"""

import random
import subprocess
import sys
from collections import Counter, defaultdict
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
VIDIA = ROOT.parent / "target" / "release" / "vidia"
CORPUS = ROOT / "tests" / "corpus"
SCRATCH = ROOT / "tmp" / "detection"
RESULT = ROOT / "docs" / "results" / "DETECTION.md"
FOLDERS = (
    "h264",
    "hevc",
    "vp9",
    "av1",
    "vp8",
    "mjpeg",
    "mpeg4",
    "h263",
    "msmpeg4",
    "mpeg2",
    "mpeg1",
    "mpegts",
    "mpegps",
    "flv",
    "asf",
    "ogg",
    "ffv1",
    "prores",
    "dnxhd",
    "dv",
)
TIMEOUT_SECONDS = 120
EXIT_INTACT = 0
EXIT_DAMAGED = 1
FIELD_SIZE, FIELD_OFFSET = 3, 4


def flip_bit(data: bytearray, start: int, end: int, rng: random.Random) -> None:
    data[rng.randrange(start, end)] ^= 1 << rng.randrange(8)


def overwrite(length: int, *, zeros: bool) -> Callable[[bytearray, int, int, random.Random], None]:
    def damage(data: bytearray, start: int, end: int, rng: random.Random) -> None:
        at = rng.randrange(start, end)
        stop = min(at + length, end)
        data[at:stop] = bytes(stop - at) if zeros else rng.randbytes(stop - at)

    return damage


KINDS = {
    "one bit": flip_bit,
    "8 random bytes": overwrite(8, zeros=False),
    "64 random bytes": overwrite(64, zeros=False),
    "512 zeros": overwrite(512, zeros=True),
}


def ffmpeg(path: Path) -> tuple[str, bool]:
    """Digest of all frames and whether anything was reported."""
    command = ["ffmpeg", "-v", "error", "-threads", "1", "-i", str(path), "-map", "0:v:0"]
    command += ["-fps_mode", "passthrough", "-f", "framemd5", "-"]
    result = subprocess.run(command, capture_output=True, timeout=TIMEOUT_SECONDS, check=False)
    lines = [line.split(b",")[-1] for line in result.stdout.splitlines() if not line.startswith(b"#")]
    return b"\n".join(lines).decode(), bool(result.stderr)


def vidia(path: Path) -> int:
    command = [str(VIDIA), "check", "--threads", "1", str(path)]
    return subprocess.run(command, capture_output=True, timeout=TIMEOUT_SECONDS, check=False).returncode


def video_ranges(sample: Path) -> list[tuple[int, int]]:
    packets = [line.split("\t") for line in Path(f"{sample}.packets").read_text().splitlines()]
    # the first track of a sample is its video
    video = [fields for fields in packets if fields[0] == packets[0][0]]
    # MPEG-TS, MPEG-PS and Ogg: the place is that of the header before the packet, known only for the first one behind it
    placed = [fields for fields in video if fields[FIELD_OFFSET] != "-"]
    ranges = [(int(fields[FIELD_OFFSET]), int(fields[FIELD_SIZE])) for fields in placed]
    return [(offset, offset + size) for offset, size in ranges if size > 0]


def measure(task: tuple[Path, str, int, str]) -> tuple[str, str, str]:
    sample, kind, seed, expected = task
    rng = random.Random(f"{sample.name} {kind} {seed}")
    data = bytearray(sample.read_bytes())
    KINDS[kind](data, *rng.choice(video_ranges(sample)), rng)
    damaged = SCRATCH / f"{sample.stem}_{kind.replace(' ', '_')}_{seed}{sample.suffix}"
    damaged.write_bytes(data)
    digest, reported = ffmpeg(damaged)
    code = vidia(damaged)
    if digest == expected and not reported:
        outcome = "harmless" if code == EXIT_INTACT else "harmless, vidia reports"
    else:
        by_vidia = {EXIT_INTACT: "missed", EXIT_DAMAGED: "found"}.get(code, "unsupported")
        outcome = f"{by_vidia}/{'found' if reported else 'missed'}"
    # files that only ffmpeg finds stay for a closer look
    if outcome not in {"missed/found", "unsupported/found"}:
        damaged.unlink()
    return f"{sample.parent.name}/{sample.stem}", kind, outcome


def percent(part: int, whole: int) -> str:
    return f"{100 * part / whole:.1f}%" if whole else "-"


def table(title: str, groups: dict[str, Counter[str]]) -> list[str]:
    lines = [f"| {title} | damaged | vidia | ffmpeg | only vidia | only ffmpeg |", "|---|---|---|---|---|---|"]
    for name, outcomes in groups.items():
        real = {outcome: count for outcome, count in outcomes.items() if "/" in outcome}
        total = sum(real.values())
        mine = sum(count for outcome, count in real.items() if outcome.startswith("found"))
        theirs = sum(count for outcome, count in real.items() if outcome.endswith("/found"))
        only_mine = real.get("found/missed", 0)
        only_theirs = theirs - real.get("found/found", 0)
        cells = [name, str(total), percent(mine, total), percent(theirs, total), str(only_mine), str(only_theirs)]
        lines.append(f"| {' | '.join(cells)} |")
    return lines


def main() -> None:
    repeats = int(sys.argv[1]) if len(sys.argv) > 1 else 40
    SCRATCH.mkdir(parents=True, exist_ok=True)
    samples = sorted(
        Path(str(path)[: -len(".packets")]) for name in FOLDERS for path in CORPUS.glob(f"{name}/*.packets")
    )
    with ThreadPoolExecutor() as pool:
        expected = dict(zip(samples, (digest for digest, _ in pool.map(ffmpeg, samples)), strict=True))
        tasks = [
            (sample, kind, seed, expected[sample]) for sample in samples for kind in KINDS for seed in range(repeats)
        ]
        results = list(pool.map(measure, tasks))
    by_kind: dict[str, Counter[str]] = defaultdict(Counter)
    by_sample: dict[str, Counter[str]] = defaultdict(Counter)
    for name, kind, outcome in results:
        for groups, key in ((by_kind, f"{name.split('/')[0]}, {kind}"), (by_sample, name)):
            groups[key][outcome] += 1
    totals = Counter(outcome for _, _, outcome in results)
    intro = "Written by `uv run scripts/measure_detection.py`: seeded damage inside the video packets of the generated "
    intro += (
        f"samples, {repeats} times for each sample and kind. Damage counts when ffmpeg decodes other frames than from "
    )
    intro += 'the healthy file or reports an error. "ffmpeg" found it when `ffmpeg -v error` printed anything.'
    alarms = totals["harmless, vidia reports"]
    effectless = f"Damage without any effect: {totals['harmless'] + alarms} files, {alarms} of them reported by vidia."
    lines = [
        "# Detection of damage",
        "",
        intro,
        "",
        effectless,
        "",
        *table("codec and damage", by_kind),
        "",
        *table("sample", by_sample),
        "",
    ]
    RESULT.parent.mkdir(parents=True, exist_ok=True)
    RESULT.write_text("\n".join(lines))
    sys.stdout.write("\n".join(lines))


if __name__ == "__main__":
    main()
