"""Finds the codes of a format by asking a decoder, which is only run and never read.

A code of variable length is found by walking the tree of all codes: a prefix is a whole code when the decoder makes the
same of it whatever follows, and what follows is decoded as if nothing was before it. The pictures for all prefixes of
one length go into one file, so a table takes as many runs of the decoder as its longest code has bits.
"""

import struct
import subprocess
import sys
import tempfile
from collections.abc import Callable, Iterable, Iterator
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
SCRATCH = ROOT / "tmp" / "test_out" / "codes"
RATE = 25


def to_bits(value: int, count: int) -> str:
    return format(value, f"0{count}b") if count else ""


def to_bytes(bits: str, fill: str = "0") -> bytes:
    bits += fill * (-len(bits) % 8)
    return int(bits, 2).to_bytes(len(bits) // 8, "big") if bits else b""


def chunk(kind: bytes, data: bytes) -> bytes:
    return kind + struct.pack("<I", len(data)) + data + b"\0" * (len(data) % 2)


def avi(fourcc: bytes, width: int, height: int, packets: list[bytes], config: bytes = b"") -> bytes:
    main = struct.pack("<14I", 1_000_000 // RATE, 0, 0, 0, len(packets), 0, 1, 0, width, height, 0, 0, 0, 0)
    stream = b"vids" + fourcc + struct.pack("<10I4H", 0, 0, 0, 1, RATE, 0, len(packets), 0, 0, 0, 0, 0, width, height)
    sizes = (40 + len(config), width, height, 1, 24)
    picture = struct.pack("<IiiHH4sIiiII", *sizes, fourcc, width * height * 3, 0, 0, 0, 0) + config
    streams = chunk(b"LIST", b"strl" + chunk(b"strh", stream) + chunk(b"strf", picture))
    header = chunk(b"LIST", b"hdrl" + chunk(b"avih", main) + streams)
    movie = chunk(b"LIST", b"movi" + b"".join(chunk(b"00dc", packet) for packet in packets))
    return chunk(b"RIFF", b"AVI " + header + movie)


def decode(name: str, data: bytes, count: int, frame_size: int, options: Iterable[str] = ()) -> list[bytes]:
    """The pictures that ffmpeg makes of a file, with the one before in the place of those that are missing."""
    SCRATCH.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=SCRATCH) as folder:
        path = Path(folder) / name
        path.write_bytes(data)
        command = ["ffmpeg", "-v", "quiet", "-threads", "1", "-ec", "0", *options, "-i", path]
        command += ["-fps_mode", "cfr", "-r", str(RATE), "-f", "rawvideo", "-pix_fmt", "yuv420p", "-"]
        output = subprocess.run(command, capture_output=True, check=False).stdout
    pictures = [output[start : start + frame_size] for start in range(0, len(output), frame_size)]
    if len(pictures) == count + 1:
        # the time of the first one was not zero
        del pictures[0]
    if not 0 <= count - len(pictures) <= 2:
        message = f"{len(pictures)} pictures instead of {count}"
        raise RuntimeError(message)
    return pictures + [b""] * (count - len(pictures))


def walk[Symbol](
    ask: Callable[[list[str]], Iterator[Symbol | None]], longest: int, start: Iterable[str] = ("",)
) -> dict[str, Symbol]:
    """All codes with what they stand for. `ask` answers `None` for a prefix that is no whole code."""
    codes: dict[str, Symbol] = {}
    prefixes = list(start)
    for length in range(longest):
        prefixes = [prefix + bit for prefix in prefixes for bit in "01"]
        answers = list(ask(prefixes))
        codes |= {prefix: answer for prefix, answer in zip(prefixes, answers, strict=True) if answer is not None}
        prefixes = [prefix for prefix, answer in zip(prefixes, answers, strict=True) if answer is None]
        print(f"{length + 1} bits: {len(codes)} codes, {len(prefixes)} prefixes", file=sys.stderr)
        if not prefixes:
            break
    return codes
