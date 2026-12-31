"""Damage files of every container as it really happens, repair them and measure what comes back of the pictures and of the sound.

Usage: uv run scripts/measure_damage.py [--program P] [--samples a,b] [--kinds a,b] [--write] [--keep]

Makes its samples with ffmpeg below tmp/damage/ (20 seconds with sound for each container and usual codec). The damage is the
same in every run. `--write` writes docs/results/DAMAGE.md, `--keep` leaves the damaged and the repaired files.
"""

import argparse
import json
import random
import subprocess
import sys
from collections import Counter, defaultdict
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from functools import cache
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PROGRAM = ROOT.parent / "target" / "release" / "vidia"
SCRATCH = ROOT / "tmp" / "damage"
RESULT = ROOT / "docs" / "results" / "DAMAGE.md"
TIMEOUT_SECONDS = 300
WORKERS = 4
SECTOR = 512
CLUSTER = 4096
PIECE = 1 << 16
LARGE = 1 << 20

VIDEO = "testsrc2=s=640x360:r=25:d=20,noise=alls=12:allf=t"
SOUND = "aevalsrc='0.3*sin(2*PI*t*(300+200*sin(t)))+0.05*random(0)|0.3*sin(2*PI*t*(500+90*sin(3*t)))':s=48000:d=20"
OTHER_VIDEO = "mandelbrot=s=640x360:r=25"
H264 = ["-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p", "-b:v", "2M", "-g", "50"]
H265 = [
    "-c:v",
    "libx265",
    "-preset",
    "ultrafast",
    "-pix_fmt",
    "yuv420p",
    "-b:v",
    "2M",
    "-x265-params",
    "log-level=error:keyint=50",
]
MPEG2 = ["-c:v", "mpeg2video", "-pix_fmt", "yuv420p", "-b:v", "3M", "-g", "15", "-bf", "2"]
MPEG4 = ["-c:v", "mpeg4", "-pix_fmt", "yuv420p", "-b:v", "2M", "-g", "50", "-bf", "1"]
AV1 = ["-c:v", "libsvtav1", "-preset", "10", "-pix_fmt", "yuv420p", "-b:v", "2M", "-g", "50"]
AAC = ["-c:a", "aac", "-b:a", "128k"]
VPX = ["-deadline", "realtime", "-cpu-used", "8", "-pix_fmt", "yuv420p", "-b:v", "2M", "-g", "50"]

SAMPLES: dict[str, list[str]] = {
    "faststart.mp4": [*H264, *AAC, "-movflags", "+faststart"],
    "index_last.mp4": [*H264, *AAC],
    "hevc.mp4": [*H265, *AAC, "-tag:v", "hvc1"],
    "av1.mp4": [*AV1, *AAC],
    "fragmented.mp4": [*H264, *AAC, "-movflags", "+frag_keyframe+empty_moov+default_base_moof"],
    "h264.mkv": [*H264, *AAC],
    "hevc.mkv": [*H265, "-c:a", "ac3"],
    "vp9.webm": ["-c:v", "libvpx-vp9", *VPX, "-c:a", "libopus"],
    "vp8.webm": ["-c:v", "libvpx", *VPX, "-c:a", "libvorbis"],
    "mpeg4.avi": [*MPEG4, "-c:a", "libmp3lame", "-b:a", "128k"],
    "h264.flv": [*H264, *AAC],
    "h264.ts": [*H264, *AAC],
    "mpeg2.ts": [*MPEG2, "-c:a", "mp2"],
    "h264.m2ts": [*H264, "-c:a", "ac3"],
    "mpeg2.mpg": [*MPEG2, "-c:a", "mp2", "-f", "vob"],
    "theora.ogv": ["-c:v", "libtheora", "-pix_fmt", "yuv420p", "-b:v", "2M", "-g", "50", "-c:a", "libvorbis"],
    "wmv2.wmv": ["-c:v", "wmv2", "-b:v", "2M", "-g", "50", "-c:a", "wmav2"],
    "prores.mov": ["-s", "320x180", "-c:v", "prores", "-c:a", "pcm_s16le"],
    "mpeg2.mxf": [*MPEG2, "-c:a", "pcm_s16le"],
}

