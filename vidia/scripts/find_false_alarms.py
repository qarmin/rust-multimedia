"""List files that vidia calls damaged although ffmpeg decodes all of them without a word.

Usage: uv run scripts/find_false_alarms.py <file or directory ...>

Every line is a candidate for a false alarm of `vidia check`, with its first problems. Meant for real films and recordings, which are
not part of the repository; files that were cut off in a download are damaged, but ffmpeg often says nothing about them. Needs
`cargo build --release --workspace` first; VIDIA_BINARY names another build.
"""

import os
import subprocess
import sys
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

DEFAULT_BINARY = Path(__file__).resolve().parent.parent.parent / "target" / "release" / "vidia"
VIDIA = Path(os.environ.get("VIDIA_BINARY", DEFAULT_BINARY))
TIMEOUT_SECONDS = 300
EXIT_DAMAGED = 1
SHOWN_PROBLEMS = 3


def problems(path: Path) -> list[str]:
    command = [str(VIDIA), "check", "--threads", "1", str(path)]
    result = subprocess.run(command, capture_output=True, text=True, timeout=TIMEOUT_SECONDS, check=False)
    if result.returncode != EXIT_DAMAGED:
        return []
    return [line.strip() for line in result.stdout.splitlines()[1:]]


def is_silent_in_ffmpeg(path: Path) -> bool:
    command = ["ffmpeg", "-nostdin", "-v", "error", "-threads", "1", "-i", str(path)]
    command += ["-map", "0:v?", "-map", "0:a?", "-f", "null", "-"]
    result = subprocess.run(command, capture_output=True, timeout=TIMEOUT_SECONDS, check=False)
    return result.returncode == 0 and not result.stderr


def judge(path: Path) -> str:
    try:
        found = problems(path)
        if not found:
            return "not damaged"
        if not is_silent_in_ffmpeg(path):
            return "damaged for both"
    except subprocess.TimeoutExpired:
        return "too slow"
    print(path, *found[:SHOWN_PROBLEMS], sep="\n  ", flush=True)
    return "only vidia"


def main() -> None:
    if len(sys.argv) == 1:
        sys.exit(__doc__)
    files: list[Path] = []
    for argument in map(Path, sys.argv[1:]):
        files += sorted(path for path in argument.rglob("*") if path.is_file()) if argument.is_dir() else [argument]
    with ThreadPoolExecutor(os.cpu_count()) as pool:
        verdicts = Counter(pool.map(judge, files))
    print(dict(verdicts))


if __name__ == "__main__":
    main()
