"""Musepack files with the right structure but random bits instead of sound, because no encoder is at hand. Written from the descriptions of the streams of versions 7 and 8 by the authors of Musepack, see `docs/SOURCES.md`."""

import random
import struct
import zlib

FRAME_SAMPLES = 1152
FRAMES_PER_PACKET = 4
SEED = 7


def version_7(frames: int, last_samples: int) -> bytes:
    """Words of 32 bits, lowest byte first, that are read from the highest bit on."""
    source = random.Random(SEED)
    middle_side_and_highest_band = 1 << 30 | 28 << 24
    exact_length = 1 << 31 | last_samples << 20
    words = [0x07 << 24 | int.from_bytes(b"MP+"[::-1]), frames, middle_side_and_highest_band, 0, 0, exact_length]
    bits = "".join(f"{word:032b}" for word in words) + f"{115:08b}"
    for index in range(frames):
        length = source.randrange(100, 900)
        bits += f"{length:020b}" + f"{source.getrandbits(length):0{length}b}"
        if index == frames - 1:
            bits += f"{last_samples:011b}"
    bits += "0" * (-len(bits) % 32)
    return b"".join(struct.pack("<I", int(bits[start : start + 32], 2)) for start in range(0, len(bits), 32))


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


def version_8(samples: int, silence: int) -> bytes:
    source = random.Random(SEED)
    channels, power_of_4 = 2, 1
    description = (
        bytes([8]) + number(samples) + number(silence) + bytes([27, (channels - 1) << 4 | 1 << 3 | power_of_4])
    )
    data = b"MPCK" + packet(b"SH", struct.pack(">I", zlib.crc32(description)) + description)
    data += packet(b"RG", bytes([1]) + bytes(8)) + packet(b"EI", bytes([0xA0, 1, 30, 0]))
    for _ in range(0, samples, FRAMES_PER_PACKET * FRAME_SAMPLES):
        data += packet(b"AP", source.randbytes(source.randrange(60, 400)))
    return data + packet(b"SE", b"")
