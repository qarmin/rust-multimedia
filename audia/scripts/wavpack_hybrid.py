"""Writes hybrid files of WavPack, whose sound is rounded, because ffmpeg only writes exact ones.

The sound is made up. Only what the exact files of ffmpeg lack is used: rounding with an error that follows the loudness and is shared out between both channels, samples whose lowest bits are always zero, and the checksum of a whole block.
"""

import math
import struct
from dataclasses import dataclass, field

HYBRID, FOLLOWS_LEVEL, BALANCES = 1 << 3, 1 << 9, 1 << 10
MONO, FIRST, LAST, HAS_CHECKSUM = 1 << 2, 1 << 11, 1 << 12, 1 << 28
SHIFT_AT, SIZE_AT, RATE_AT = 13, 18, 23
RATE_16000 = 5
VERSION = 0x410
TERMS, WEIGHTS, HISTORY, LEVELS, HYBRID_PROFILE, SOUND, CHECKSUM = 0x02, 0x03, 0x04, 0x05, 0x06, 0x0A, 0x2F
IS_LONG = 0x80
MOST_ONES = 16
LINE, HALF_LINE = 17, 18
FROM_RIGHT, CROSSED = -1, -3
STEP = 2
WORD = 0xFFFFFFFF


def to_number(logarithm: int) -> int:
    """The number of a logarithm to the base 2 with 8 bits behind the point."""
    mantissa = 0x100 | math.floor(256 * (2 ** ((logarithm & 0xFF) / 256) - 1) + 0.5)
    bits = logarithm >> 8
    return mantissa >> (9 - bits) if bits <= 9 else mantissa << (bits - 9)


def to_logarithm(number: int) -> int:
    number += number >> 9
    bits = number.bit_length()
    mantissa = (number << (9 - bits) if bits <= 9 else number >> (bits - 9)) & 0xFF
    return (bits << 8) + math.floor(256 * math.log2(1 + mantissa / 256) + 0.5)


@dataclass
class Bits:
    """The first bit is the lowest one of its byte."""

    values: list[int] = field(default_factory=list)

    def add(self, value: int, count: int) -> None:
        self.values += [value >> index & 1 for index in range(count)]

    def add_unary(self, count: int) -> None:
        self.values += [1] * count + [0]

    def add_count(self, value: int) -> None:
        self.add_unary(value.bit_length())
        self.add(value, max(value.bit_length() - 1, 0))

    def to_bytes(self) -> bytes:
        padded = self.values + [1] * (-len(self.values) % 16)
        return bytes(
            sum(bit << index for index, bit in enumerate(padded[at : at + 8])) for at in range(0, len(padded), 8)
        )


@dataclass
class Channel:
    levels: list[int]
    rate: int
    loudness: int = 0
    largest_error: int = 0

    def zone(self, size: int) -> tuple[int, int, int]:
        """The number of the zone, its first number and its size."""
        low = 0
        for index in range(3):
            slowness, level = 128 >> index, self.levels[index]
            width = (level >> 4) + 1
            if size < low + width:
                self.levels[index] -= (level + slowness - 2) // slowness * 2
                return index, low, width
            self.levels[index] += (level + slowness) // slowness * 5
            if index < 2:
                low += width
        zones = (size - low) // width
        return 2 + zones, low + zones * width, width

    def mean(self) -> int:
        return (self.loudness + 128) >> 8


@dataclass
class Predictor:
    term: int
    weights: list[int]
    history: list[list[int]]

    def source(self, channel: int, frame: list[int]) -> int:
        past = self.history[channel]
        if self.term == LINE:
            return 2 * past[-1] - past[-2]
        if self.term == HALF_LINE:
            return (3 * past[-1] - past[-2]) >> 1
        if self.term == FROM_RIGHT:
            return self.history[1][-1] if channel == 0 else frame[0]
        if self.term == CROSSED:
            return self.history[1 - channel][-1]
        return past[-self.term]

    def prediction(self, channel: int, source: int) -> int:
        return (self.weights[channel] * source + 512) >> 10

    def undo(self, channel: int, source: int, left_over: int) -> int:
        sample = left_over + self.prediction(channel, source)
        if source and left_over:
            self.weights[channel] += STEP if (source < 0) == (left_over < 0) else -STEP
            if self.term < 0:
                self.weights[channel] = max(-1024, min(1024, self.weights[channel]))
        return sample


def share_errors(channels: list[Channel]) -> None:
    rates = [channel.rate for channel in channels]
    if len(channels) == 2:
        balance = (channels[1].mean() - channels[0].mean() + rates[1] + 1) >> 1
        if balance > rates[0]:
            rates = [0, 2 * rates[0]]
        elif -balance > rates[0]:
            rates = [2 * rates[0], 0]
        else:
            rates = [rates[0] - balance, rates[0] + balance]
    for channel, rate in zip(channels, rates, strict=True):
        error = channel.mean() - rate
        channel.largest_error = to_number(error + 0x100) if error > -0x100 else 0


def add_below(bits: Bits, value: int, count: int) -> None:
    """A number below `count`, the lower ones with one bit less."""
    if count == 1:
        return
    low_bits = (count - 1).bit_length() - 1
    short_ones = (2 << low_bits) - count
    if value < short_ones:
        bits.add(value, low_bits)
    else:
        bits.add((value + short_ones) >> 1, low_bits)
        bits.add((value + short_ones) & 1, 1)


