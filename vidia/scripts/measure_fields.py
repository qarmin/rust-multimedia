"""Damage every byte that is not data of a picture or of sound, one at a time, and measure how much of the file comes back.

Usage: uv run scripts/measure_fields.py [--program PATH] [--details] [SAMPLE ...]

Shows which fields of a container the repair cannot do without. Needs `cargo build --release --workspace` first, and ffmpeg
to compare. Without samples it writes docs/results/FIELDS.md; `--details` prints the bytes that cost something.
"""

import argparse
import json
import shutil
import subprocess
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from itertools import groupby
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
VIDIA = ROOT.parent / "target" / "release" / "vidia"
CORPUS = ROOT / "tests" / "corpus"
SCRATCH = ROOT / "tmp" / "fields"
RESULT = ROOT / "docs" / "results" / "FIELDS.md"
# ffprobe tells no places of the data in containers that cut packets into pieces
SAMPLES = (
    "mp4/audio_moov_last.mp4",
    "hevc/main.mp4",
    "mp4/fragmented.mp4",
    "mp4/quicktime_pcm.mov",
    "mkv/audio.mkv",
    "mkv/live.mkv",
    "vp9/alt_ref.webm",
    "avi/audio_mp3.avi",
    "avi/no_b_frames.avi",
    "flv/audio_aac.flv",
)
MASKS = (0x01, 0x80, 0xFF)
WORKERS = 11
BATCH = 40
TIMEOUT_SECONDS = 600
VIDEO, SOUND = 0, 1
MATROSKA = (".mkv", ".webm")
BLOCK_HEADER = 4
FLASH = ".flv"
FLASH_HEADER = 11
INTRODUCTION = (
    "Written by `scripts/measure_fields.py`: every byte of a sample that is not data of a picture or of sound is damaged once, by "
    "flipping the lowest bit, the highest or all of them, and the file is repaired. The shares are means over all these files: "
    "decoded pictures and packets of sound that are the same as in the undamaged file when ffmpeg reads the result. `wrong` "
    "counts files with a picture that the original does not have, `unnoticed` those called intact although something is missing "
    "in ffmpeg."
)


@dataclass(frozen=True, slots=True)
class Loss:
    offset: int
    verdict: str
    pictures: int
    wrong: int
    sound: int


@dataclass(frozen=True, slots=True)
class Row:
    sample: str
    mask: int
    files: int
    pictures: float
    sound: float | None
    wrong: int
    unnoticed: int


def data_ranges(path: Path) -> list[tuple[int, int]]:
    command = ["ffprobe", "-v", "error", "-show_entries", "packet=pos,size", "-of", "json", str(path)]
    found = json.loads(subprocess.run(command, capture_output=True, check=True).stdout)["packets"]
    # in Matroska it is the place of the block, which begins with track, time and flags
    header = BLOCK_HEADER if path.suffix in MATROSKA else 0
    starts = [(int(p["pos"]) + header, int(p["size"])) for p in found if "pos" in p]
    if path.suffix == FLASH:
        data = path.read_bytes()
        # it is the place of the tag, whose data ends with the packet
        ends = [
            (place + FLASH_HEADER + int.from_bytes(data[place + 1 : place + 4], "big"), size) for place, size in starts
        ]
        return [(end - size, end) for end, size in ends]
    return [(start, start + size) for start, size in starts]


def content(path: Path) -> tuple[Counter[str], Counter[str]]:
    """Decoded pictures and packets of sound that ffmpeg reads."""
    options = ["-map", "0:v:0?", "-map", "0:a:0?", "-fps_mode", "passthrough", "-c:a", "copy", "-f", "framemd5", "-"]
    command = ["ffmpeg", "-v", "error", "-noautorotate", "-i", str(path), *options]
    lines = subprocess.run(command, capture_output=True, text=True, errors="replace", check=False).stdout.splitlines()
    kinds = [line.split()[-1] for line in lines if line.startswith("#media_type")]
    counted: tuple[Counter[str], Counter[str]] = (Counter(), Counter())
    for line in lines:
        if not line.startswith("#"):
            fields = [field.strip() for field in line.split(",")]
            counted[SOUND if kinds[int(fields[0])] == "audio" else VIDEO][fields[-1]] += 1
    return counted


