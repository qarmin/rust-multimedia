"""Measures how well fingerprints tell the same sound from another one, next to rusty-chromaprint with `preset_test1`.

Takes every file in `tmp/similar/originals/` (any music at hand) and some made up pieces, makes copies of them in other formats, cut, louder and with other sound around, and compares all pairs. The table goes to `docs/results/SIMILAR.md`.
"""

import json
import re
import shutil
import statistics
import subprocess
from collections import defaultdict
from collections.abc import Iterator
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from programs import ROOT

FOLDER = ROOT / "tmp" / "similar"
ORIGINALS = FOLDER / "originals"
COPIES = FOLDER / "copies"
PAIRS = FOLDER / "pairs.jsonl"
RESULTS = ROOT / "docs" / "results" / "SIMILAR.md"
BENCH = ROOT / "bench"
TARGET = ROOT / "target" / "bench"
JOBS = 5
EXCERPT = 15.0
AROUND = 30.0
SILENCE = 40.0

MADE_UP = "made_up_"
DEFAULT_LIMIT = 9.5
"""Of `CompareOptions`."""
MAX_SCORE = 10.0
"""Below it a segment of rusty-chromaprint counts; more only adds wrong ones."""
SHORTEST_PART = 5.0
WHOLE = 0.8
"""Share that makes a file the same as another one or a part of it, as in `RelationLimits`."""

INTRO = """# Similar sound

Written by `just similar`: how well fingerprints tell the same sound from another one. {originals} pieces ({made_up} made up melodies, the others are music and films that lie in `tmp/similar/originals/`) are compared with copies in other formats, cut, louder and with other sound around them, and with each other. "Right" is the number of pairs with the verdict of `Shared::relation` that belongs to the kind in front of the colon, with the default limits of `CompareOptions` and `RelationLimits`. The share is that of the shorter file which was found in the other one, the difference that of the longest common part in bits of 32, both for the worst tenth of the pairs and for the one in the middle. The columns of rusty-chromaprint are its `preset_test1`, as czkawka uses it, with the same rule for the verdict made of its segments of at least {shortest:.0f} s and a score below {score:.0f}.

| pair | pairs | right | share | difference | right, rusty-chromaprint | share |
|---|---|---|---|---|---|---|
"""

type Command = list[str]
type Pair = dict[str, Any]


@dataclass(frozen=True)
class Original:
    path: Path
    seconds: float
    loudness: float
    """Mean level in dB."""


def ffmpeg(command: Command, target: Path) -> None:
    if not target.exists():
        subprocess.run(["ffmpeg", "-v", "error", "-y", *command, str(target)], check=True, stdin=subprocess.DEVNULL)


def made_up() -> None:
    """Melodies of different notes, tempo and instruments, because real music is not part of the repository."""
    for number in range(6):
        beat = 0.21 + 0.045 * number
        root = 110 * 2 ** (number * 5 % 12 / 12)
        steps = f"mod(floor(t/{beat})*{number * 2 + 3}+floor(t/{beat * 8:.3f})*{number + 2},13)"
        tone = f"sin(2*PI*{root:.3f}*pow(2,{steps}/12)*mod(t,{beat}))"
        low = f"sin(2*PI*{root / 2:.3f}*pow(2,mod(floor(t/{beat * 4:.3f})*{number + 5},12)/12)*t)"
        stroke = f"exp(-30*mod(t,{beat * 2:.3f}))*(2*random({number})-1)"
        sound = f"0.3*exp(-4*mod(t,{beat}))*{tone}+0.2*{low}+0.1*{stroke}"
        ffmpeg(
            ["-f", "lavfi", "-i", f"aevalsrc='{sound}':s=44100:d={50 + 10 * number}"],
            ORIGINALS / f"{MADE_UP}{number}.flac",
        )


def original(path: Path) -> Original:
    command = ["ffmpeg", "-i", str(path), "-map", "0:a:0", "-af", "volumedetect", "-f", "null", "-"]
    output = subprocess.run(command, capture_output=True, text=True, check=True).stderr
    level = re.search(r"mean_volume: (\S+) dB", output)
    length = re.search(r"Duration: (\d+):(\d+):([\d.]+)", output)
    if not level or not length:
        raise RuntimeError(path)
    hours, minutes, seconds = map(float, length.groups())
    return Original(path, (hours * 60 + minutes) * 60 + seconds, float(level[1]))


