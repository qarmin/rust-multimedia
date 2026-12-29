"""Cut files at random places and compare the results with the old files through ffmpeg.

Usage: uv run scripts/check_cuts.py [--cuts N] [--parts N] [--start before] [--into .mkv] [--seed N] <file ...>
       uv run scripts/check_cuts.py --join <file ...>

Without --join `vidia trim` keeps some random parts of each file; every picture and every packet of sound of the new file
has to be in the old one and, when only one part is kept, moved by the same time as all others, `vidia check` has to like
it and ffmpeg must not complain about anything new. With --join
`vidia split` cuts each file at two places and `vidia join` puts it together again, which has to give all of the old
pictures. Needs `cargo build --release --workspace` first; VIDIA_BINARY names another build.

Not everything listed as BAD is a fault of vidia: ffmpeg guesses times that a file does not tell, and pictures in front of
the first key picture are left out on purpose. Uncompressed sound may be cut within a packet.
"""

import argparse
import json
import os
import random
import re
import subprocess
import tempfile
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
VIDIA = Path(os.environ.get("VIDIA_BINARY", ROOT.parent / "target" / "release" / "vidia"))
SCRATCH = ROOT / "tmp" / "test_out"
JOBS = 4
LONGEST_SECONDS = 300.0
SHORTEST_PART = 0.001
TIME_FIELD = 2
DIGEST_FIELD = 5
TIME_BASE = re.compile(r"#tb \d+: (\d+)/(\d+)")
# Matroska rounds to milliseconds, and frames of sound may begin inside of the packets of other containers
MOST_APART = 0.03


@dataclass
class Content:
    pictures: list[str]
    sound: list[str]
    warnings: list[str]
    # seconds of the pictures and of the packets of sound
    times: tuple[list[float], list[float]]


@dataclass
class Digests:
    values: list[str]
    times: list[float]
    warnings: list[str]


@dataclass
class Result:
    path: Path
    problems: list[str] = field(default_factory=list)
    notes: str = ""

    def line(self) -> str:
        return f"{'BAD' if self.problems else 'ok '} {self.path} {self.notes} {'; '.join(self.problems)}".rstrip()


