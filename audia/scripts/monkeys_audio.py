"""Writes files of Monkey's Audio, because ffmpeg only reads them.

It undoes what the decoder of the library does, step by step. Only files of the versions 3.93 to 3.99 are written, with samples of 8 to 24 bits in two channels or one. Before version 3.98 the length of a frame follows from the version, so such a file has to be a single frame.
"""

import struct
import zlib
from dataclasses import dataclass, field

FILTERS = {
    1000: [],
    2000: [(16, 11)],
    3000: [(64, 11)],
    4000: [(256, 13), (32, 10)],
    5000: [(1280, 15), (256, 13), (16, 11)],
}
"""Lengths and scales by level, in the order of the encoder."""
CHANCES = [19578, 16582, 12257, 7906, 4576, 2366, 1170, 536, 261, 119, 65, 31, 19, 10, 6, 3, 3, 2]
OLD_CHANCES = [14824, 13400, 11124, 8507, 6139, 4177, 2755, 1756, 1104, 677, 415, 248, 150, 89, 54, 31, 19, 11, 7, 4, 2]
"""See `LICENSE_THIRD_PARTY`."""
SYMBOLS = 64
MAKES_HEADER, IS_8_BIT, IS_24_BIT = 1 << 5, 1, 1 << 3


def signed(value: int, bits: int = 32) -> int:
    value &= (1 << bits) - 1
    return value - (value >> (bits - 1) << bits)


@dataclass
class RangeWriter:
    """All bytes are one large number, which grows by 8 bits when the range gets too small."""

    chances: list[int]
    low: int = 0
    width: int = 1 << 7
    digits: int = 0

    def narrow(self, count: int, first: int, share: int = 1) -> None:
        while self.width <= 1 << 23:
            self.low <<= 8
            self.width <<= 8
            self.digits += 1
        self.width //= count
        self.low += self.width * first
        self.width *= share

    def symbol(self, symbol: int) -> None:
        chances = self.chances + [1] * (SYMBOLS - len(self.chances))
        self.narrow(1 << 16, sum(chances[:symbol]), chances[symbol])

    def to_bytes(self) -> bytes:
        return b"\0" + (self.low << 1).to_bytes(self.digits + 1, "big") + bytes(4)


