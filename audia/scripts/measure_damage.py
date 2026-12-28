"""Damage files of the large corpus, then measure who notices it and how much of the sound a repair gives back.

Usage: uv run scripts/measure_damage.py [--repeats N] [part of the name of a format ...]

Takes one file of every format that audia reads. The same places are damaged in every run. Writes docs/results/DAMAGE.md when all formats are measured. Files whose repaired version still has damage stay in `tmp/damage/`.
"""

import argparse
import random
import re
import shutil
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from itertools import groupby
from statistics import fmean

import numpy as np
from large_corpus import FORMATS, CorpusFile, Format, files_of, generate
from programs import (
    EXIT_DAMAGED,
    EXIT_GOOD,
    EXIT_UNSUPPORTED,
    ROOT,
    Samples,
    audia,
    build_audia,
    decode_with_ffmpeg,
    floats,
)

RESULT = ROOT / "docs" / "results" / "DAMAGE.md"
SCRATCH = ROOT / "tmp" / "damage"
PREFERRED_RATE, PREFERRED_LAYOUT = 44100, "stereo"
BLOCK = 256
HEADER_BYTES = 64
SILENCE = 1e-4
MAX_PADDING = 4000
ENDING = 8000
"""Samples at the end by which the place of the sound is found."""
LARGEST_NOISE = 10 ** (-30 / 10)
"""Of the energy of a block, for lossy sound."""

INTRO = """# Damage

Written by `just damage`: one file of every format with 2.5 seconds of stereo, damaged {repeats} times in each way at random places that are the same in every run. Everything is decoded by ffmpeg, so that the numbers do not depend on the decoders of audia.

- "damaged": files that ffmpeg decodes to another sound than before, or not without a message. The others are left out.
- "audia", "ffmpeg": who finds the damage, `audia check` or `ffmpeg -v error` by any message.
- "sound before", "sound after": share of the sound that is right and at its right time, counted from the start or from the end, played as it is and after `audia repair`; silent places are left out. What `check` does not find is not repaired and counts unchanged.
- "still bad": repaired files about which one of the two programs still complains, and damage that was found but gave no new file.

The file of Ogg Vorbis is so short that a quarter of it are headers, without which nothing can be played, and that every page holds a second of sound.

Bytes of plain PCM carry no checksum, so a change inside of the sound cannot be found by anybody.

"""
ADDRESS = re.compile(r"0x[0-9a-f]+")
# ffmpeg about the padding behind a silent packet of ALAC, whose sound it plays, and about its own last samples of Opus, also in cut files without any damage.
HARMLESS = re.compile(r" bits left$|invalid, non monotonically increasing dts to muxer")
HEAD = "| damage | damaged | audia | ffmpeg | sound before | sound after | still bad |\n|---|---|---|---|---|---|---|"

type Damage = Callable[[bytearray, random.Random], None]


def flip_bit(data: bytearray, rng: random.Random) -> None:
    data[rng.randrange(len(data))] ^= 1 << rng.randrange(8)


def overwrite(length: int, *, zeros: bool) -> Damage:
    def damage(data: bytearray, rng: random.Random) -> None:
        start = rng.randrange(len(data) - length)
        data[start : start + length] = bytes(length) if zeros else rng.randbytes(length)

    return damage


