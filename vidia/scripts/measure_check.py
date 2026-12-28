"""Time and memory of `vidia check` next to `ffmpeg -f null`, with one process for all files and with one thread for each file.

Usage: uv run scripts/measure_check.py [--side-by-side N] [--runs N] FILE...

Needs `cargo build --release --workspace` first; `VIDIA_BIN` names another build. Prints the least time of all runs on the clock and of the
processors, and the most memory at one moment: what the program asked for itself, and pages of mapped files, which the system takes back
when it needs them.
"""

import argparse
import os
import subprocess
import time
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
VIDIA = Path(os.environ["VIDIA_BIN"]) if os.environ.get("VIDIA_BIN") else ROOT.parent / "target" / "release" / "vidia"
INTERVAL = 0.02
KIB = 1024
# exit code of `vidia check` when a file is damaged
MOST_USUAL_CODE = 2


@dataclass(frozen=True)
class Cost:
    clock: float
    processor: float
    own_memory: int
    mapped_memory: int


def memory_of(pid: int) -> tuple[int, int]:
    """KiB that belong to the process alone and KiB of files in its pages."""
    try:
        lines = Path(f"/proc/{pid}/smaps_rollup").read_text().splitlines()
    except OSError:
        return 0, 0
    sizes = {name: int(rest.split()[0]) for name, _, rest in (line.partition(":") for line in lines[1:])}
    return sizes.get("Anonymous", 0), sizes.get("Rss", 0) - sizes.get("Anonymous", 0)


def run(command: list[str | Path]) -> Cost:
    began = time.monotonic()
    process = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    own = mapped = 0
    while True:
        pid, status, usage = os.wait4(process.pid, os.WNOHANG)
        if pid:
            break
        now = memory_of(process.pid)
        own, mapped = max(own, now[0]), max(mapped, now[1])
        time.sleep(INTERVAL)
    process.returncode = os.waitstatus_to_exitcode(status)
    if not 0 <= process.returncode <= MOST_USUAL_CODE:
        raise subprocess.CalledProcessError(process.returncode, command)
    return Cost(time.monotonic() - began, usage.ru_utime + usage.ru_stime, own, mapped)


def side_by_side(commands: list[list[str | Path]], count: int) -> Cost:
    began = time.monotonic()
    with ThreadPoolExecutor(count) as pool:
        costs = list(pool.map(run, commands))
    largest = sorted(costs, key=lambda cost: cost.own_memory)[-count:]
    return Cost(
        time.monotonic() - began,
        sum(cost.processor for cost in costs),
        sum(cost.own_memory for cost in largest),
        sum(cost.mapped_memory for cost in largest),
    )


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--side-by-side", type=int, default=4, help="files at once")
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("files", nargs="+", type=Path)
    args = parser.parse_args()
    count = args.side_by_side
    ffmpeg = [["ffmpeg", "-v", "error", "-threads", "1", "-i", file, "-an", "-f", "null", "-"] for file in args.files]
    alone = [[VIDIA, "check", "--threads", "1", file] for file in args.files]
    cases = {
        "vidia, one process for each file": lambda: side_by_side(alone, count),
        f"vidia, one process with {count} threads": lambda: run([VIDIA, "check", "--threads", str(count), *args.files]),
        "ffmpeg, one process for each file": lambda: side_by_side(ffmpeg, count),
    }
    results: dict[str, list[Cost]] = {name: [] for name in cases}
    # by turns, so that other work on the computer hits all of them
    for _ in range(args.runs):
        for name, case in cases.items():
            results[name].append(case())
    print("| what | clock | processors | own memory | mapped files |")
    print("|---|---|---|---|---|")
    for name, costs in results.items():
        clock, processor = min(cost.clock for cost in costs), min(cost.processor for cost in costs)
        own, mapped = max(cost.own_memory for cost in costs), max(cost.mapped_memory for cost in costs)
        print(f"| {name} | {clock:.2f} s | {processor:.2f} s | {own / KIB:.0f} MiB | {mapped / KIB:.0f} MiB |")


if __name__ == "__main__":
    main()
