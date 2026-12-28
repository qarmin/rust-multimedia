"""Makes HE-AAC of the plain AAC that ffmpeg writes, because no free encoder of it is at hand.

The descriptions of high frequencies and of stereo are random but legal: they do not fit the sound, they only use as much of the format as possible. The codes are read from `src/codecs/aac/sbr/tables.rs`.
"""

import random
import re
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path

TABLES = Path(__file__).resolve().parent.parent / "src" / "codecs" / "aac" / "sbr" / "tables.rs"
HEADER_BYTES = 7
FILL_ELEMENT = 6
END_ELEMENT = 7
REPLICATION = 13
PARAMETRIC_STEREO = 2
START, STOP = 4, 8
FINE_BANDS, COARSE_BANDS, NOISE_BANDS = 16, 8, 3
"""They follow from the sample rate 44100, `START` and `STOP`."""
STEREO_BANDS = 20
FRAMES_PER_HEADER = 6
STEPS_OF_NOISE = 30
"""The standard allows 31, but ffmpeg does not take it."""
CODE_BITS = 24


class Bits:
    def __init__(self) -> None:
        self.text = ""

    def add(self, value: int, count: int) -> None:
        self.text += f"{value:0{count}b}" if count else ""

    def to_bytes(self) -> bytes:
        padded = self.text + "0" * (-len(self.text) % 8)
        return int(padded or "0", 2).to_bytes(len(padded) // 8, "big")


class Codes:
    """Codes of differences, from the lowest to the highest."""

    def __init__(self, name: str) -> None:
        found = re.search(rf"const {name}: \[u16; \d+\] = \[(.*?)\];", TABLES.read_text(), re.DOTALL)
        if not found:
            message = f"no codes {name} in {TABLES}"
            raise ValueError(message)
        entries = [int(entry, 16) for entry in re.findall(r"0x[0-9a-f]+", found[1])]
        self.zero = len(entries) // 2
        self.codes: dict[int, str] = {}
        place = 0
        for entry in entries:
            length, value = entry >> 7, entry & 0x7F
            self.codes[value - self.zero] = f"{place >> (CODE_BITS - length):0{length}b}"
            place += 1 << (CODE_BITS - length)

    def add(self, bits: Bits, difference: int) -> None:
        bits.text += self.codes[difference]


@dataclass
class Grid:
    """How a frame is divided in time."""

    envelopes: int
    is_fixed: bool
    is_fine: bool
    fields: str


GRIDS = [
    Grid(1, True, True, "00001"),
    Grid(2, True, False, "00010"),
    Grid(4, True, True, "00101"),
    # Ends two units late, and the next one begins there.
    Grid(2, False, True, "011001101011"),
    Grid(2, False, False, "101001010000"),
]
"""They are used one after the other."""


@dataclass
class Meaning:
    """What the levels of a channel stand for: the codes of envelopes and of noise, the first value and the range."""

    envelope: str
    noise: str
    first_bits: int
    lowest: int
    highest: int
    noise_highest: int


LEVEL = Meaning("ENV", "NOISE", 7, 12, 34, STEPS_OF_NOISE)
BALANCE = Meaning("BAL", "NOISE_BAL", 6, 6, 18, 12)
"""Values of the balance are halves of what they count for."""


class Writer:
    def __init__(self, channels: int, seed: int) -> None:
        self.random = random.Random(seed)
        self.channels = channels
        names = ("T_ENV_15", "F_ENV_15", "T_ENV_30", "F_ENV_30", "T_BAL_15", "F_BAL_15", "T_BAL_30", "F_BAL_30")
        names += ("T_NOISE", "T_NOISE_BAL", "T_IID", "F_IID", "T_IID_FINE", "F_IID_FINE", "T_ICC", "F_ICC")
        self.codes = {name: Codes(name) for name in names}
        self.last: dict[tuple[str, int], tuple[object, list[int]]] = {}

    def walk(self, count: int, lowest: int, highest: int, step: int) -> list[int]:
        value = self.random.randint(lowest, highest)
        values = [value]
        for _ in range(count - 1):
            value = min(max(value + self.random.randint(-step, step), lowest), highest)
            values.append(value)
        return values

    def directions(self, key: tuple[str, int], kinds: list[object], *, may_refer: bool) -> list[bool]:
        """Whether each list of values counts from the one before. That one has to be of the same kind."""
        before = self.last.get(key, (None, []))[0] if may_refer else None
        result = []
        for kind in kinds:
            result.append(kind == before and self.random.random() < 0.6)
            before = kind
        return result

    def add_values(
        self,
        bits: Bits,
        key: tuple[str, int],
        kind: object,
        values: list[int],
        codes: tuple[str, str],
        first_bits: int,
        *,
        is_in_time: bool,
    ) -> None:
        """`first_bits` is 0 when the first value is coded like the others."""
        if is_in_time:
            for value, before in zip(values, self.last[key][1], strict=True):
                self.codes[codes[0]].add(bits, value - before)
        else:
            before = 0
            for index, value in enumerate(values):
                if index == 0 and first_bits:
                    bits.add(value, first_bits)
                else:
                    self.codes[codes[1]].add(bits, value - before)
                before = value
        self.last[key] = (kind, values)

    def add_header(self, bits: Bits) -> None:
        bits.add(1, 1)
        is_coarse = 1
        for value, count in ((is_coarse, 1), (START, 4), (STOP, 4), (0, 3), (0, 2), (0, 2)):
            bits.add(value, count)

    def add_levels(self, bits: Bits, frame: int, *, may_refer: bool) -> None:
        bits.add(0, 1)
        is_coupled = self.channels == 2 and frame % 4 >= 2
        if self.channels == 2:
            bits.add(int(is_coupled), 1)
        grid = GRIDS[frame % len(GRIDS)]
        bits.text += grid.fields * (1 if is_coupled else self.channels)
        meanings = [LEVEL, BALANCE if is_coupled else LEVEL][: self.channels]
        is_undivided = grid.is_fixed and grid.envelopes == 1
        kinds: list[object] = [(is_coupled, is_undivided, grid.is_fine)] * grid.envelopes
        noise_kinds: list[object] = [is_coupled] * min(grid.envelopes, 2)
        ways = []
        for channel in range(self.channels):
            envelopes = self.directions(("envelope", channel), kinds, may_refer=may_refer)
            noises = self.directions(("noise", channel), noise_kinds, may_refer=may_refer)
            bits.text += "".join(str(int(way)) for way in envelopes + noises)
            ways.append((envelopes, noises))
        for _ in range(1 if is_coupled else self.channels):
            for _ in range(NOISE_BANDS):
                bits.add(self.random.randint(0, 3), 2)

        def add_envelopes(channel: int) -> None:
            meaning = meanings[channel]
            steps = "15" if is_undivided else "30"
            scale = 1 if is_undivided else 2
            names = (f"T_{meaning.envelope}_{steps}", f"F_{meaning.envelope}_{steps}")
            first_bits = meaning.first_bits - scale + 1
            count = FINE_BANDS if grid.is_fine else COARSE_BANDS
            for kind, way in zip(kinds, ways[channel][0], strict=True):
                values = self.walk(count, meaning.lowest // scale, meaning.highest // scale, 3)
                self.add_values(bits, ("envelope", channel), kind, values, names, first_bits, is_in_time=way)

        def add_noises(channel: int) -> None:
            meaning = meanings[channel]
            names = (f"T_{meaning.noise}", "F_BAL_30" if meaning is BALANCE else "F_ENV_30")
            for kind, way in zip(noise_kinds, ways[channel][1], strict=True):
                values = self.walk(NOISE_BANDS, 0, meaning.noise_highest, 5)
                self.add_values(bits, ("noise", channel), kind, values, names, 5, is_in_time=way)

        if is_coupled:
            for channel in range(self.channels):
                add_envelopes(channel)
                add_noises(channel)
        else:
            for add in (add_envelopes, add_noises):
                for channel in range(self.channels):
                    add(channel)
        for _ in range(self.channels):
            has_tones = frame % 3 == 1
            bits.add(int(has_tones), 1)
            for _ in range(FINE_BANDS if has_tones else 0):
                bits.add(int(self.random.random() < 0.2), 1)

    def stereo(self, frame: int) -> Bits:
        """The parameters of stereo, which change four times in some frames and not at all in others."""
        bits = Bits()
        is_fine = frame // FRAMES_PER_HEADER % 2 == 1
        has_header = frame % FRAMES_PER_HEADER == 0
        bits.add(int(has_header), 1)
        if has_header:
            coherence_mode = 4 if frame // FRAMES_PER_HEADER % 3 == 2 else 1
            for value, count in ((1, 1), (4 if is_fine else 1, 3), (1, 1), (coherence_mode, 3), (0, 1)):
                bits.add(value, count)
        number = 1 if has_header else self.random.randint(0, 3)
        bits.add(0, 1)
        bits.add(number, 2)
        count = [0, 1, 2, 4][number]
        most = 15 if is_fine else 7
        lists = [("intensity", "IID_FINE" if is_fine else "IID", -most, most), ("coherence", "ICC", 0, 7)]
        for name, codes, lowest, highest in lists:
            ways = self.directions((name, 0), [is_fine] * count, may_refer=not has_header)
            for way in ways:
                bits.add(int(way), 1)
                values = self.walk(STEREO_BANDS, lowest, highest, 4)
                names = (f"T_{codes}", f"F_{codes}")
                self.add_values(bits, (name, 0), is_fine, values, names, 0, is_in_time=way)
        return bits

    def frame(self, number: int, *, has_stereo: bool) -> Bits:
        """What a frame gets behind its sound, without the kind of the element."""
        bits = Bits()
        bits.add(REPLICATION, 4)
        has_header = number % FRAMES_PER_HEADER == 0
        if has_header:
            self.add_header(bits)
        else:
            bits.add(0, 1)
        self.add_levels(bits, number, may_refer=not has_header)
        bits.add(int(has_stereo), 1)
        if has_stereo:
            stereo = Bits()
            stereo.add(PARAMETRIC_STEREO, 2)
            stereo.text += self.stereo(number).text
            add_long_count(bits, len(stereo.to_bytes()), 4)
            bits.text += "".join(f"{byte:08b}" for byte in stereo.to_bytes())
        return bits


def add_long_count(bits: Bits, count: int, width: int, *, is_fill: bool = False) -> None:
    """A count whose highest value says that another byte is to be added; that of a fill element counts one more."""
    most = (1 << width) - 1
    bits.add(min(count, most), width)
    if count >= most:
        bits.add(count - most + int(is_fill), 8)


def frames_of(adts: bytes) -> Iterator[bytes]:
    at = 0
    while at < len(adts):
        size = int.from_bytes(adts[at + 3 : at + 6], "big") >> 5 & 0x1FFF
        yield adts[at : at + size]
        at += size


def with_high_bands(adts: bytes, *, channels: int, has_stereo: bool = False) -> bytes:
    """`adts` has a core of 22050 Hz whose frames have a header without checksum."""
    writer = Writer(channels, 1)
    result = b""
    for number, frame in enumerate(frames_of(adts)):
        body = Bits()
        text = "".join(f"{byte:08b}" for byte in frame[HEADER_BYTES:])
        # The last bit that is set belongs to the end element.
        body.text = text[: text.rindex("1") - 2]
        extension = writer.frame(number, has_stereo=has_stereo).to_bytes()
        body.add(FILL_ELEMENT, 3)
        add_long_count(body, len(extension), 4, is_fill=True)
        body.text += "".join(f"{byte:08b}" for byte in extension)
        body.add(END_ELEMENT, 3)
        data = body.to_bytes()
        header = int.from_bytes(frame[:HEADER_BYTES], "big") & ~(0x1FFF << 13)
        header |= (HEADER_BYTES + len(data)) << 13
        result += header.to_bytes(HEADER_BYTES, "big") + data
    return result
