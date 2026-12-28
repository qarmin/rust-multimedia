"""Random pictures of `WMV2` that use every tool of the format, for `make_samples.py`: the encoder of ffmpeg only writes
the plainest ones."""

import random
import re
import struct
from collections.abc import Iterator
from pathlib import Path
from typing import ClassVar

ROOT = Path(__file__).resolve().parent.parent
TABLES = ROOT / "src/decoders/mpeg4/microsoft/tables.rs"
COEFFICIENTS = ROOT / "src/decoders/common/windows_media/coefficients.rs"
MACROBLOCK, BLOCKS, PATTERNS = 16, 6, 64
TERNARY = ("0", "10", "11")
# what the four bytes of the settings switch on: the filter, and that macroblocks choose their neighbour
SMOOTHS, CHOOSES = 0x4000, 0x0800
# that intra pictures may be of the kind X8, and the bit in the second byte of such a picture
SPATIAL, IS_SPATIAL = 0x1000, 0x04
LIMIT, FAR = 64, 8
SIZE_AT, STEP = 4, 8
Vector = tuple[int, int]


def numbers(path: Path, name: str) -> list[int]:
    text = path.read_text()
    start = text.index(f"const {name}:")
    return [
        int(value)
        for value in re.findall(r"-?\d+", text[text.index("=", start) : text.index(";\n", text.index("=", start))])
    ]


def code(marked: int) -> str:
    return format(marked, "b")[1:]


def median(values: list[int]) -> int:
    return sorted(values)[1]


def wrapped(part: int) -> int:
    return part + LIMIT if part <= -LIMIT else part - LIMIT if part >= LIMIT else part