def copies(sound: Original, other: Original) -> Iterator[tuple[str, Command, str]]:
    """Kind, arguments of ffmpeg and ending of every copy of a sound; `other` is another one that comes around or over it."""
    whole = ["-i", str(sound.path)]
    both = [*whole, "-i", str(other.path)]
    yield "same: MP3 64 kbit/s", [*whole, "-c:a", "libmp3lame", "-b:a", "64k"], "mp3"
    yield "same: AAC 96 kbit/s", [*whole, "-c:a", "aac", "-b:a", "96k"], "m4a"
    yield "same: Opus 24 kbit/s", [*whole, "-ar", "48000", "-c:a", "libopus", "-b:a", "24k"], "opus"
    yield "same: MP3 24 kbit/s, mono, 22 kHz", [*whole, "-ac", "1", "-ar", "22050", "-b:a", "24k"], "mp3"
    yield "same: mono, 8 kHz", [*whole, "-ac", "1", "-ar", "8000", "-c:a", "pcm_s16le"], "wav"
    yield "same: 12 dB louder, clipped", [*whole, "-af", "volume=12dB", "-b:a", "128k"], "mp3"
    yield "same: 25 dB quieter", [*whole, "-af", "volume=-25dB", "-b:a", "128k"], "mp3"
    yield "same: more bass and treble", [*whole, "-af", "bass=g=8,treble=g=6", "-b:a", "128k"], "mp3"
    trimmed = ["-ss", f"{sound.seconds * 0.03:.2f}", *whole, "-t", f"{sound.seconds * 0.94:.2f}"]
    yield "same: 3 % less at both ends", [*trimmed, "-b:a", "128k"], "mp3"
    for quieter in (20, 12, 6):
        change = sound.loudness - quieter - other.loudness
        mix = f"[1:a]volume={change}dB[b];[0:a][b]amix=duration=first:normalize=0"
        yield f"same: other sound over it, {quieter} dB quieter", [*both, "-filter_complex", mix, "-b:a", "128k"], "mp3"
    start = ["-ss", f"{sound.seconds * 0.4:.2f}", *whole]
    yield "contained: without the first 40 %", [*start, "-b:a", "128k"], "mp3"
    yield "contained: without the last 40 %", [*whole, "-t", f"{sound.seconds * 0.6:.2f}", "-b:a", "128k"], "mp3"
    middle = ["-ss", f"{sound.seconds * 0.3:.2f}", *whole, "-t", f"{EXCERPT}"]
    yield f"contained: {EXCERPT:.0f} s of the middle", [*middle, "-b:a", "128k"], "mp3"
    around = f"[1:a]atrim=0:{AROUND},asplit[a][c];[a][0:a][c]concat=n=3:v=0:a=1"
    yield "contained: other sound around", [*both, "-filter_complex", around, "-b:a", "128k"], "mp3"
    half = f"[0:a]atrim=0:{sound.seconds / 2:.2f}[a];[1:a]atrim=0:{sound.seconds / 2:.2f}[b];[a][b]concat=n=2:v=0:a=1"
    yield "part: half of it, then other sound", [*both, "-filter_complex", half, "-b:a", "128k"], "mp3"
    intro = f"[0:a]atrim=5:{5 + EXCERPT}[a];[a][1:a]concat=n=2:v=0:a=1"
    yield f"part: {EXCERPT:.0f} s in front of another sound", [*both, "-filter_complex", intro, "-b:a", "128k"], "mp3"


def with_silence(sound: Original) -> Command:
    """Two pieces of a sound far from each other in time, so that most of the file is silence."""
    cut = f"[0:a]atrim=0:10,asplit[a][b];[b]areverse[b];anullsrc=r=44100:cl=stereo,atrim=0:{SILENCE}[s];[a][s][b]concat=n=3:v=0:a=1"
    return ["-i", str(sound.path), "-filter_complex", cut, "-b:a", "128k"]


