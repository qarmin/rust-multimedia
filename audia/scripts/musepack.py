"""Writes files of Musepack, because no free encoder is at hand and ffmpeg only reads them.

It undoes what the decoder of the library does, step by step, with the codes of `src/codecs/musepack/tables.rs`. The sound is random, but every band is legal, so all ways to code one can be used.
"""

import random
import re
import struct
import zlib
from collections.abc import Callable, Iterable
from dataclasses import dataclass, field, replace
from math import comb
from pathlib import Path

TABLES = Path(__file__).resolve().parent.parent / "src" / "codecs" / "musepack" / "tables.rs"
FRAME_SAMPLES = 1152
DELAY = 481
FRAMES_PER_PACKET = 4
LONG_FRAMES = 10 * FRAMES_PER_PACKET
"""That a long file repeats. Whole packets, so that no short one is in the middle."""
BANDS, CHANNELS, SLOTS = 32, 2, 36
NOISE = -1
NOISE_LEVEL = 20
SAMPLE_RATES = [44100, 48000, 37800, 32000]
HEADER_BITS = 6 * 32 + 8
LAST_SAMPLES_BITS = 11
LENGTH_BITS = 20

type Codes = dict[int, str]
type Pair[T] = tuple[T, T]


def read_tables() -> dict[str, Codes]:
    """The bits of every value by the name of the list."""
    tables = {}
    for name, body in re.findall(r"const (\w+): \[u16; \d+\] = \[(.*?)\];", TABLES.read_text(), re.DOTALL):
        codes: Codes = {}
        place = 0
        for entry in (int(number, 16) for number in re.findall(r"0x\w+", body)):
            length, value = entry >> 8, entry & 0xFF
            codes[value - (value >> 7 << 8)] = f"{place >> (16 - length):0{length}b}"
            place += 1 << (16 - length)
        tables[name] = codes
    return tables


CODES = read_tables()


def signed_byte(value: int) -> int:
    return (value & 0xFF) - ((value & 0x80) << 1)


def largest(quantizer: int) -> int:
    return quantizer if quantizer <= 4 else (1 << (quantizer - 2)) - 1


def plain(value: int, bits: int) -> str:
    return f"{value:0{bits}b}" if bits else ""


@dataclass
class Channel:
    """What a band holds of one channel."""

    quantizer: int = 0
    levels: list[int] = field(default_factory=lambda: [0, 0, 0])
    values: list[int] = field(default_factory=lambda: [0] * SLOTS)

    def sharing(self) -> int:
        first, second, third = self.levels
        return (first == second) << 1 | (second == third)


type Frame = list[tuple[Channel, Channel, bool]]
"""Both channels of every band, and whether they are the middle and the difference."""


