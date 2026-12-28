"""Cut files at random places and compare the results with the old files through ffmpeg.

Usage: uv run scripts/check_cuts.py [--cuts N] [--parts N] [--start before] [--seed N] <file ...>
       uv run scripts/check_cuts.py --join <file ...>

Without --join `widoe trim` keeps some random parts of each file; every picture and every packet of sound of the new file
has to be in the old one, `widoe check` has to like it and ffmpeg must not complain about anything new. With --join
`widoe split` cuts each file at two places and `widoe join` puts it together again, which has to give all of the old
pictures. Needs `cargo build --release --workspace` first; WIDOE_BINARY names another build.

Not everything listed as BAD is a fault of widoe: ffmpeg guesses times that a file does not tell, and pictures in front of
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
WIDOE = Path(os.environ.get("WIDOE_BINARY", ROOT.parent / "target" / "release" / "widoe"))
SCRATCH = ROOT / "tmp" / "test_out"
JOBS = 4
LONGEST_SECONDS = 300.0
SHORTEST_PART = 0.001
DIGEST_FIELD = 5


@dataclass
class Content:
    pictures: list[str]
    sound: list[str]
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


def digests(path: Path, stream: str, *options: str) -> tuple[list[str], list[str]]:
    command = ["ffmpeg", "-v", "warning", "-i", str(path), "-map", f"0:{stream}?", *options]
    result = run(*command, "-f", "framehash", "-hash", "md5", "-")
    lines = [line for line in result.stdout.splitlines() if line and not line.startswith("#")]
    return [line.split(",")[DIGEST_FIELD].strip() for line in lines], result.stderr.splitlines()


def has_sound(path: Path) -> bool:
    command = ["ffprobe", "-v", "error", "-select_streams", "a:0", "-show_entries", "stream=index", "-of", "csv=p=0"]
    return bool(run(*command, path).stdout.strip())


def content(path: Path) -> Content:
    pictures, warnings = digests(path, "v:0", "-fps_mode", "passthrough")
    sound = digests(path, "a:0", "-c", "copy")[0] if has_sound(path) else []
    return Content(pictures, sound, warnings)


def duration(path: Path) -> float:
    probe = run(WIDOE, "probe", "--json", path)
    if probe.returncode:
        return 0.0
    return json.loads(probe.stdout).get("duration") or 0.0


def new_warnings(old: Content, new: Content) -> list[str]:
    def shape(line: str) -> str:
        return re.sub(r"0x[0-9a-f]+|\d+", "#", line)

    known = {shape(line) for line in old.warnings}
    return [f"ffmpeg: {line}" for line in new.warnings if shape(line) not in known][:1]


def judge(old_path: Path, new_path: Path) -> list[str]:
    report = run(WIDOE, "check", new_path)
    if report.returncode and not run(WIDOE, "check", old_path).returncode:
        return ["check: " + " | ".join(report.stdout.splitlines()[:3])]
    return []


def is_refused(process: subprocess.CompletedProcess[str]) -> bool:
    return "unsupported" in process.stderr


def cut(path: Path, old: Content, seconds: float, dice: random.Random, args: argparse.Namespace) -> Result:
    places = sorted(dice.uniform(0, seconds) for _ in range(2 * args.parts))
    pairs = zip(places[::2], places[1::2], strict=True)
    keep = ",".join(f"{start:.3f}-{end:.3f}" for start, end in pairs if end - start > SHORTEST_PART)
    result = Result(path, notes=keep)
    with tempfile.TemporaryDirectory(dir=SCRATCH) as directory:
        target = Path(directory) / f"cut{path.suffix}"
        process = run(WIDOE, "trim", path, "--output", target, "--keep", keep, "--start", args.start)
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
    result.problems += new_warnings(old, new)
    return result


def split_and_join(path: Path, old: Content, seconds: float, dice: random.Random) -> Result:
    at = ",".join(f"{place:.3f}" for place in sorted(dice.uniform(0, seconds) for _ in range(2)))
    result = Result(path, notes=at)
    with tempfile.TemporaryDirectory(dir=SCRATCH) as directory:
        joined = Path(directory) / f"joined{path.suffix}"
        process = run(WIDOE, "split", path, "--output", Path(directory) / f"piece{path.suffix}", "--at", at)
        if not process.returncode:
            process = run(WIDOE, "join", *sorted(Path(directory).glob("piece*")), "--output", joined)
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
    parser.add_argument("--start", default="before", help="as for widoe trim")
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