def cut_out(data: bytearray, rng: random.Random) -> None:
    length = min(rng.randrange(1000, 5000), len(data) // 4)
    start = rng.randrange(len(data) - length)
    del data[start : start + length]


def cut_off_end(data: bytearray, rng: random.Random) -> None:
    del data[rng.randrange(len(data) // 4, len(data)) :]


def cut_off_start(data: bytearray, rng: random.Random) -> None:
    del data[: rng.randrange(1, len(data) // 4)]


def damage_header(data: bytearray, rng: random.Random) -> None:
    data[rng.randrange(HEADER_BYTES)] = rng.randrange(256)


KINDS: dict[str, Damage] = {
    "one bit": flip_bit,
    "16 random bytes": overwrite(16, zeros=False),
    "1000 zeros": overwrite(1000, zeros=True),
    "1000 to 5000 bytes missing": cut_out,
    "end missing": cut_off_end,
    "start missing": cut_off_start,
    "a byte of the first 64": damage_header,
}


@dataclass(frozen=True)
class Task:
    file: CorpusFile
    kind: str
    seed: int
    original: Samples
    usual_messages: frozenset[str]
    """What ffmpeg says about the file before it is damaged."""


@dataclass(frozen=True)
class Result:
    task: Task
    has_effect: bool
    is_found: bool
    is_seen_by_ffmpeg: bool
    before: float
    after: float
    is_still_bad: bool


def share_of_right_sound(original: Samples, played: Samples, is_lossy: bool) -> float:
    """Of sound that starts when the original does, or ends with it when its start is lost."""
    padding = padding_behind_end(original, played) if is_lossy else 0
    ending = played[: len(played) - padding]
    late = np.zeros_like(original)
    common = min(len(original), len(ending))
    late[len(original) - common :] = ending[len(ending) - common :]
    return max(share_in_place(original, played, is_lossy), share_in_place(original, late, is_lossy))


def padding_behind_end(original: Samples, played: Samples) -> int:
    """Samples of the encoder at the end, which are only left out when the file still tells how many they are."""
    if len(played) < MAX_PADDING + ENDING or len(original) < ENDING:
        return 0
    ending = original[-ENDING:, 0].astype(np.float64)
    candidates = np.nan_to_num(played[-ENDING - MAX_PADDING :, 0]).astype(np.float64)
    products = np.correlate(candidates, ending, mode="valid")
    energies = np.convolve(candidates**2, np.ones(ENDING), mode="valid")
    return MAX_PADDING - int(np.argmin(energies - 2 * products))


def share_in_place(original: Samples, played: Samples, is_lossy: bool) -> float:
    blocks = len(original) // BLOCK
    padded = np.zeros_like(original[: blocks * BLOCK])
    common = min(len(padded), len(played))
    padded[:common] = played[:common]
    shape = (blocks, BLOCK * original.shape[1])
    expected = original[: blocks * BLOCK].reshape(shape).astype(np.float64)
    noise = np.sum((np.nan_to_num(padded).reshape(shape) - expected) ** 2, axis=1)
    energy = np.sum(expected**2, axis=1)
    is_audible = energy > SILENCE**2 * shape[1]
    is_right = noise <= energy * LARGEST_NOISE if is_lossy else noise == 0
    return float(np.mean(is_right[is_audible]))


def measure(task: Task) -> Result:
    path = task.file.path
    rng = random.Random(f"{task.file.format.name} {task.kind} {task.seed}")
    data = bytearray(path.read_bytes())
    KINDS[task.kind](data, rng)
    name = f"{path.parent.name}_{task.kind.replace(' ', '_')}_{task.seed}"
    damaged = SCRATCH / f"{name}{path.suffix}"
    repaired = SCRATCH / f"{name}.repaired{path.suffix}"
    damaged.write_bytes(data)

    def play(what: str) -> tuple[Samples, str]:
        samples, message = floats(decode_with_ffmpeg(SCRATCH / what, "f32le"), task.file.channels)
        lines = (line for line in message.splitlines() if ADDRESS.sub("", line) not in task.usual_messages)
        return samples, "\n".join(lines)

    played, message = play(damaged.name)
    has_effect = bool(message) or not np.array_equal(played, task.original)
    before = after = share_of_right_sound(task.original, played, task.file.format.is_lossy)
    checked = audia("check", damaged).returncode
    is_found = checked == EXIT_DAMAGED
    is_still_bad = False
    if is_found:
        audia("repair", damaged)
        is_still_bad = not repaired.exists()
        if repaired.exists():
            played, still = play(repaired.name)
            still = "".join(line for line in still.splitlines() if not HARMLESS.search(line))
            after = share_of_right_sound(task.original, played, task.file.format.is_lossy)
            is_still_bad = bool(still) or audia("check", repaired).returncode != EXIT_GOOD
    if not is_still_bad:
        damaged.unlink()
        repaired.unlink(missing_ok=True)
    return Result(task, has_effect, is_found, bool(message), before, after, is_still_bad)


def percent(values: list[bool] | list[float]) -> str:
    return f"{100 * fmean(values):.0f}%"


def row(kind: str, results: list[Result]) -> str:
    real = [result for result in results if result.has_effect]
    if not real:
        return f"| {kind} | 0 | | | | | |"
    cells = [
        percent([result.is_found for result in real]),
        percent([result.is_seen_by_ffmpeg for result in real]),
        percent([result.before for result in real]),
        percent([result.after for result in real]),
        str(sum(result.is_still_bad for result in real)),
    ]
    return f"| {kind} | {len(real)} | {' | '.join(cells)} |"


def representative(sound_format: Format) -> CorpusFile | None:
    """The first setting that audia reads, preferably in the usual rate and with two channels."""
    files = [file for file in files_of(sound_format) if file.path.exists()]
    files.sort(key=lambda file: (file.rate != PREFERRED_RATE, file.layout != PREFERRED_LAYOUT))
    if not files or audia("check", files[0].path).returncode == EXIT_UNSUPPORTED:
        return None
    return files[0]


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--repeats", type=int, default=25)
    parser.add_argument("formats", nargs="*")
    arguments = parser.parse_args()
    filters: list[str] = arguments.formats
    formats = [chosen for chosen in FORMATS if not filters or any(part in chosen.name for part in filters)]
    build_audia()
    generate(formats)
    shutil.rmtree(SCRATCH, ignore_errors=True)
    SCRATCH.mkdir(parents=True)
    files = [file for chosen in formats if (file := representative(chosen))]
    originals = [floats(decode_with_ffmpeg(file.path, "f32le"), file.channels) for file in files]
    tasks = [
        Task(file, kind, seed, original, frozenset(ADDRESS.sub("", line) for line in message.splitlines()))
        for file, (original, message) in zip(files, originals, strict=True)
        for kind in KINDS
        for seed in range(arguments.repeats)
    ]
    with ThreadPoolExecutor() as pool:
        results = list(pool.map(measure, tasks))
    sections = []
    for name, of_format in groupby(results, lambda result: result.task.file.format.name):
        rows = [row(kind, list(group)) for kind, group in groupby(of_format, lambda result: result.task.kind)]
        sections.append("\n".join([f"## {name}", "", HEAD, *rows, ""]))
    alarms = sum(result.is_found and not result.has_effect for result in results)
    harmless = sum(not result.has_effect for result in results)
    sections.append(f"Changes without any effect on ffmpeg: {harmless}, {alarms} of them are reported by audia.\n")
    text = "\n".join(sections)
    print(text)
    if not filters:
        RESULT.write_text(INTRO.format(repeats=arguments.repeats) + text)


if __name__ == "__main__":
    main()