def add_rounded(bits: Bits, size: int, low: int, count: int, largest_error: int) -> int:
    high = low + count - 1
    if largest_error == 0:
        add_below(bits, size - low, count)
        return size
    while high - low > largest_error:
        middle = (high + low + 1) >> 1
        bits.add(size >= middle, 1)
        low, high = (middle, high) if size >= middle else (low, middle - 1)
    return (high + low + 1) >> 1


def add_zones(bits: Bits, parts: list[tuple[int, Bits]]) -> None:
    """Two zones are written together: the lowest bit of a number tells whether the next zone is not the lowest one."""
    followed = zip(parts, [*(zone for zone, _ in parts[1:]), 0], strict=True)
    is_known, is_higher = False, False
    for (zone, places), next_zone in followed:
        if is_known:
            is_known = False
        else:
            number = 2 * (zone - is_higher) + (next_zone > 0)
            bits.add_unary(min(number, MOST_ONES))
            if number >= MOST_ONES:
                bits.add_count(number - MOST_ONES)
            is_higher = next_zone > 0
            is_known = not is_higher
        bits.values += places.values


def part(name: int, body: bytes) -> bytes:
    words = len(body) // 2
    return struct.pack("<BB", name | IS_LONG, words & 0xFF) + struct.pack("<H", words >> 8) + body


def block(frames: list[list[int]], index: int, total: int, shift: int, terms: list[int], rate: int) -> bytes:
    count = len(frames[0])
    predictors = [Predictor(term, [0] * count, [[0] * 8 for _ in range(count)]) for term in terms]
    channels = [Channel([1024, 2048, 4096], rate) for _ in range(count)]
    checksum = WORD
    parts: list[tuple[int, Bits]] = []
    for frame in frames:
        # What each predictor makes of the samples of this moment.
        results = [[0] * count for _ in predictors]
        for at, (sample, channel) in enumerate(zip(frame, channels, strict=True)):
            sources = [predictor.source(at, result) for predictor, result in zip(predictors, results, strict=True)]
            predicted = sum(
                predictor.prediction(at, source) for predictor, source in zip(predictors, sources, strict=True)
            )
            left_over = sample - predicted
            size = ~left_over if left_over < 0 else left_over
            zone, low, width = channel.zone(size)
            if at == 0:
                share_errors(channels)
            places = Bits()
            size = add_rounded(places, size, low, width, channel.largest_error)
            channel.loudness += to_logarithm(size) - channel.mean()
            places.add(left_over < 0, 1)
            parts.append((zone, places))
            value = ~size if left_over < 0 else size
            for predictor, source, result in reversed(list(zip(predictors, sources, results, strict=True))):
                value = result[at] = predictor.undo(at, source, value)
            checksum = (checksum * 3 + value) & WORD
        for predictor, result in zip(predictors, results, strict=True):
            for past, value in zip(predictor.history, result, strict=True):
                past.append(value)
    bits = Bits()
    add_zones(bits, parts)

    known_terms = bytes(term + 5 | STEP << 5 for term in terms)
    levels = struct.pack("<3H", *(to_logarithm(level) for level in (1024, 2048, 4096)))
    profile = struct.pack("<H", 0) * count + struct.pack("<H", rate) * count
    past_samples = sum(1 if term < 0 else 2 if term >= LINE else term for term in terms)
    body = part(TERMS, known_terms) + part(WEIGHTS, bytes(len(terms) * count))
    body += part(HISTORY, bytes(2 * past_samples * count)) + part(LEVELS, levels * count)
    body += part(HYBRID_PROFILE, profile) + part(SOUND, bits.to_bytes())
    flags = 1 | HYBRID | FOLLOWS_LEVEL | FIRST | LAST | HAS_CHECKSUM | shift << SHIFT_AT | RATE_16000 << RATE_AT
    flags |= (15 - shift) << SIZE_AT | (MONO if count == 1 else BALANCES)
    fields = (len(body) + 24 + 6, VERSION, 0, 0, total, index, len(frames), flags, checksum)
    whole = b"wvpk" + struct.pack("<IHBBIIIII", *fields) + body
    total_sum = WORD
    for (word,) in struct.iter_unpack("<H", whole):
        total_sum = (total_sum * 3 + word) & WORD
    return whole + struct.pack("<BBI", CHECKSUM, 2, total_sum)


def hybrid(channels: int, bits: int, terms: list[int], rate: float) -> bytes:
    """`terms` has an even number of predictors, `rate` is how many bits a sample may take besides those that prediction saves."""
    seconds, sample_rate, block_samples = 0.2, 16000, 1200
    loudest = (1 << (bits - 1)) - 1

    def sample(channel: int, index: int) -> int:
        time = index / sample_rate
        tone = 0.5 * math.sin(2 * math.pi * (330 + 110 * channel) * time) * math.exp(-8 * (time % 0.07))
        noise = 0.05 * math.sin(1e4 * math.sin(78.233 * (index + 1) + channel))
        return round(loudest * (tone + noise) / (1 + channel))

    frames = [[sample(channel, index) for channel in range(channels)] for index in range(round(seconds * sample_rate))]
    return b"".join(
        block(frames[start : start + block_samples], start, len(frames), 16 - bits, terms, round(rate * 256))
        for start in range(0, len(frames), block_samples)
    )
