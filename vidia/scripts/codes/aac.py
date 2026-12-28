#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.12"
# dependencies = ["numpy"]
# ///
"""The codes and bands of AAC, tables 4.A.1 to 4.A.12 and 4.129 to 4.147 of ISO/IEC 14496-3, found with ffmpeg.

`aac.py FILE.rs` compares the constants of the file with what is found. See oracle.py for the way codes are found. Each
frame has two channels. The unknown part is at the end of the first one, and the second one is noise of a random power,
which is right only if the unknown part ends where it is thought to end. Frames of silence are in between.
"""

import random
import re
import subprocess
import sys
from collections import Counter
from collections.abc import Callable, Iterator
from itertools import product
from pathlib import Path

import numpy as np
import oracle

FRAME = 1024
SHORT = 128
SHORT_WINDOWS = 8
SHORT_START = 448
RATES = (96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350)
RATE_INDEX = 4
TRIES = 6
LONG_WINDOW, SHORT_WINDOW = "00", "10"
NOISE_BOOK = 13
SCALE_FACTOR_ZERO = 60
MIDDLE_GAIN = 160
POWER_TOLERANCE = 0.3
# books whose values have their signs in their codes, and with four values in each
SIGNED_BOOKS = {1, 2, 5, 6}
BOOKS_OF_FOUR = {1, 2, 3, 4}
LARGEST = {1: 1, 2: 1, 3: 2, 4: 2, 5: 4, 6: 4, 7: 7, 8: 7, 9: 12, 10: 12, 11: 16}
ESCAPE_BOOK, ESCAPED = 11, 16
LONGEST = 16
LONGEST_SCALE_FACTOR = 19
Values = tuple[int, ...]
RANDOM = random.Random(3)


def noise(count: int) -> str:
    return oracle.to_bits(RANDOM.getrandbits(count), count) if count else ""


def frame(elements: str, rate_index: int = RATE_INDEX) -> bytes:
    body = oracle.to_bytes(elements + "111")
    sync, mpeg4, low_complexity, stereo = "1" * 12, "0001", "01", "010"
    header = sync + mpeg4 + low_complexity + oracle.to_bits(rate_index, 4) + "0" + stereo + "0000"
    return oracle.to_bytes(header + oracle.to_bits(len(body) + 7, 13) + "1" * 11 + "00") + body


def pair(first: str, second: str) -> str:
    """Two channels with windows of their own."""
    return "001" + "0000" + "0" + first + second


