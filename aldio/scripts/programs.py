"""Starting aldio and ffmpeg, shared by the scripts that compare them."""

import hashlib
import json
import subprocess
from dataclasses import dataclass
from pathlib import Path

import numpy as np

ROOT = Path(__file__).resolve().parent.parent
ALDIO = ROOT.parent / "target" / "release" / "aldio"
TIMEOUT_SECONDS = 120
EXIT_GOOD, EXIT_DAMAGED, EXIT_UNSUPPORTED = 0, 1, 2

LIBOPUS = ["-c:a", "libopus", "-request_sample_fmt", "flt"]
"""The own decoder of ffmpeg has another delay than the standard, and integers would be clipped."""
LIBSPEEX = ["-c:a", "libspeex"]
"""The own decoder of ffmpeg plays wide band differently."""
FFMPEG_DECODERS = {".mp2": ["-c:a", "mp2float"], ".opus": LIBOPUS, ".spx": LIBSPEEX}
"""For files whose usual decoder of ffmpeg is not the one to compare with."""

type Samples = np.ndarray[tuple[int, int], np.dtype[np.float32]]


@dataclass(frozen=True)
class Decoded:
    md5: str
    size: int
    status: int
    message: str


def build_aldio() -> None:
    subprocess.run(["cargo", "build", "--release", "-q", "-p", "aldio-cli"], cwd=ROOT, check=True)


def hash_output(command: list[str]) -> Decoded:
    """Hashes the output piece by piece, because decoded files may be large."""
    digest = hashlib.md5()
    size = 0
    with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as process:
        if not process.stdout or not process.stderr:
            raise RuntimeError(command)
        while chunk := process.stdout.read(1 << 20):
            digest.update(chunk)
            size += len(chunk)
        messages = process.stderr.read().decode(errors="replace").splitlines()
    return Decoded(digest.hexdigest(), size, process.returncode, messages[0] if messages else "")


def aldio(*arguments: str | Path) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run([ALDIO, *arguments], capture_output=True, timeout=TIMEOUT_SECONDS)


def native_format(path: Path) -> str | None:
    """Name of the raw format of ffmpeg with the bytes that aldio writes, `None` when aldio cannot read the file."""
    info = json.loads(aldio("info", "--json", path).stdout or "{}")
    if not info.get("tracks"):
        return None
    name = info["tracks"][0]["format"]
    if name.startswith("f"):
        return f"{name}le"
    width = (int(name[1:]) + 7) // 8 * 8
    return "s8" if width == 8 else f"s{width}le"


def decode_with_ffmpeg(
    path: Path, raw_format: str, decoder: list[str] | None = None, filters: list[str] | None = None
) -> list[str]:
    decoder = decoder or FFMPEG_DECODERS.get(path.suffix, [])
    command = ["ffmpeg", "-v", "error", "-threads", "1", *decoder, "-i", str(path), "-map", "0:a:0"]
    return [*command, *(filters or []), "-f", raw_format, "-c:a", f"pcm_{raw_format}", "-"]


def decode_with_aldio(path: Path, *options: str) -> list[str]:
    return [str(ALDIO), "decode", str(path), "-o", "-", "--raw", *options]


def floats(command: list[str], channels: int) -> tuple[Samples, str]:
    """Runs a command that prints samples as `f32le`: one row for each moment, and what the program reported."""
    result = subprocess.run(command, capture_output=True, timeout=TIMEOUT_SECONDS)
    samples = np.frombuffer(result.stdout, dtype="<f4", count=len(result.stdout) // (4 * channels) * channels)
    return samples.reshape(-1, channels), result.stderr.decode(errors="replace")


def spectrum(sound: Samples, size: int = 128) -> Samples:
    """The values from which a decoder with overlapping blocks of `size` samples and a sine window made the first channel, one row for each block."""
    padded = np.concatenate([np.zeros(size), sound[:, 0].astype(np.float64)])
    places = np.arange(2 * size)
    turns = np.pi / size * np.outer(places + 0.5 + size / 2, np.arange(size) + 0.5)
    window = np.sin((places + 0.5) * np.pi / (2 * size))
    blocks = np.lib.stride_tricks.sliding_window_view(padded, 2 * size)[::size]
    return (blocks * window) @ np.cos(turns)


def signal_to_noise(reference: Samples, other: Samples) -> float:
    """Decibels, infinite for equal sound. Both have to have the same length."""
    noise = float(np.sum((reference.astype(np.float64) - other) ** 2))
    signal = float(np.sum(reference.astype(np.float64) ** 2))
    if noise == 0:
        return float("inf")
    return 10 * float(np.log10(signal / noise)) if signal > 0 else float("-inf")