type Damage = Callable[[bytes, random.Random, Path], bytes]


def ffmpeg(*arguments: str) -> subprocess.CompletedProcess[str]:
    command = ["ffmpeg", "-nostdin", "-v", "error", "-y", *arguments]
    return subprocess.run(command, capture_output=True, text=True, timeout=TIMEOUT_SECONDS, check=False)


def make(name: str, *, other: bool = False) -> Path:
    path = SCRATCH / ("other" if other else "samples") / name
    if path.exists():
        return path
    path.parent.mkdir(parents=True, exist_ok=True)
    video = OTHER_VIDEO if other else VIDEO
    seconds = "8" if other else "20"
    exact = ["-fflags", "+bitexact", "-flags:v", "+bitexact", "-flags:a", "+bitexact", "-threads", "1"]
    result = ffmpeg(
        "-f", "lavfi", "-i", video, "-f", "lavfi", "-i", SOUND, "-t", seconds, *exact, *SAMPLES[name], str(path)
    )
    if result.returncode != 0:
        path.unlink(missing_ok=True)
        message = f"{name}: {result.stderr}"
        raise RuntimeError(message)
    return path


def holes(length: int, fill: int | None, places: tuple[float, ...] = (0.4,)) -> Damage:
    """Lost sectors in the middle, aligned as on a disk. Without a value to fill them they have noise."""

    def damage(data: bytes, rng: random.Random, _: Path) -> bytes:
        damaged = bytearray(data)
        for place in places:
            start = int(len(data) * place) // SECTOR * SECTOR
            size = min(length, len(data) - start)
            damaged[start : start + size] = rng.randbytes(size) if fill is None else bytes([fill]) * size
        return bytes(damaged)

    return damage