@dataclass(frozen=True)
class Sound:
    """What the random frames are made of."""

    frames: int
    quantizers: tuple[int, ...]
    bands: int = 28
    is_joint: bool = True
    channels: int = 2
    rate: int = 44100
    seed: int = 7
    noise_from: int = BANDS
    """The first of the bands that hold nothing but noise, always of the same level."""
    is_noise_silent: bool = False
    loudest: int = 14
    quietest: int = 34

    def channel(self, source: random.Random, band: int) -> Channel:
        if band >= self.noise_from:
            return Channel() if self.is_noise_silent else Channel(NOISE, [NOISE_LEVEL] * 3)
        quantizer = source.choice(self.quantizers)
        if not quantizer:
            return Channel()
        first, second, third = (source.randint(self.loudest, self.quietest) for _ in range(3))
        levels = source.choice(([first] * 3, [first, first, second], [first, second, second], [first, second, third]))
        limit = largest(quantizer)
        # quiet parts and loud ones, for the codes that depend on it
        reach = [max(1, limit >> source.choice((0, 0, 1, 3))) for _ in range(6)]
        density = source.choice((1, 1, 0.5, 0.1))
        values = [
            source.randint(-reach[at // 6], reach[at // 6]) if source.random() < density else 0 for at in range(SLOTS)
        ]
        return Channel(quantizer, levels, values)

    def make(self) -> list[Frame]:
        source = random.Random(self.seed)
        frames = []
        for _ in range(self.frames):
            used = source.choice((self.bands, self.bands, self.bands - 1, self.bands // 2))
            if self.noise_from < BANDS:
                used = self.bands
            frame: Frame = []
            for band in range(self.bands):
                channels = [
                    self.channel(source, band) if band < used and index < self.channels else Channel()
                    for index in range(CHANNELS)
                ]
                can_join = self.is_joint and band < self.noise_from and any(channel.quantizer for channel in channels)
                frame.append((channels[0], channels[1], can_join and source.random() < 0.5))
            frames.append(frame)
        return frames


def coded(frame: Frame) -> Iterable[tuple[int, int, Channel]]:
    for band, (first, second, _) in enumerate(frame):
        for index, channel in enumerate((first, second)):
            if channel.quantizer:
                yield band, index, channel


def samples_7(channel: Channel, variant: int) -> str:
    quantizer, values = channel.quantizer, channel.values
    if quantizer == NOISE:
        return ""
    if quantizer >= 8:
        return "".join(plain(value + largest(quantizer), quantizer - 1) for value in values)
    codes = CODES[f"OLD_SAMPLES_{quantizer}_{variant}"]
    together = {1: 3, 2: 2}.get(quantizer, 1)
    if together == 1:
        return plain(variant, 1) + "".join(codes[value] for value in values)
    steps = 2 * quantizer + 1
    groups = [values[at : at + together] for at in range(0, SLOTS, together)]
    numbers = [sum((value + quantizer) * steps**place for place, value in enumerate(group)) for group in groups]
    return plain(variant, 1) + "".join(codes[number] for number in numbers)


@dataclass
class Writer7:
    is_joint: bool
    refresh: int
    """Frames after which all levels are written out, 0 for never."""
    last: dict[tuple[int, int], int] = field(default_factory=dict)
    source: random.Random = field(default_factory=lambda: random.Random(1))

    def level(self, last: int | None, level: int) -> str:
        change = None if last is None else level - last
        codes = CODES["OLD_LEVELS"]
        return codes[change] if change in codes and change != 8 else codes[8] + plain(level, 6)

    def frame(self, number: int, frame: Frame) -> str:
        bits = ""
        below: list[int | None] = [None, None]
        for first, second, is_joined in frame:
            for index, quantizer in enumerate((first.quantizer, second.quantizer)):
                codes = CODES["OLD_QUANTIZERS"]
                before = below[index]
                change = 4 if before is None else quantizer - before
                if before is None:
                    bits += plain(quantizer, 4)
                else:
                    bits += codes[change] if change in codes and change != 4 else codes[4] + plain(quantizer, 4)
                below[index] = quantizer
            if self.is_joint and (first.quantizer or second.quantizer):
                bits += plain(is_joined, 1)
        bits += "".join(CODES["OLD_SHARING"][channel.sharing()] for _, _, channel in coded(frame))
        for band, index, channel in coded(frame):
            is_fresh = self.refresh and number % self.refresh == 0
            last = None if is_fresh else self.last.get((band, index), 0)
            first, second, third = channel.levels
            bits += self.level(last, first)
            bits += self.level(first, second) if second != first else ""
            bits += self.level(second, third) if third != second else ""
            self.last[band, index] = third
        return bits + "".join(samples_7(channel, self.source.randint(0, 1)) for _, _, channel in coded(frame))


def to_words(bits: str) -> bytes:
    """Words of 32 bits, lowest byte first, that are read from the highest bit on."""
    bits += "0" * (-len(bits) % 32)
    return b"".join(struct.pack("<I", int(bits[start : start + 32], 2)) for start in range(0, len(bits), 32))


def header_7(frames: int, sound: Sound, last_samples: int, refresh: int) -> str:
    form = sound.is_joint << 30 | (sound.bands - 1) << 24 | SAMPLE_RATES.index(sound.rate) << 16
    ending = bool(last_samples) << 31 | last_samples << 20 | bool(refresh) << 19
    words = [0x07 << 24 | int.from_bytes(b"MP+"[::-1]), frames, form, 0, 0, ending]
    return "".join(plain(word, 32) for word in words) + plain(115, 8)


def version_7(sound: Sound, last_samples: int, refresh: int = 0) -> bytes:
    """Without a number of used samples in the last frame the length is not exact."""
    frames = sound.make()
    counted = len(frames) - (last_samples + DELAY > FRAME_SAMPLES)
    writer = Writer7(sound.is_joint, refresh)
    bits = [header_7(counted, sound, last_samples, refresh)]
    for number, frame in enumerate(frames):
        if number == counted:
            bits.append(plain(last_samples, LAST_SAMPLES_BITS))
        coded_frame = writer.frame(number, frame)
        bits.append(plain(len(coded_frame), LENGTH_BITS) + coded_frame)
    if counted == len(frames):
        bits.append(plain(last_samples, LAST_SAMPLES_BITS))
    return to_words("".join(bits))


def below(value: int, count: int) -> str:
    """A number below `count`; the lowest ones take a bit less."""
    bits = (count - 1).bit_length()
    short_codes = (1 << bits) - count
    return plain(value, bits - 1) if value < short_codes else plain(value + short_codes, bits)


def choice(chosen: list[bool]) -> str:
    """Which ones are meant, when some are but not all."""
    count = len(chosen)
    if 2 * sum(chosen) > count:
        chosen = [not is_chosen for is_chosen in chosen]
    left = total = sum(chosen)
    number = 0
    for index, is_chosen in zip(range(count - 1, -1, -1), chosen, strict=True):
        if is_chosen:
            number += comb(index, left)
            left -= 1
    return plain(number, 30) if (total, count) == (16, 32) else below(number, comb(count, total))


def grouped(channel: Channel) -> str:
    bits = ""
    for start in (0, SLOTS // 2):
        values = channel.values[start : start + SLOTS // 2]
        chosen = [value != 0 for value in values]
        bits += CODES["COUNTS"][sum(chosen)]
        bits += choice(chosen) if 0 < sum(chosen) < len(chosen) else ""
        bits += "".join(plain(value > 0, 1) for value in values if value)
    return bits


def samples_8(channel: Channel) -> str:
    quantizer, values = channel.quantizer, channel.values
    if quantizer == NOISE:
        return ""
    if quantizer == 1:
        return grouped(channel)
    if quantizer in (3, 4):
        codes = CODES[f"PAIRS_{2 * quantizer + 1}"]
        pairs = zip(values[::2], values[1::2], strict=True)
        return "".join(codes[signed_byte(second << 4 | first & 15)] for first, second in pairs)
    if quantizer >= 9:
        low = quantizer - 9
        numbers = [value + largest(quantizer) for value in values]
        codes = CODES["SAMPLES_HIGH"]
        return "".join(codes[signed_byte(number >> low)] + plain(number & (1 << low) - 1, low) for number in numbers)
    limit = {2: 3, 5: 1, 6: 3, 7: 4, 8: 8}[quantizer]
    loudness = 2 * limit
    bits = ""
    together = 3 if quantizer == 2 else 1
    name = "TRIPLES" if quantizer == 2 else f"SAMPLES_{quantizer}"
    for group in (values[at : at + together] for at in range(0, SLOTS, together)):
        number = sum((value + 2) * 5**place for place, value in enumerate(group)) if together == 3 else group[0]
        bits += CODES[f"{name}_{'LOUD' if loudness > limit else 'QUIET'}"][number]
        loudness = loudness // 2 + sum(map(abs, group))
    return bits


@dataclass
class Writer8:
    is_joint: bool
    most_bands: int
    bands: int | None = None
    last: dict[tuple[int, int], int] = field(default_factory=dict)

    def level(self, last: int, level: int, name: str, large: int) -> str:
        change = (level - last + 31) & 127
        return CODES[name][large] + plain(change - 64, 6) if change >= 64 else CODES[name][change]

    def levels(self, band: int, index: int, channel: Channel) -> str:
        first, second, third = channel.levels
        last = self.last.get((band, index))
        bits = plain(first + 6, 7) if last is None else self.level(last, first, "LEVELS_BETWEEN", 64)
        bits += self.level(first, second, "LEVELS_INSIDE", 31) if second != first else ""
        bits += self.level(second, third, "LEVELS_INSIDE", 31) if third != second else ""
        self.last[band, index] = third
        return bits

    def frame(self, frame: Frame) -> str:
        bands = max((band + 1 for band, _, _ in coded(frame)), default=0)
        bits = below(bands, self.most_bands + 1) if self.bands is None else CODES["BANDS"][(bands - self.bands) % 33]
        self.bands = bands
        above = [0, 0]
        for first, second, _ in reversed(frame[:bands]):
            for index, quantizer in enumerate((first.quantizer, second.quantizer)):
                name = "QUANTIZERS_HIGH" if above[index] > 2 else "QUANTIZERS_LOW"
                bits += CODES[name][(quantizer - above[index]) % 17]
                above[index] = quantizer
        joined = [is_joined for first, second, is_joined in frame[:bands] if first.quantizer or second.quantizer]
        if self.is_joint and bands:
            bits += below(sum(joined), len(joined) + 1)
            bits += choice(joined) if 0 < sum(joined) < len(joined) else ""
        for first, second, _ in frame[:bands]:
            if first.quantizer and second.quantizer:
                bits += CODES["SHARING_OF_BOTH"][first.sharing() << 2 | second.sharing()]
            elif first.quantizer or second.quantizer:
                bits += CODES["SHARING"][(first if first.quantizer else second).sharing()]
        bits += "".join(self.levels(band, index, channel) for band, index, channel in coded(frame))
        return bits + "".join(samples_8(channel) for _, _, channel in coded(frame))


def number(value: int) -> bytes:
    """7 bits in each byte, the highest first; all but the last byte have the highest bit set."""
    digits = [value & 0x7F]
    while value := value >> 7:
        digits.append(value & 0x7F | 0x80)
    return bytes(reversed(digits))


def packet(name: bytes, content: bytes) -> bytes:
    """The length counts the header, whose size depends on the length."""
    header_bytes = next(size for size in range(3, 12) if len(name + number(size + len(content))) == size)
    return name + number(header_bytes + len(content)) + content


def start_8(sound: Sound, samples: int, silence: int) -> bytes:
    power_of_4 = 1
    description = bytes([8]) + number(samples) + number(silence)
    description += bytes([SAMPLE_RATES.index(sound.rate) << 5 | sound.bands - 2])
    description += bytes([(sound.channels - 1) << 4 | sound.is_joint << 3 | power_of_4])
    data = b"MPCK" + packet(b"SH", struct.pack(">I", zlib.crc32(description)) + description)
    return data + packet(b"RG", bytes([1]) + bytes(8)) + packet(b"EI", bytes([0xA0, 1, 30, 0]))


def packets_8(sound: Sound, frames: list[Frame]) -> bytes:
    """Every packet can be decoded without those in front of it."""
    data = b""
    for start in range(0, len(frames), FRAMES_PER_PACKET):
        writer = Writer8(sound.is_joint, sound.bands)
        bits = "".join(writer.frame(frame) for frame in frames[start : start + FRAMES_PER_PACKET])
        bits += "0" * (-len(bits) % 8)
        data += packet(b"AP", int(bits, 2).to_bytes(len(bits) // 8))
    return data


def version_8(sound: Sound, last_samples: int, silence: int = 0) -> bytes:
    """As with version 7, `last_samples` of the last frame are used, but here the delay is always part of the frames."""
    frames = sound.make()
    samples = (len(frames) - 1) * FRAME_SAMPLES + last_samples - DELAY
    return start_8(sound, samples, silence) + packets_8(sound, frames) + packet(b"SE", b"")


def write_long(path: Path, least_samples: int = 0, least_bytes: int = 0) -> None:
    """A file of version 8 that repeats the same packets."""
    sound = Sound(LONG_FRAMES, ALL_8)
    packets = packets_8(sound, sound.make())
    samples = LONG_FRAMES * FRAME_SAMPLES
    loops = max(least_samples // samples, least_bytes // len(packets)) + 1
    with path.open("wb") as file:
        file.write(start_8(sound, loops * samples - DELAY, 0))
        for _ in range(loops):
            file.write(packets)
        file.write(packet(b"SE", b""))


def counts_all_frames(data: bytes) -> bytes:
    """A file of version 7 whose last frame, which holds only the end of the delayed sound, is counted like the others, because ffmpeg does not play it otherwise."""
    bits = "".join(plain(word, 32) for (word,) in struct.iter_unpack("<I", data))
    counted = int(bits[32:64], 2)
    place = HEADER_BITS
    for _ in range(counted):
        place += LENGTH_BITS + int(bits[place : place + LENGTH_BITS], 2)
    rest = bits[place + LAST_SAMPLES_BITS :]
    return to_words(bits[:32] + plain(counted + 1, 32) + bits[64:160] + "0" * 32 + bits[192:place] + rest)


def played(data: bytes) -> tuple[int, int]:
    """The first decoded sample that is to be played, and the number of them."""
    if data.startswith(b"MP+"):
        frames, ending = struct.unpack_from("<I12xI", data, 4)
        last_samples = ending >> 20 & 0x7FF if ending >> 31 else FRAME_SAMPLES - DELAY
        return DELAY, (frames - 1) * FRAME_SAMPLES + last_samples
    numbers = []
    place = 12
    for _ in range(2):
        value = 0
        while data[place] & 0x80:
            value = value << 7 | data[place] & 0x7F
            place += 1
        numbers.append(value << 7 | data[place])
        place += 1
    samples, silence = numbers
    return DELAY + silence, samples - silence


ALL_7 = (0, 1, 2, 3, 4, 5, 6, 7, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 15)
ALL_8 = (0, 1, 2, 3, 4, 5, 6, 7, 8, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 15)
FEW = (0, 0, 0, 1, 2, 3, 4)
NOISY = Sound(12, FEW, 16, noise_from=8)


@dataclass(frozen=True)
class File:
    data: bytes
    twin: bytes
    """Sounds as this one should, and ffmpeg plays all of it."""

    def trim(self) -> str:
        start, samples = played(self.data)
        return f"start_sample={start}:end_sample={start + samples}"


def of_version_7(sound: Sound, last_samples: int, refresh: int = 0) -> File:
    data = version_7(sound, last_samples, refresh)
    return File(data, counts_all_frames(data) if last_samples + DELAY > FRAME_SAMPLES else data)


def of_version_8(sound: Sound, last_samples: int, silence: int = 0) -> File:
    data = version_8(sound, last_samples, silence)
    return File(data, data)


def without_noise(write: Callable[[Sound], bytes]) -> File:
    """Every decoder makes other noise, so the twin has none."""
    return File(write(NOISY), write(replace(NOISY, is_noise_silent=True)))


FILES: dict[str, Callable[[], File]] = {
    "musepack/version_7.mpc": lambda: of_version_7(Sound(10, ALL_7), 1000),
    "musepack/version_7_fast_seek.mpc": lambda: of_version_7(
        Sound(48, FEW, 12, is_joint=False, rate=48000), 0, refresh=16
    ),
    "musepack/version_8.mpc": lambda: of_version_8(Sound(11, ALL_8, BANDS), 900, silence=1500),
    "musepack/version_8_mono.mpc": lambda: of_version_8(Sound(9, FEW, 20, channels=1, rate=32000), 500),
    "musepack_noise/version_7.mpc": lambda: without_noise(lambda sound: version_7(sound, 300)),
    "musepack_noise/version_8.mpc": lambda: without_noise(lambda sound: version_8(sound, 1000)),
}