@dataclass
class Channel:
    version: int
    filters: list["Filter"]
    level: int = 1 << 14
    bits: int = 10
    own: list[int] = field(default_factory=lambda: [360, 317, -109, 98])
    other: list[int] = field(default_factory=lambda: [0] * 5)
    own_changes: list[int] = field(default_factory=lambda: [0] * 4)
    other_changes: list[int] = field(default_factory=lambda: [0] * 5)
    last: int = 0
    last_other: int = 0

    def predict(self, sample: int, other: int) -> int:
        """What is left of a sample."""
        is_old = self.version < 3950
        number = sample - (self.last * 31 >> 5)
        faded = other - (self.last_other * 31 >> 5)
        self.last, self.last_other = sample, other
        predicted = sum(map(int.__mul__, self.own, self.own_changes))
        if is_old:
            predicted >>= 9
        else:
            self.other_changes = [faded, faded - self.other_changes[0], *self.other_changes[1:4]]
            predicted = predicted + (sum(map(int.__mul__, self.other, self.other_changes)) >> 1) >> 10
        rest = number - predicted

        def step(change: int) -> int:
            return -1 if change > 0 or (is_old and change == 0) else int(change < 0)

        direction = (rest < 0) - (rest > 0)
        self.own = [
            weight + step(change) * direction for weight, change in zip(self.own, self.own_changes, strict=True)
        ]
        if not is_old:
            self.other = [
                weight + step(change) * direction for weight, change in zip(self.other, self.other_changes, strict=True)
            ]
        self.own_changes = [number, number - self.own_changes[0], *self.own_changes[1:3]]
        for long_filter in self.filters:
            rest = long_filter.predict(rest)
        return rest

    def write(self, writer: RangeWriter, number: int) -> None:
        value = number * 2 - 1 if number > 0 else -number * 2
        if self.version >= 3990:
            divisor = max(self.level // 32, 1)
            quotient, rest = divmod(value, divisor)
            if quotient < SYMBOLS - 1:
                writer.symbol(quotient)
            else:
                writer.symbol(SYMBOLS - 1)
                writer.narrow(1 << 16, quotient >> 16)
                writer.narrow(1 << 16, quotient & 0xFFFF)
            if divisor < 1 << 16:
                writer.narrow(divisor, rest)
            else:
                shift = divisor.bit_length() - 16
                writer.narrow((divisor >> shift) + 1, rest >> shift)
                writer.narrow(1 << shift, rest & (1 << shift) - 1)
        else:
            bits = max(self.bits - 1, 0)
            quotient = value >> bits
            if quotient < SYMBOLS - 1:
                writer.symbol(quotient)
            else:
                writer.symbol(SYMBOLS - 1)
                bits, quotient = value.bit_length(), 0
                writer.narrow(1 << 5, bits)
            rest = value - (quotient << bits)
            writer.narrow(1 << min(bits, 16), rest & (1 << min(bits, 16)) - 1)
            if bits > 16:
                writer.narrow(1 << (bits - 16), rest >> 16)
        self.level += (value + 1) // 2 - (self.level + 16 >> 5)
        if self.bits and self.level < 1 << (self.bits + 4):
            self.bits -= 1
        elif self.level >= 1 << (self.bits + 5):
            self.bits += 1


class Filter:
    def __init__(self, version: int, length: int, shift: int) -> None:
        self.version, self.shift, self.length = version, shift, length
        self.weights, self.numbers, self.steps, self.mean = [0] * length, [0] * length, [0] * length, 0

    def predict(self, number: int) -> int:
        total = signed(sum(map(int.__mul__, self.weights, self.numbers)))
        rest = signed(number - (total + (1 << (self.shift - 1)) >> self.shift))
        if rest:
            sign = 1 if rest < 0 else -1
            self.weights = [
                signed(weight + sign * step, 16) for weight, step in zip(self.weights, self.steps, strict=True)
            ]
        size = abs(number)
        if self.version < 3980:
            step, places = 4 * (size > 0), (4, 8)
        else:
            step = 32 if size > self.mean * 3 else 16 if size > self.mean * 4 // 3 else 8 * (size > 0)
            change = size - self.mean
            self.mean += change // 16 if change >= 0 else -(-change // 16)
            places = (1, 2, 8)
        self.steps = [*self.steps[1:], step if number < 0 else -step]
        for place in places:
            self.steps[-1 - place] >>= 1
        self.numbers = [*self.numbers[1:], max(-0x8000, min(0x7FFF, number))]
        return rest


def code_frame(version: int, level: int, channels: int, bits: int, frames: list[tuple[int, ...]]) -> bytes:
    offset = 128 if bits == 8 else 0
    plain = b"".join((sample + offset & (1 << bits) - 1).to_bytes(bits // 8, "little") for f in frames for sample in f)
    checksum = zlib.crc32(plain) >> 1
    writer = RangeWriter(CHANCES if version >= 3990 else OLD_CHANCES)
    coders = [Channel(version, [Filter(version, *form) for form in FILTERS[level]]) for _ in range(channels)]
    last_middle = 0
    for frame in frames:
        if channels == 1:
            coders[0].write(writer, coders[0].predict(frame[0], 0))
            continue
        side = frame[1] - frame[0]
        middle = frame[0] + int(side / 2)
        if version < 3950:
            coders[0].write(writer, coders[0].predict(middle, 0))
            coders[1].write(writer, coders[1].predict(side, 0))
        else:
            coders[1].write(writer, coders[1].predict(side, last_middle))
            coders[0].write(writer, coders[0].predict(middle, side))
        last_middle = middle
    return struct.pack(">I", checksum) + writer.to_bytes()


def write_file(
    version: int, level: int, sample_rate: int, bits: int, frames: list[tuple[int, ...]], frame_samples: int
) -> bytes:
    channels = len(frames[0])
    parts = [frames[at : at + frame_samples] for at in range(0, len(frames), frame_samples)]
    coded = [code_frame(version, level, channels, bits, part) for part in parts]
    stream = b"".join(coded)
    stream += bytes(-len(stream) % 4)
    words = b"".join(stream[at : at + 4][::-1] for at in range(0, len(stream), 4))
    flags = MAKES_HEADER | {8: IS_8_BIT, 24: IS_24_BIT}.get(bits, 0)
    is_newer = version >= 3980
    start = (52 + 24 if is_newer else 32) + 4 * len(parts)
    offsets = [start + sum(map(len, coded[:index])) for index in range(len(parts))]
    table = struct.pack(f"<{len(parts)}I", *offsets)
    if is_newer:
        header = struct.pack(
            "<HHIIIHHI", level, flags, frame_samples, len(parts[-1]), len(parts), bits, channels, sample_rate
        )
        descriptor = struct.pack("<4sHHIIIIIII16x", b"MAC ", version, 0, 52, 24, len(table), 0, len(words), 0, 0)
    else:
        header = b""
        descriptor = struct.pack(
            "<4sHHHHIIIII", b"MAC ", version, level, flags, channels, sample_rate, 0, 0, len(parts), len(parts[-1])
        )
    return descriptor + header + table + words


def from_wav(wav: bytes, version: int, level: int, frame_samples: int) -> bytes:
    """The sound of a WAV file with integers that ffmpeg wrote."""
    channels, sample_rate, _, size, bits = struct.unpack_from("<HIIHH", wav, wav.index(b"fmt ") + 10)
    data = wav[wav.index(b"data", 12) + 8 :]
    width, offset = bits // 8, 128 if bits == 8 else 0
    samples = [
        int.from_bytes(data[at : at + width], "little", signed=bits > 8) - offset for at in range(0, len(data), width)
    ]
    frames = [tuple(samples[at : at + channels]) for at in range(0, len(samples), size // width)]
    return write_file(version, level, sample_rate, bits, frames, frame_samples)