def pairs(sounds: list[Original]) -> list[tuple[str, Path, Path]]:
    jobs: list[tuple[Command, Path]] = []
    found: list[tuple[str, Path, Path]] = []
    for number, sound in enumerate(sounds):
        other = sounds[(number + 7) % len(sounds)]
        for index, (kind, command, ending) in enumerate(copies(sound, other)):
            target = COPIES / f"{sound.path.stem}.{index:02}.{ending}"
            jobs.append((command, target))
            found.append((kind, sound.path, target))
        found.extend(("different: two pieces", sound.path, another.path) for another in sounds[number + 1 :])
        quiet = [COPIES / f"{one.path.stem}.silence.mp3" for one in (sound, other)]
        jobs.append((with_silence(sound), quiet[0]))
        found.append(("different: a long silence in both", quiet[0], quiet[1]))
        # The same worst format of both, so that not only the sound but also its damage is alike.
        low = [COPIES / f"{one.path.stem}.03.mp3" for one in (sound, other)]
        found.append(("different: both as MP3 with 24 kbit/s", low[0], low[1]))
    with ThreadPoolExecutor(JOBS) as pool:
        list(pool.map(lambda job: ffmpeg(*job), jobs))
    return found


EXPECTED = {
    "same": {"Same"},
    "contained": {"FirstContainsSecond", "SecondContainsFirst"},
    "part": {"Overlap"},
    "different": {"Different"},
}


def share(parts: list[list[float]], place: int, seconds: float) -> float:
    """Of a file, places that several parts share counted once."""
    covered = end = 0.0
    for start, length in sorted((part[place], part[2]) for part in parts):
        covered += max(0.0, start + length - max(start, end))
        end = max(end, start + length)
    return covered / seconds if seconds else 0.0


def relation_of_the_other(pair: Pair) -> tuple[str, float]:
    parts = [part for part in pair["theirs"] if part[2] >= SHORTEST_PART and part[3] < MAX_SCORE]
    shares = [share(parts, place, seconds) for place, seconds in enumerate(pair["seconds"])]
    if min(shares) >= WHOLE:
        return "Same", max(shares)
    if max(shares) >= WHOLE:
        return ("SecondContainsFirst" if shares[0] > shares[1] else "FirstContainsSecond"), max(shares)
    return ("Overlap" if parts else "Different"), max(shares)


def row(kind: str, found: list[Pair]) -> str:
    expected = EXPECTED[kind.split(":", maxsplit=1)[0]]
    right = sum(pair["relation"] in expected for pair in found)
    default = [next(one for one in pair["ours"] if one["limit"] == DEFAULT_LIMIT) for pair in found]
    differences = [one["parts"][0][3] for one in default if one["parts"]]
    theirs = [relation_of_the_other(pair) for pair in found]
    wrong_end = kind.startswith("different")

    def worst(values: list[float], *, is_high_bad: bool) -> str:
        if not values:
            return "-"
        ordered = sorted(values, reverse=is_high_bad)
        return f"{ordered[len(ordered) // 10]:.2f} / {statistics.median(ordered):.2f}"

    cells = [
        kind,
        str(len(found)),
        str(right),
        worst([max(one["shared"]) for one in default], is_high_bad=wrong_end),
        worst(differences, is_high_bad=not wrong_end),
        str(sum(relation in expected for relation, _ in theirs)),
        worst([part for _, part in theirs], is_high_bad=wrong_end),
    ]
    return f"| {' | '.join(cells)} |\n"


def main() -> None:
    ORIGINALS.mkdir(parents=True, exist_ok=True)
    shutil.rmtree(COPIES, ignore_errors=True)
    COPIES.mkdir(parents=True)
    made_up()
    with ThreadPoolExecutor(JOBS) as pool:
        sounds = list(pool.map(original, sorted(ORIGINALS.iterdir())))
    lines = "".join(f"{kind}\t{first}\t{second}\n" for kind, first, second in pairs(sounds))
    command = ["cargo", "run", "--release", "-q", "--target-dir", str(TARGET), "--bin", "similar"]
    result = subprocess.run(command, cwd=BENCH, input=lines, stdout=subprocess.PIPE, text=True, check=True)
    PAIRS.write_text(result.stdout)
    found: dict[str, list[Pair]] = defaultdict(list)
    for line in result.stdout.splitlines():
        pair = json.loads(line)
        found[pair["kind"]].append(pair)
    count = sum(sound.path.stem.startswith(MADE_UP) for sound in sounds)
    intro = INTRO.format(originals=len(sounds), made_up=count, shortest=SHORTEST_PART, score=MAX_SCORE)
    order = list(EXPECTED)
    kinds = sorted(found, key=lambda kind: order.index(kind.split(":")[0]))
    RESULTS.write_text(intro + "".join(row(kind, found[kind]) for kind in kinds))


if __name__ == "__main__":
    main()