def measure(program: Path, sample: str, mask: int) -> tuple[Row, list[Loss]]:
    source = CORPUS / sample
    data = source.read_bytes()
    folder = SCRATCH / f"{source.name}_{mask:02x}"
    shutil.rmtree(folder, ignore_errors=True)
    (folder / "out").mkdir(parents=True)
    is_data = bytearray(len(data))
    for start, end in data_ranges(source):
        is_data[start:end] = b"\1" * len(is_data[start:end])
    offsets = [offset for offset, taken in enumerate(is_data) if not taken]
    good_pictures, good_sound = content(source)

    def repair(part: list[int]) -> list[Loss]:
        paths = []
        for offset in part:
            damaged = bytearray(data)
            damaged[offset] ^= mask
            paths.append(folder / f"{offset}{source.suffix}")
            paths[-1].write_bytes(damaged)
        command = [
            str(program),
            "repair",
            "--only-whole",
            "--json",
            "--force",
            "--threads",
            "1",
            "-o",
            str(folder / "out"),
        ]
        answers = subprocess.run(
            [*command, *map(str, paths)], capture_output=True, text=True, check=False, timeout=TIMEOUT_SECONDS
        ).stdout
        losses = []
        for answer in map(json.loads, answers.splitlines()):
            path = Path(answer["path"])
            verdict = answer["result"]
            repaired = Path(answer.get("output", path))
            pictures, sound = content(repaired) if verdict in ("repaired", "intact") else (Counter(), Counter())
            same = (good_pictures & pictures).total()
            losses.append(Loss(int(path.stem), verdict, same, pictures.total() - same, (good_sound & sound).total()))
            path.unlink()
            if repaired != path:
                repaired.unlink(missing_ok=True)
        return losses

    parts = [offsets[start : start + BATCH] for start in range(0, len(offsets), BATCH)]
    with ThreadPoolExecutor(WORKERS) as pool:
        all_files = sorted(
            (loss for losses in pool.map(repair, parts) for loss in losses), key=lambda loss: loss.offset
        )
    shutil.rmtree(folder)
    pictures, sound = good_pictures.total(), good_sound.total()
    bad = [loss for loss in all_files if loss.pictures < pictures or loss.sound < sound or loss.wrong]
    row = Row(
        sample,
        mask,
        len(offsets),
        sum(loss.pictures for loss in all_files) / max(pictures * len(offsets), 1),
        sum(loss.sound for loss in all_files) / (sound * len(offsets)) if sound else None,
        sum(loss.wrong > 0 for loss in all_files),
        sum(loss.verdict == "intact" for loss in bad),
    )
    return row, bad


def print_details(data: bytes, losses: list[Loss]) -> None:
    def key(item: tuple[int, Loss]) -> tuple[object, ...]:
        place, loss = item
        return (loss.offset - place, loss.verdict, loss.pictures, loss.wrong, loss.sound)

    for _, group in groupby(enumerate(losses), key):
        found = [loss for _, loss in group]
        first, last = found[0], found[-1]
        around = data[max(first.offset - 8, 0) : first.offset].hex(" ")
        inside = data[first.offset : last.offset + 1][:16].hex(" ")
        answer = f"{first.verdict}, {first.pictures} pictures, {first.wrong} wrong, {first.sound} sound"
        print(f"  {first.offset}-{last.offset}: {answer}   {around} [{inside}]")


def report(rows: list[Row]) -> str:
    lines = [
        "# Damaged fields",
        "",
        INTRODUCTION,
        "",
        "| sample | flipped | files | pictures | sound | wrong | unnoticed |",
        "|---|---|---:|---:|---:|---:|---:|",
    ]
    for row in rows:
        sound = "" if row.sound is None else f"{row.sound:.2%}"
        cells = (row.sample, f"0x{row.mask:02X}", row.files, f"{row.pictures:.2%}", sound, row.wrong, row.unnoticed)
        lines.append("| " + " | ".join(map(str, cells)) + " |")
    return "\n".join(lines) + "\n"


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("samples", nargs="*")
    parser.add_argument("--program", type=Path, default=VIDIA)
    parser.add_argument("--details", action="store_true")
    parser.add_argument("--mask", type=lambda text: int(text, 0), action="append")
    options = parser.parse_args()
    rows = []
    for sample in options.samples or SAMPLES:
        for mask in options.mask or MASKS:
            row, bad = measure(options.program.resolve(), sample, mask)
            rows.append(row)
            print(row, flush=True)
            if options.details:
                print_details((CORPUS / sample).read_bytes(), bad)
    if not options.samples:
        RESULT.write_text(report(rows))


if __name__ == "__main__":
    main()