class Picture:
    """A predicted picture as text of zeros and ones."""

    types: ClassVar[list[list[int]]] = [
        numbers(TABLES, "LATE_MACROBLOCKS")[at : at + 2 * PATTERNS] for at in range(0, 6 * PATTERNS, 2 * PATTERNS)
    ]
    vectors = numbers(TABLES, "VECTORS")
    differences = numbers(TABLES, "DIFFERENCES")
    # the codes of the set for low motion, the last of which announces one that is written out
    escape = code(
        int(re.findall(r"\d+", COEFFICIENTS.read_text().split("LOW_MOTION_INTER", 1)[1].split("]", 1)[0])[-1])
    )

    def __init__(self, source: random.Random, columns: int, rows: int) -> None:
        self.random = source
        self.columns, self.rows = columns, rows
        self.quantizer = source.choice((3, 9, 14, 25))
        self.has_quarters = source.random() < 0.5
        self.sizes_known = False
        self.motions: list[Vector] = []

    def bit(self, chance: float = 0.5) -> str:
        return "1" if self.random.random() < chance else "0"

    def skipped(self) -> tuple[str, list[bool]]:
        kind = self.random.randrange(4)
        places = [[self.random.random() < 0.3 for _ in range(self.columns)] for _ in range(self.rows)]
        if kind == 0:
            places = [[False] * self.columns for _ in range(self.rows)]
        lines = [list(column) for column in zip(*places, strict=True)] if kind == 3 else places
        bits = format(kind, "02b")
        if kind == 1:
            bits += "".join("01"[place] for line in lines for place in line)
        elif kind > 1:
            for line in lines:
                bits += "1" if all(line) else "0" + "".join("01"[place] for place in line)
        return bits, [place for line in places for place in line]

    def bits(self) -> Iterator[str]:
        choice = self.random.randrange(3)
        sets = [0, 2, 1] if self.quantizer <= 10 else [1, 0, 2] if self.quantizer <= 20 else [2, 1, 0]
        yield "1" + format(self.quantizer, "05b")
        skips, skipped = self.skipped()
        yield skips + TERNARY[choice] + "01"[self.has_quarters]
        is_split_alike = self.bit(0.4)
        whole = self.random.randrange(3)
        # all coefficients for low motion, first sets for DC coefficients and vectors
        yield is_split_alike + (TERNARY[whole] if is_split_alike == "1" else "") + "0" + "0" + "0" + "0"
        for index in range(self.columns * self.rows):
            if skipped[index]:
                self.motions.append((0, 0))
                continue
            pattern = self.random.choice((0, self.random.randrange(PATTERNS)))
            yield code(self.types[sets[choice]][PATTERNS + pattern])
            yield from self.macroblock(index, pattern, whole if is_split_alike == "1" else None)

    def macroblock(self, index: int, pattern: int, part: int | None) -> Iterator[str]:
        choice, predicted = self.predicted(index)
        yield choice
        by_block = False
        if part is None and pattern:
            by_block = self.random.random() < 0.5
            part = 0 if by_block else self.random.randrange(3)
            yield "1" if by_block else "0" + TERNARY[part]
        number = self.random.randrange(len(self.vectors) // 2)
        count = len(self.vectors) // 2
        difference = (self.differences[number], self.differences[count + number])
        x, y = (wrapped(a + b) for a, b in zip(predicted, difference, strict=True))
        self.motions.append((x, y))
        yield code(self.vectors[number])
        if self.has_quarters and (x | y) & 1:
            yield self.bit()
        for block in range(BLOCKS):
            if pattern >> (BLOCKS - 1 - block) & 1:
                own = self.random.randrange(3) if by_block else part or 0
                yield TERNARY[own] if by_block else ""
                if own == 0:
                    yield from self.coefficients(64)
                else:
                    halves = self.random.randrange(3)
                    yield TERNARY[halves]
                    for _ in range(2 if halves == 1 else 1):
                        yield from self.coefficients(32)

    def predicted(self, index: int) -> tuple[str, Vector]:
        column, row = index % self.columns, index // self.columns
        left = self.motions[index - 1] if column else None
        above = self.motions[index - self.columns] if row else None
        right = self.motions[index - self.columns + 1] if row and column + 1 < self.columns else None
        if (
            left
            and above
            and not self.has_quarters
            and max(abs(a - b) for a, b in zip(left, above, strict=True)) >= FAR
        ):
            choice = self.bit()
            return choice, above if choice == "1" else left
        known = [vector for vector in (left, above, right) if vector is not None]
        if len(known) == 1:
            return "", known[0]
        three = [vector or (0, 0) for vector in (left, above, right)]
        return "", (median([x for x, _ in three]), median([y for _, y in three]))

    def coefficients(self, places: int) -> Iterator[str]:
        """A few of them, none with a code of its own."""
        at, runs = 0, []
        while len(runs) < 4 and (run := self.random.choice((0, 0, 1, 2, 5, 7))) + at < places:
            runs.append(run)
            at += run + 1
        for index, run in enumerate(runs):
            yield self.escape + "00" + "01"[index + 1 == len(runs)]
            if not self.sizes_known:
                # four bits for levels, three for runs
                yield ("100" if self.quantizer < STEP else "001") + "00"
                self.sizes_known = True
            yield format(run, "03b") + self.bit() + format(self.random.randrange(1, 4), "04b")


def settings_at(data: bytes | bytearray) -> int:
    return data.index(b"WMV2", data.index(b"strf")) + 24


def announce_spatial(path: Path) -> None:
    """Marks the pictures of an AVI file with only intra ones as X8, which nobody has described."""
    data = bytearray(path.read_bytes())
    settings = settings_at(data)
    struct.pack_into(">I", data, settings, struct.unpack_from(">I", data, settings)[0] | SPATIAL)
    at = data.index(b"movi") + 4
    while data[at : at + 4] == b"00dc":
        size = struct.unpack_from("<I", data, at + SIZE_AT)[0]
        data[at + STEP + 1] |= IS_SPATIAL
        at += STEP + size + size % 2
    path.write_bytes(data)


def add_tools(path: Path) -> None:
    """Puts such pictures in the place of all but the intra ones of an AVI file."""
    data = path.read_bytes()
    source = random.Random(5)
    settings = settings_at(data)
    width, height = struct.unpack_from("<2I", data, data.index(b"strf") + 12)
    flags = struct.unpack_from(">I", data, settings)[0] | SMOOTHS | CHOOSES
    head = data[:settings] + struct.pack(">I", flags) + data[settings + 4 : data.index(b"movi") + 4]
    movie, index, at = b"", b"", data.index(b"movi") + 4
    while data[at : at + 4] == b"00dc":
        size = struct.unpack_from("<I", data, at + SIZE_AT)[0]
        packet = data[at + STEP : at + STEP + size]
        at += STEP + size + size % 2
        is_key = packet[0] < 0x80
        if not is_key:
            bits = "".join(Picture(source, -(-width // MACROBLOCK), -(-height // MACROBLOCK)).bits())
            bits += "0" * (-len(bits) % 8)
            packet = int(bits, 2).to_bytes(len(bits) // 8, "big")
        index += b"00dc" + struct.pack("<3I", 0x10 if is_key else 0, 4 + len(movie), len(packet))
        movie += b"00dc" + struct.pack("<I", len(packet)) + packet + b"\0" * (len(packet) % 2)
    head = head[:-8] + struct.pack("<I", 4 + len(movie)) + b"movi"
    data = head + movie + b"idx1" + struct.pack("<I", len(index)) + index
    path.write_bytes(data[:4] + struct.pack("<I", len(data) - 8) + data[8:])
