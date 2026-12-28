"""Decode files with vidia and with ffmpeg and compare the MD5 of every frame.

Usage: uv run scripts/compare_decoding.py <file or directory ...>

Prints one line for each file that differs or that vidia complains about, then totals. Needs `cargo build --release
--workspace` first; VIDIA_BINARY names another build. Meant for conformance streams and other real files, which are not part of the repository.
"""

import json
import os
import subprocess
import sys
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

DEFAULT_BINARY = Path(__file__).resolve().parent.parent.parent / "target" / "release" / "vidia"
VIDIA = Path(os.environ.get("VIDIA_BINARY", DEFAULT_BINARY))
TIMEOUT_SECONDS = 300
# what ffmpeg made of the samples of tests/corpus, kept next to them
EXPECTATIONS = {".packets", ".frames", ".blocks"}
# some assembly of ffmpeg rounds differently than its C code: "VIDIA_FFMPEG_CPU=0" switches it off
CPU = ["-cpuflags", os.environ["VIDIA_FFMPEG_CPU"]] if "VIDIA_FFMPEG_CPU" in os.environ else []


def ffmpeg_digests(path: Path) -> tuple[list[str], int]:
    command = ["ffmpeg", "-v", "error", *CPU, "-threads", "1", "-noautorotate", "-i", str(path), "-map", "0:v:0"]
    command += ["-fps_mode", "passthrough", "-f", "framemd5", "-"]
    result = subprocess.run(command, capture_output=True, text=True, timeout=TIMEOUT_SECONDS, check=False)
    digests = [line.split(",")[5].strip() for line in result.stdout.splitlines() if not line.startswith("#")]
    return digests, len(result.stderr.splitlines())


def vidia_digests(path: Path) -> tuple[list[str], list[str]]:
    command = [str(VIDIA), "decode", str(path)]
    result = subprocess.run(command, capture_output=True, text=True, timeout=TIMEOUT_SECONDS, check=False)
    return [line.split("\t")[2] for line in result.stdout.splitlines()], result.stderr.splitlines()


def compare(path: Path) -> tuple[str, str]:
    try:
        expected, ffmpeg_errors = ffmpeg_digests(path)
        actual, errors = vidia_digests(path)
    except subprocess.TimeoutExpired as error:
        return "timeout", f"{path}: {error}"
    except (IndexError, UnicodeDecodeError) as error:
        return "failure", f"{path}: {error!r}"
    if any("unsupported" in line for line in errors) and not actual:
        return "unsupported", f"{path}: {errors[0]}"
    same = sum(a == b for a, b in zip(expected, actual, strict=False))
    details = f"{same} of {len(expected)} frames equal, {len(actual)} decoded; ffmpeg errors: {ffmpeg_errors}; "
    details += f"vidia errors: {len(errors)} {json.dumps(errors[:1])}"
    if expected == actual:
        return ("equal", "") if not errors else ("equal with errors", f"{path}: {details}")
    return "different", f"{path}: {details}"


def main() -> None:
    files: list[Path] = []
    for argument in map(Path, sys.argv[1:]):
        found = sorted(argument.rglob("*")) if argument.is_dir() else [argument]
        files += [path for path in found if not path.is_dir() and path.suffix not in EXPECTATIONS]
    totals: Counter[str] = Counter()
    with ThreadPoolExecutor() as pool:
        for outcome, line in pool.map(compare, files):
            totals[outcome] += 1
            if line:
                print(f"[{outcome}] {line}")
    print(dict(totals))


if __name__ == "__main__":
    main()
