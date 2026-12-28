"""Decode files with the graphics card and without it and compare the MD5 of every frame.

Usage: uv run scripts/compare_hardware.py [--device NAME] [--jobs COUNT] <file or directory ...>

Prints one line for each file whose frames differ, then the reasons for which the graphics card refused files, with a
count, and totals. A file that only the software decoded still has to have the same frames. `just compare-hardware`
builds the program first; WIDOE_BINARY names another build. Damaged files are of no use here: drivers conceal damage in
their own ways.
"""

import argparse
import os
import re
import subprocess
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WIDOE = Path(os.environ.get("WIDOE_BINARY", ROOT.parent / "target" / "hardware" / "release" / "widoe"))
TIMEOUT_SECONDS = 300
JOBS = 3
# what ffmpeg made of the samples of tests/corpus, and what conformance streams bring with them
NO_VIDEOS = {".packets", ".frames", ".blocks", ".md5", ".yuv", ".qcif", ".txt"}
DECODED = "decoded with "
REFUSED = "decoded without the graphics card: "


@dataclass(frozen=True)
class Outcome:
    verdict: str
    # why the graphics card was not used, or empty
    refusal: str
    details: str


def decode(path: Path, *options: str) -> tuple[int, list[str], list[str]]:
    command = [str(WIDOE), "decode", *options, str(path)]
    result = subprocess.run(
        command, capture_output=True, text=True, errors="replace", timeout=TIMEOUT_SECONDS, check=False
    )
    return result.returncode, result.stdout.splitlines(), result.stderr.splitlines()


def compare(path: Path, device: str) -> Outcome:
    try:
        with ThreadPoolExecutor(1) as pool:
            software = pool.submit(decode, path)
            status, actual, messages = decode(path, f"--hardware={device}")
            _, expected, complaints = software.result()
        if not expected:
            return Outcome("nothing decoded without hardware", "", "")
    except subprocess.TimeoutExpired as error:
        return Outcome("timeout", "", f"{path}: {error}")
    refusal = next((line.removeprefix(REFUSED) for line in messages if line.startswith(REFUSED)), "")
    who = "software" if refusal else "hardware"
    if status < 0 or not any(line.startswith((DECODED, REFUSED)) for line in messages):
        return Outcome("crash", refusal, f"{path}: status {status}, {messages[-1:]}")
    if expected == actual:
        return Outcome(f"equal, by {who}", refusal, "")
    wrong = [number for number, pair in enumerate(zip(expected, actual, strict=False)) if pair[0] != pair[1]]
    details = f"{path}: by {who}, {len(expected)} frames wanted, {len(actual)} decoded, {len(wrong)} differ"
    details += f" from number {wrong[0]} on" if wrong else ""
    details += f", {len(complaints)} complaints of the software" if complaints else ""
    return Outcome(f"different, by {who}", refusal, details)


def main() -> None:
    parser = argparse.ArgumentParser(description=(__doc__ or "").splitlines()[0])
    parser.add_argument("--device", default="vaapi", help="a name that `widoe hardware` prints")
    parser.add_argument("--jobs", type=int, default=JOBS, help="files at once, each takes two processes")
    parser.add_argument("paths", nargs="+", type=Path)
    arguments = parser.parse_args()
    files: list[Path] = []
    for path in arguments.paths:
        files += sorted(file for file in path.rglob("*") if file.is_file()) if path.is_dir() else [path]
    files = [file for file in files if file.suffix.lower() not in NO_VIDEOS]
    verdicts: Counter[str] = Counter()
    refusals: Counter[str] = Counter()
    with ThreadPoolExecutor(arguments.jobs) as pool:
        for outcome in pool.map(lambda file: compare(file, arguments.device), files):
            verdicts[outcome.verdict] += 1
            if outcome.refusal:
                refusals[re.sub(r"\d+x\d+", "WxH", outcome.refusal)] += 1
            if outcome.details:
                print(f"{outcome.verdict}: {outcome.details}", flush=True)
    for reason, count in refusals.most_common():
        print(f"{count} refused: {reason}")
    print(", ".join(f"{verdict}: {count}" for verdict, count in sorted(verdicts.items())))
    if any(not verdict.startswith(("equal", "nothing")) for verdict in verdicts):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
