"""Writes WAV files of IMA ADPCM with 2, 3 or 5 bits for a sample, because ffmpeg only reads them."""

import struct

STEPS = [
    7,
    8,
    9,
    10,
    11,
    12,
    13,
    14,
    16,
    17,
    19,
    21,
    23,
    25,
    28,
    31,
    34,
    37,
    41,
    45,
    50,
    55,
    60,
    66,
    73,
    80,
    88,
    97,
    107,
    118,
]
STEPS += [
    130,
    143,
    157,
    173,
    190,
    209,
    230,
    253,
    279,
    307,
    337,
    371,
    408,
    449,
    494,
    544,
    598,
    658,
    724,
    796,
    876,
    963,
    1060,
]
STEPS += [
    1166,
    1282,
    1411,
    1552,
    1707,
    1878,
    2066,
    2272,
    2499,
    2749,
    3024,
    3327,
    3660,
    4026,
    4428,
    4871,
    5358,
    5894,
    6484,
]
STEPS += [
    7132,
    7845,
    8630,
    9493,
    10442,
    11487,
    12635,
    13899,
    15289,
    16818,
    18500,
    20350,
    22385,
    24623,
    27086,
    29794,
    32767,
]
MOVES = {2: [-1, 2], 3: [-1, -1, 1, 2], 5: [-1] * 8 + [1, 2, 4, 6, 8, 10, 13, 16]}
GROUP_WORDS = {2: 1, 3: 3, 5: 5}
"""Words of 4 bytes that hold a whole number of codes. Those of the channels alternate."""
HEADER = struct.Struct("<HHIIHHHH")
TAG = 0x11


def encode(samples: list[int], bits: int, index: int) -> tuple[bytes, int]:
    """The codes of a channel behind its first sample, and the place of the step behind them."""
    sample, codes, sign = samples[0], 0, 1 << (bits - 1)
    for count, wanted in enumerate(samples[1:]):
        step = STEPS[index]
        size = min(abs(wanted - sample) * sign // (2 * step), sign - 1)
        parts = [step >> (bits - 2 - bit) for bit in range(bits - 1) if size >> bit & 1]
        change = (step >> (bits - 1)) + sum(parts)
        is_negative = wanted < sample
        sample = max(-32768, min(32767, sample - change if is_negative else sample + change))
        index = max(0, min(len(STEPS) - 1, index + MOVES[bits][size]))
        codes |= (size | (sign if is_negative else 0)) << (count * bits)
    return codes.to_bytes((len(samples) - 1) * bits // 8, "little"), index


def from_wav(wav: bytes, bits: int, groups: int = 8) -> bytes:
    """`wav` has samples of 16 bits and the usual short header. What does not fill a block is left out."""
    place = wav.index(b"fmt ") + 8
    _, channels, rate, *_ = HEADER.unpack_from(wav[: place + 16] + bytes(4), place)
    start = wav.index(b"data") + 8
    sound = wav[start:]
    sound = struct.unpack(f"<{len(sound) // 2}h", sound[: len(sound) // 2 * 2])
    planes = [sound[channel::channels] for channel in range(channels)]
    words = GROUP_WORDS[bits] * groups
    block_samples = 1 + words * 32 // bits
    align = channels * 4 * (1 + words)
    indexes = [0] * channels
    data = b""
    for first in range(0, len(planes[0]) - block_samples + 1, block_samples):
        header, columns = b"", []
        for channel, plane in enumerate(planes):
            samples = list(plane[first : first + block_samples])
            header += struct.pack("<hBB", samples[0], indexes[channel], 0)
            codes, indexes[channel] = encode(samples, bits, indexes[channel])
            columns.append([codes[at : at + 4] for at in range(0, len(codes), 4)])
        data += header + b"".join(word for row in zip(*columns, strict=True) for word in row)
    fields = HEADER.pack(TAG, channels, rate, rate * align // block_samples, align, bits, 2, block_samples)
    body = b"WAVEfmt " + struct.pack("<I", len(fields)) + fields + b"data" + struct.pack("<I", len(data)) + data
    return b"RIFF" + struct.pack("<I", len(body)) + body