def run(*command: str | Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(list(map(str, command)), capture_output=True, text=True, errors="replace", check=False)


def digests(path: Path, stream: str, *options: str) -> Digests:
    command = ["ffmpeg", "-v", "warning", "-i", str(path), "-map", f"0:{stream}?", *options]
    result = run(*command, "-f", "framehash", "-hash", "md5", "-")
    lines = [line.split(",") for line in result.stdout.splitlines() if line and not line.startswith("#")]
    base = TIME_BASE.search(result.stdout)
    tick = int(base[1]) / int(base[2]) if base else 1.0
    return Digests(
        [fields[DIGEST_FIELD].strip() for fields in lines],
        [int(fields[TIME_FIELD]) * tick for fields in lines],
        result.stderr.splitlines(),
    )


def has_sound(path: Path) -> bool:
    command = ["ffprobe", "-v", "error", "-select_streams", "a:0", "-show_entries", "stream=index", "-of", "csv=p=0"]
    return bool(run(*command, path).stdout.strip())


def content(path: Path) -> Content:
    pictures = digests(path, "v:0", "-fps_mode", "passthrough")
    sound = digests(path, "a:0", "-c", "copy") if has_sound(path) else Digests([], [], [])
    return Content(pictures.values, sound.values, pictures.warnings, (pictures.times, sound.times))


def duration(path: Path) -> float:
    probe = run(VIDIA, "probe", "--json", path)
    if probe.returncode:
        return 0.0
    return json.loads(probe.stdout).get("duration") or 0.0


def new_warnings(old: Content, new: Content) -> list[str]:
    def shape(line: str) -> str:
        return re.sub(r"0x[0-9a-f]+|\d+", "#", line)

    known = {shape(line) for line in old.warnings}
    return [f"ffmpeg: {line}" for line in new.warnings if shape(line) not in known][:1]


def out_of_step(old: Content, new: Content) -> list[str]:
    """By how much some pictures and packets of sound that are only once in each file were moved further than others."""
    shifts: list[float] = []
    for before, after, old_times, new_times in zip(
        (old.pictures, old.sound), (new.pictures, new.sound), old.times, new.times, strict=True
    ):
        known, found = Counter(before), Counter(after)
        places = {value: time for value, time in zip(before, old_times, strict=True) if known[value] == 1}
        pairs = zip(after, new_times, strict=True)
        shifts += [time - places[value] for value, time in pairs if value in places and found[value] == 1]
    apart = max(shifts, default=0.0) - min(shifts, default=0.0)
    return [f"up to {apart:.3f} s out of step"] if apart > MOST_APART else []


def judge(old_path: Path, new_path: Path) -> list[str]:
    report = run(VIDIA, "check", new_path)
    if report.returncode and not run(VIDIA, "check", old_path).returncode:
        return ["check: " + " | ".join(report.stdout.splitlines()[:3])]
    return []


def is_refused(process: subprocess.CompletedProcess[str]) -> bool:
    return "unsupported" in process.stderr


def cut(path: Path, old: Content, seconds: float, dice: random.Random, args: argparse.Namespace) -> Result:
    places = sorted(dice.uniform(0, seconds) for _ in range(2 * args.parts))
    pairs = zip(places[::2], places[1::2], strict=True)
    keep = ",".join(f"{start:.3f}-{end:.3f}" for start, end in pairs if end - start > SHORTEST_PART)
    result = Result(path, notes=keep or "no part is long enough")
    if not keep:
        return result
    with tempfile.TemporaryDirectory(dir=SCRATCH) as directory:
        target = Path(directory) / f"cut{args.into or path.suffix}"
        process = run(VIDIA, "trim", path, "--output", target, "--keep", keep, "--start", args.start)
        if process.returncode:
            if not is_refused(process):
                result.problems.append(process.stderr.strip())
            result.notes += " refused"
            return result
        new = content(target)
        result.problems += judge(path, target)
    result.notes += f" {len(new.pictures)} pictures, {len(new.sound)} packets of sound"
    if foreign := Counter(new.pictures) - Counter(old.pictures):
        result.problems.append(f"{foreign.total()} pictures differ")
    if old.pictures and not new.pictures:
        result.problems.append("no pictures")
    if foreign := Counter(new.sound) - Counter(old.sound):
        result.problems.append(f"{foreign.total()} packets of sound differ")
    if args.parts == 1:
        result.problems += out_of_step(old, new)
    result.problems += new_warnings(old, new)
    return result


def split_and_join(path: Path, old: Content, seconds: float, dice: random.Random) -> Result:
    at = ",".join(f"{place:.3f}" for place in sorted(dice.uniform(0, seconds) for _ in range(2)))
    result = Result(path, notes=at)
    with tempfile.TemporaryDirectory(dir=SCRATCH) as directory:
        joined = Path(directory) / f"joined{path.suffix}"
        process = run(VIDIA, "split", path, "--output", Path(directory) / f"piece{path.suffix}", "--at", at)
        if not process.returncode:
            process = run(VIDIA, "join", *sorted(Path(directory).glob("piece*")), "--output", joined)
        if process.returncode:
            if not is_refused(process):
                result.problems.append(process.stderr.strip())
            result.notes += " refused"
            return result
        new = content(joined)
        result.problems += judge(path, joined)
    result.notes += f" {len(new.pictures)} pictures, {len(new.sound)} packets of sound"
    if new.pictures != old.pictures:
        lost = (Counter(old.pictures) - Counter(new.pictures)).total()
        added = (Counter(new.pictures) - Counter(old.pictures)).total()
        result.problems.append(f"{lost} pictures lost, {added} added")
    result.problems += new_warnings(old, new)
    return result


def check(path: Path, args: argparse.Namespace) -> list[Result]:
    seconds = min(duration(path), LONGEST_SECONDS)
    if not seconds:
        return [Result(path, notes="skipped, no duration")]
    old = content(path)
    results = []
    for number in range(args.cuts):
        dice = random.Random(f"{path}{number}{args.seed}")
        if args.join:
            results.append(split_and_join(path, old, seconds, dice))
        else:
            results.append(cut(path, old, seconds, dice, args))
    return results


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--cuts", type=int, default=2, help="for each file")
    parser.add_argument("--parts", type=int, default=1, help="kept by each cut")
    parser.add_argument("--start", default="before", help="as for vidia trim")
    parser.add_argument("--into", default="", help="suffix of another container")
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--join", action="store_true")
    parser.add_argument("files", nargs="+", type=Path)
    args = parser.parse_args()
    SCRATCH.mkdir(parents=True, exist_ok=True)
    count = bad = 0
    with ThreadPoolExecutor(JOBS) as pool:
        for results in pool.map(lambda path: check(path, args), args.files):
            for result in results:
                count += 1
                bad += bool(result.problems)
                print(result.line(), flush=True)
    print(f"{count} cuts, {bad} bad")


if __name__ == "__main__":
    main()