def channel(bands: list[tuple[int, int]], scale_factors: str, spectrum: str, window: str = LONG_WINDOW) -> str:
    """`bands` are books with the number of bands that use them."""
    is_long = window == LONG_WINDOW
    count_bits, escape = (5, 31) if is_long else (3, 7)
    count = sum(size for _, size in bands)
    info = "0" + window + "0" + (oracle.to_bits(count, 6) + "0" if is_long else oracle.to_bits(count, 4) + "1" * 7)
    sections = ""
    for book, size in bands:
        sections += (
            oracle.to_bits(book, 4) + "1" * (count_bits * (size // escape)) + oracle.to_bits(size % escape, count_bits)
        )
    no_tools = "000"
    return oracle.to_bits(MIDDLE_GAIN, 8) + info + sections + scale_factors + no_tools + spectrum


SILENCE = channel([], "", "")
STILL = pair(SILENCE, SILENCE)


def decode(elements: list[str], rate_index: int = RATE_INDEX) -> np.ndarray:
    """The samples that each frame makes in both channels, which reach into the silent one behind it."""
    oracle.SCRATCH.mkdir(parents=True, exist_ok=True)
    path = oracle.SCRATCH / "test.aac"
    still = frame(STILL, rate_index)
    path.write_bytes(still * 2 + b"".join(frame(element, rate_index) + still for element in elements) + still)
    command = ["ffmpeg", "-v", "quiet", "-i", path, "-af", "aresample=async=1:min_hard_comp=0.001:first_pts=0"]
    output = subprocess.run([*command, "-f", "f32le", "-"], capture_output=True, check=False).stdout
    samples = np.frombuffer(output, dtype=np.float32).reshape(-1, 2)[2 * FRAME :]
    needed = len(elements) * 2 * FRAME
    if len(samples) < needed:
        samples = np.concatenate([samples, np.zeros((needed - len(samples), 2), np.float32)])
    return samples[:needed].reshape(-1, 2 * FRAME, 2)


def cosines(lines: int, wanted: int) -> np.ndarray:
    """The transform of twice as many samples under a sine window, the first lines of it."""
    places = np.arange(2 * lines) + 0.5
    window = np.sin(np.pi * places / (2 * lines))
    phases = np.pi / lines * np.outer(places + lines / 2, np.arange(wanted) + 0.5)
    return window[:, None] * np.cos(phases)


LONG_LINES = cosines(FRAME, FRAME)
FIRST_LINES = LONG_LINES[:, :4]
SHORT_LINES = cosines(SHORT, SHORT)


def power_of(samples: np.ndarray) -> np.ndarray:
    """Of the noise in the first band, as the number that asks for it."""
    lines = samples[:, :, 1] @ FIRST_LINES
    with np.errstate(divide="ignore"):
        return 2 * np.log2((lines**2).sum(axis=1))


class Channels:
    """Asks for the content of the first channel and tells what is in its first lines."""

    def __init__(self) -> None:
        powers = [200, 260, 320]
        shown = decode([pair(SILENCE, self.noise_of(power)) for power in powers])
        offsets = power_of(shown) - powers
        self.offset = float(offsets.mean())
        if np.ptp(offsets) > POWER_TOLERANCE:
            message = f"noise of {powers} is off by {offsets}"
            raise RuntimeError(message)

    @staticmethod
    def noise_of(power: int, more: str = "", bands: int = 1) -> str:
        return channel([(NOISE_BOOK, bands)], oracle.to_bits(power, 9) + more, "")

    def ask(self, firsts: list[str]) -> list[np.ndarray | None]:
        powers = [RANDOM.randrange(200, 330) for _ in firsts]
        shown = decode([pair(first, self.noise_of(power)) for first, power in zip(firsts, powers, strict=True)])
        is_right = np.abs(power_of(shown) - self.offset - powers) < POWER_TOLERANCE
        lines = shown[:, :, 0] @ FIRST_LINES
        return [line if right else None for line, right in zip(lines, is_right, strict=True)]

    def scale_factors(self, prefixes: list[str]) -> Iterator[int | None]:
        """Differences, which make the noise in the second band stronger or weaker than in the first one."""
        power = 230
        firsts = [self.noise_of(power, prefix, 2) for prefix in prefixes for _ in range(TRIES)]
        powers = [RANDOM.randrange(200, 330) for _ in firsts]
        shown = decode([pair(first, self.noise_of(other)) for first, other in zip(firsts, powers, strict=True)])
        is_right = np.abs(power_of(shown) - self.offset - powers) < POWER_TOLERANCE
        with np.errstate(divide="ignore"):
            second = 2 * np.log2(((shown[:, :, 0] @ LONG_LINES[:, 4:8]) ** 2).sum(axis=1)) - self.offset - power
        for place in range(0, len(shown), TRIES):
            differences = second[place : place + TRIES]
            is_whole = is_right[place : place + TRIES].all() and np.ptp(differences) < 0.1
            yield round(float(differences[0])) + SCALE_FACTOR_ZERO if is_whole else None

    def spectral(self, book: int) -> Callable[[list[str]], Iterator[Values | None]]:
        size = 4 if book in BOOKS_OF_FOUR else 2
        # signs and escapes that may follow a code
        kinds = [(0, 0)] if book in SIGNED_BOOKS else [(signs, 0) for signs in range(size + 1)]
        if book == ESCAPE_BOOK:
            kinds += [(1, 1), (2, 1), (2, 2)]
        unit = 0.5

        def content(prefix: str, kind: tuple[int, int]) -> str:
            signs, escapes = kind
            codes = (prefix + noise(signs) + "".join("0" + noise(4) for _ in range(escapes)) for _ in range(4 // size))
            return channel([(book, 1)], "0", "".join(codes))

        def meaning(lines: list[np.ndarray | None], kind: tuple[int, int]) -> Values | None:
            """The same values each time but for signs, if there are as many as thought."""
            if any(line is None for line in lines):
                return None
            values = np.array(lines) / unit
            values = np.sign(values) * np.abs(values) ** 0.75
            whole = np.rint(values).astype(int)
            if np.abs(values - whole).max() > 0.05:
                return None
            if book not in SIGNED_BOOKS:
                whole = np.minimum(np.abs(whole), LARGEST[book])
            groups = {tuple(map(int, group)) for group in whole.reshape(-1, size)}
            if len(groups) != 1:
                return None
            values = groups.pop()
            counts = (sum(value != 0 for value in values), values.count(ESCAPED))
            is_likely = max(map(abs, values)) <= LARGEST[book] and (book in SIGNED_BOOKS or counts == kind)
            return values if is_likely else None

        def ask(prefixes: list[str]) -> Iterator[Values | None]:
            shown = self.ask([content(prefix, kind) for prefix, kind, _ in product(prefixes, kinds, range(TRIES))])
            for place in range(0, len(shown), len(kinds) * TRIES):
                tries = [meaning(shown[place + index * TRIES :][:TRIES], kind) for index, kind in enumerate(kinds)]
                fitting = [values for values in tries if values is not None]
                yield fitting[0] if len(fitting) == 1 else None

        return ask


def index_of(values: Values, book: int) -> int:
    """The place of a code in the tables of the standard, which count through all values."""
    largest = LARGEST[book]
    low, base = (-largest, 2 * largest + 1) if book in SIGNED_BOOKS else (0, largest + 1)
    index = 0
    for value in values:
        index = index * base + value - low
    return index


def edges(rate_index: int, *, is_long: bool) -> list[int]:
    """Where bands begin and end, from noise in every other one of as many bands as there can be."""
    window = LONG_WINDOW if is_long else SHORT_WINDOW
    counts = range(1, 64 if is_long else 16)
    asked = []
    for count, first in product(counts, (0, 1)):
        bands = [(NOISE_BOOK if (index + first) % 2 == 0 else 0, 1) for index in range(count)]
        power = oracle.to_bits(230, 9)
        asked.append(pair(channel(bands, power + "0" * (sum(book != 0 for book, _ in bands) - 1), "", window), SILENCE))
    shown = decode(asked, rate_index)[:, :, 0]
    if is_long:
        lines = np.abs(shown @ LONG_LINES)
    else:
        # the second one of the short windows, whose neighbours have the same bands
        start = SHORT_START
        windows = [
            shown[:, start + index * SHORT :][:, : 2 * SHORT] @ SHORT_LINES for index in range(1, SHORT_WINDOWS - 1)
        ]
        lines = np.abs(np.array(windows)).max(axis=0)
    seen: Counter[int] = Counter()
    last = 0
    for even, odd in zip(lines[::2], lines[1::2], strict=True):
        covered = np.flatnonzero(np.maximum(even, odd) > lines.max() / 1e5)
        if covered.size:
            # only one of them has noise in each line
            is_even = even > odd
            last = int(covered[-1]) + 1
            seen.update({place for place in range(1, last) if is_even[place] != is_even[place - 1]} | {last})
    # noise may be too weak to be seen in one line of one frame
    return [0, *sorted(place for place, times in seen.items() if times > 1 or place == last)]


def of_source(text: str) -> dict[str, list[int]]:
    items = re.findall(r"const (\w+): \[u\d+; \d+\] = \[(.*?)\];", text, re.DOTALL)
    return {name: [int(number, 0) for number in re.findall(r"0x[0-9A-F]+|\d+", body)] for name, body in items}


def main() -> int:
    ours = of_source(Path(sys.argv[1]).read_text(encoding="utf-8"))
    channels = Channels()
    found = {
        "SCALE_FACTORS": {
            about: code for code, about in oracle.walk(channels.scale_factors, LONGEST_SCALE_FACTOR).items()
        }
    }
    for book in LARGEST:
        codes = oracle.walk(channels.spectral(book), LONGEST)
        found[f"SPECTRAL_{book}"] = {index_of(values, book): code for code, values in codes.items()}
    is_same = True
    for name, codes in found.items():
        known = {index: format(code & 0xFFFFFF, f"0{code >> 24}b") for index, code in enumerate(ours[name])}
        differences = codes.items() ^ known.items()
        is_same &= not differences
        print(f"{name}: {len(codes)} codes, {sorted(differences) or 'all as found'}")
    tables = {tuple(numbers): name for name, numbers in ours.items() if name.startswith("SWB")}
    for (index, rate), is_long in product(enumerate(RATES), (True, False)):
        bands = edges(index, is_long=is_long)
        print(rate, "long" if is_long else "short", tables.get(tuple(bands), bands))
        is_same &= tuple(bands) in tables
    return int(not is_same)


if __name__ == "__main__":
    sys.exit(main())