def swapped(data: bytes, _: random.Random, __: Path) -> bytes:
    a, b = (int(len(data) * place) // CLUSTER * CLUSTER for place in (0.3, 0.6))
    return data[:a] + data[b : b + CLUSTER] + data[a + CLUSTER : b] + data[a : a + CLUSTER] + data[b + CLUSTER :]


def repeated(data: bytes, _: random.Random, __: Path) -> bytes:
    start = int(len(data) * 0.45) // CLUSTER * CLUSTER
    return data[: start + CLUSTER] + data[start:]


def left_out(length: int) -> Damage:
    def damage(data: bytes, _: random.Random, __: Path) -> bytes:
        start = int(len(data) * 0.45) // SECTOR * SECTOR
        return data[:start] + data[start + length :]

    return damage


def inserted(data: bytes, rng: random.Random, _: Path) -> bytes:
    start = int(len(data) * 0.45) // CLUSTER * CLUSTER
    return data[:start] + rng.randbytes(CLUSTER) + data[start:]


def foreign(kind: str) -> Damage:
    """A piece of another file inside, as carving leaves it when a file lies in fragments."""

    def damage(data: bytes, _: random.Random, sample: Path) -> bytes:
        other = make(sample.name, other=True).read_bytes() if kind == "same" else TEXT
        start = int(len(data) * 0.5) // CLUSTER * CLUSTER
        begin = len(other) // 3 // CLUSTER * CLUSTER
        return data[:start] + other[begin : begin + 8 * PIECE] + data[start:]

    return damage


TEXT = b"".join(b"<p>line %d of a page that lay between the fragments</p>\n" % number for number in range(30_000))


def without_start(share: float) -> Damage:
    return lambda data, _, __: data[int(len(data) * share) :]


def without_ends(data: bytes, _: random.Random, __: Path) -> bytes:
    return data[len(data) // 10 : len(data) * 9 // 10]


def zeros_at_end(data: bytes, _: random.Random, __: Path) -> bytes:
    start = int(len(data) * 0.7) // CLUSTER * CLUSTER
    return data[:start] + bytes(len(data) - start)


def cut(share: float) -> Damage:
    return lambda data, _, __: data[: int(len(data) * share)]


def torrent(data: bytes, rng: random.Random, _: Path) -> bytes:
    """A third of the pieces never came, the first and the last one did."""
    size = PIECE * 4
    pieces = range(size, max(len(data) - size, size), size)
    damaged = bytearray(data)
    for start in rng.sample(pieces, len(pieces) // 3):
        damaged[start : start + size] = bytes(size)
    return bytes(damaged)


def http(data: bytes, _: random.Random, __: Path) -> bytes:
    return b"HTTP/1.1 200 OK\r\nContent-Type: video\r\nContent-Length: %d\r\n\r\n" % len(data) + data


def chunked(data: bytes, _: random.Random, __: Path) -> bytes:
    size = 32_768
    parts = (data[start : start + size] for start in range(0, len(data), size))
    return b"".join(b"%x\r\n%b\r\n" % (len(part), part) for part in parts) + b"0\r\n\r\n"


def added_behind(data: bytes, _: random.Random, __: Path) -> bytes:
    return data + TEXT[:LARGE]


def to_crlf(data: bytes, _: random.Random, __: Path) -> bytes:
    return data.replace(b"\n", b"\r\n")


def from_crlf(data: bytes, _: random.Random, __: Path) -> bytes:
    return data.replace(b"\r\n", b"\n")


def start_wiped(length: int) -> Damage:
    return lambda data, _, __: bytes(length) + data[length:]


def media_size(value: int) -> Damage:
    """A wrong size of `mdat`, which only MP4 has."""

    def damage(data: bytes, _: random.Random, __: Path) -> bytes:
        name = data.find(b"mdat")
        return data if name < 0 else data[: name - 4] + value.to_bytes(4, "big") + data[name:]

    return damage


def other_index(data: bytes, _: random.Random, sample: Path) -> bytes:
    """`moov` of another recording behind the file, as recorders that start anew leave it."""
    other = make(sample.name, other=True).read_bytes()
    name = other.find(b"moov")
    if name < 0:
        return data
    size = int.from_bytes(other[name - 4 : name], "big")
    return data + other[name - 4 : name - 4 + size]


KINDS: dict[str, Damage] = {
    "512 zeros": holes(SECTOR, 0),
    "4K zeros": holes(CLUSTER, 0),
    "64K zeros": holes(PIECE, 0),
    "1M zeros": holes(LARGE, 0),
    "4K FF": holes(CLUSTER, 0xFF),
    "64K FF": holes(PIECE, 0xFF),
    "512 noise": holes(SECTOR, None),
    "4K noise": holes(CLUSTER, None),
    "64K noise": holes(PIECE, None),
    "1M noise": holes(LARGE, None),
    "five holes": holes(CLUSTER, 0, (0.1, 0.25, 0.5, 0.65, 0.9)),
    "swapped": swapped,
    "repeated": repeated,
    "512 missing": left_out(SECTOR),
    "64K missing": left_out(PIECE),
    "inserted": inserted,
    "foreign video": foreign("same"),
    "foreign text": foreign("text"),
    "start wiped": start_wiped(CLUSTER),
    "start 64K wiped": start_wiped(PIECE),
    "no start": without_start(0.1),
    "no ends": without_ends,
    "end zeros": zeros_at_end,
    "cut": cut(0.6),
    "torrent": torrent,
    "http": http,
    "chunked": chunked,
    "added behind": added_behind,
    "to CRLF": to_crlf,
    "from CRLF": from_crlf,
    "mdat short": media_size(4096),
    "mdat overflow": media_size(0xFFFF_FFF0),
    "other index": other_index,
}
ONLY_MP4 = {"mdat short", "mdat overflow", "other index"}


@dataclass(slots=True, frozen=True)
class Media:
    pictures: Counter[str]
    sound: Counter[str]
    errors: int


@dataclass(slots=True, frozen=True)
class Result:
    sample: str
    kind: str
    outcome: str
    pictures: float = 0.0
    sound: float = 0.0
    present: float = 0.0
    sound_present: float = 0.0
    wrong: int = 0
    wrong_sound: int = 0
    is_intact: bool = True


def digests(path: Path, stream: str, *options: str) -> tuple[Counter[str], int]:
    result = ffmpeg(
        "-threads", "1", "-noautorotate", "-i", str(path), "-map", f"0:{stream}:0", *options, "-f", "framemd5", "-"
    )
    rows = [line for line in result.stdout.splitlines() if not line.startswith("#")]
    return Counter(row.split(",")[-1].strip() for row in rows), len(result.stderr.splitlines())


def media(path: Path) -> Media:
    pictures, errors = digests(path, "v", "-fps_mode", "passthrough")
    sound, _ = digests(path, "a", "-c", "copy")
    return Media(pictures, sound, errors)


@cache
def original(name: str) -> Media:
    return media(make(name))


@cache
def packets(name: str) -> dict[str, list[tuple[int, int]]]:
    """Place and size of the packets, where the container keeps them in one piece."""
    command = ["ffprobe", "-v", "error", "-show_entries", "packet=codec_type,pos,size", "-of", "json", str(make(name))]
    result = subprocess.run(command, capture_output=True, text=True, timeout=TIMEOUT_SECONDS, check=True)
    places: dict[str, list[tuple[int, int]]] = defaultdict(list)
    for packet in json.loads(result.stdout)["packets"]:
        if "pos" in packet:
            places[packet["codec_type"]].append((int(packet["pos"]), int(packet["size"])))
    return places


def present(name: str, damaged: bytes) -> tuple[float, float]:
    """Share of the packets that are still somewhere in the file."""
    data = make(name).read_bytes()
    shares = []
    for kind in ("video", "audio"):
        places = packets(name)[kind]
        found = 0
        near = 0
        for at, size in places:
            content = data[at : at + max(size, 64)]
            place = damaged.find(content, max(near - LARGE, 0))
            place = damaged.find(content) if place < 0 else place
            found += place >= 0
            near = place if place >= 0 else near
        shares.append(found / max(len(places), 1))
    return shares[0], shares[1]


def measure(name: str, kind: str, arguments: argparse.Namespace) -> Result | None:
    sample = make(name)
    rng = random.Random(f"{name} {kind}")
    data = sample.read_bytes()
    damaged = KINDS[kind](data, rng, sample)
    if damaged == data or (kind in ONLY_MP4 and sample.suffix not in {".mp4", ".mov"}):
        return None
    folder = SCRATCH / "damaged" / kind.replace(" ", "_")
    folder.mkdir(parents=True, exist_ok=True)
    path = folder / name
    path.write_bytes(damaged)
    command = [str(arguments.program), "repair", "--only-whole", "--force", "--verify", "--json", str(path)]
    try:
        result = subprocess.run(command, capture_output=True, text=True, timeout=TIMEOUT_SECONDS, check=False)
        report = json.loads(result.stdout)
    except (subprocess.TimeoutExpired, json.JSONDecodeError):
        return Result(name, kind, "crash")
    pictures_left, sound_left = present(name, damaged)
    known = original(name)
    if report["result"] == "repaired":
        output = Path(report["output"])
        found = media(output)
    elif report["result"] == "intact":
        output = path
        found = media(path)
    else:
        path.unlink()
        return Result(name, kind, report["result"], present=pictures_left, sound_present=sound_left)
    same = (known.pictures & found.pictures).total()
    same_sound = (known.sound & found.sound).total()
    if not arguments.keep:
        output.unlink()
        path.unlink(missing_ok=True)
    return Result(
        sample=name,
        kind=kind,
        outcome=report["result"],
        pictures=same / known.pictures.total(),
        sound=same_sound / max(known.sound.total(), 1),
        present=pictures_left,
        sound_present=sound_left,
        wrong=found.pictures.total() - same,
        wrong_sound=found.sound.total() - same_sound,
        is_intact=report.get("verdict", "intact") == "intact",
    )


def cell(result: Result | None) -> str:
    if result is None:
        return ""
    if result.outcome not in {"repaired", "intact"}:
        return "-" if result.outcome != "crash" else "crash"
    marks = f" ({result.wrong} wrong)" if result.wrong else ""
    marks += "" if result.is_intact else "!"
    marks += " =" if result.outcome == "intact" else ""
    return f"{100 * result.pictures:.0f}/{100 * result.sound:.0f}{marks}"


INTRO = (
    "Written by `uv run scripts/measure_damage.py --write`: files of 20 seconds that ffmpeg made, damaged as disks, transfers, "
    "carving and power losses do it (`KINDS` in the script), and repaired with `--only-whole` and without a reference. Each cell is the share of the "
    "pictures, compared bit by bit after decoding with ffmpeg, and of the packets of sound that the new file has, in percent. "
    '`-` means that nothing was recovered, `=` that the file was called intact, "wrong" counts pictures that are none of the '
    "original, `!` marks files that `check` still calls damaged. A hole also takes the pictures predicted from what was in it. An "
    "empty cell means that this damage changes nothing in this container."
)


def table(results: dict[str, dict[str, Result | None]], names: list[str]) -> str:
    lines = ["# Repair of real kinds of damage", "", INTRO, ""]
    lines += [f"| damage | {' | '.join(names)} |", "|---" * (len(names) + 1) + "|"]
    lines += [f"| {kind} | {' | '.join(cell(row.get(name)) for name in names)} |" for kind, row in results.items()]
    return "\n".join([*lines, ""])


def gaps(results: dict[str, dict[str, Result | None]]) -> str:
    """What is lost although it is there, the largest losses first."""
    every = [result for row in results.values() for result in row.values() if result is not None]
    every.sort(key=lambda result: result.pictures - result.present + (result.sound - result.sound_present) / 2)
    lines = [
        f"{result.sample:16} {result.kind:16} {result.outcome:14} pictures {result.pictures:.2f} of {result.present:.2f}, "
        f"sound {result.sound:.2f} of {result.sound_present:.2f}, wrong {result.wrong}/{result.wrong_sound}"
        + ("" if result.is_intact else ", STILL DAMAGED")
        for result in every
    ]
    return "\n".join(lines)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--program", type=Path, default=PROGRAM)
    parser.add_argument("--samples", default=",".join(SAMPLES))
    parser.add_argument("--kinds", default=",".join(KINDS))
    parser.add_argument("--write", action="store_true")
    parser.add_argument("--keep", action="store_true")
    arguments = parser.parse_args()
    names, kinds = arguments.samples.split(","), arguments.kinds.split(",")
    with ThreadPoolExecutor(WORKERS) as pool:
        list(pool.map(make, names))
        list(pool.map(lambda name: make(name, other=True), names))
        list(pool.map(original, names))
        tasks = [(name, kind) for name in names for kind in kinds]
        measured = list(pool.map(lambda task: measure(task[0], task[1], arguments), tasks))
    results: dict[str, dict[str, Result | None]] = defaultdict(dict)
    for (name, kind), result in zip(tasks, measured, strict=True):
        results[kind][name] = result
    text = table(results, names)
    if arguments.write:
        RESULT.write_text(text)
    sys.stdout.write(f"{text}\n{gaps(results)}\n")


if __name__ == "__main__":
    main()
