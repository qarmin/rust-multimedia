"""Packs sound like DVD-Audio does, which ffmpeg cannot write: PCM in the private stream 0xa0 and MLP in 0xa1, each packet with its own fields in front."""

import struct
from collections.abc import Callable

PACK_BYTES = 2048
PACK_HEADER = bytes.fromhex("000001ba440004000401010c43f8")
SYSTEM_HEADER = bytes.fromhex("000001bb000c80c4e104a07fb8c040bde00a")
"""It stands in the first pack of a disc and tells that the file begins there."""
PRIVATE = b"\0\0\1\xbd"
FILLER = b"\0\0\1\xbe"
LEAD_BYTES = 6
"""The kind, a number, the length of what follows them and the place of the first unit."""
TIME_RATE = 90_000
UNITS_PER_SECOND = 1200
RATES = {48_000: 0, 96_000: 1}
BITS = {16: 0, 24: 2}


def packed(sound: bytes, kind: int, fields: bytes, units: list[int], group: int) -> bytes:
    """`units` are the places where units begin, which come at a steady rate; `group` are the bytes that stay together."""
    out, place, number, unit = bytearray(), 0, 0, 0
    fields_bytes = LEAD_BYTES + len(fields)
    while place < len(sound):
        header = PACK_HEADER if number else PACK_HEADER + SYSTEM_HEADER
        room = (PACK_BYTES - len(header) - 14 - fields_bytes) // group * group
        part = sound[place : place + room]
        while unit < len(units) and units[unit] < place:
            unit += 1
        first = units[unit] - place if unit < len(units) else room
        pointer = first + fields_bytes - 5 if first < len(part) else 0
        time = TIME_RATE + unit * TIME_RATE // UNITS_PER_SECOND
        stamp = [
            0x21 | time >> 29 & 0xE,
            time >> 22 & 0xFF,
            time >> 14 & 0xFF | 1,
            time >> 7 & 0xFF,
            time << 1 & 0xFF | 1,
        ]
        lead = struct.pack(">BBBBH", kind, number % 32, 0, fields_bytes - 4, pointer)
        body = lead + fields + part
        left = PACK_BYTES - len(header) - 14 - len(body)
        # Too little for a packet of filler, which goes into the header instead.
        stuffing = b"\xff" * (left if left < 6 else 0)
        body = bytes([0x80, 0x80, 5 + len(stuffing), *stamp]) + stuffing + body
        pack = header + PRIVATE + struct.pack(">H", len(body)) + body
        if left >= 6:
            pack += FILLER + struct.pack(">H", left - 6) + b"\xff" * (left - 6)
        out += pack
        place, number = place + room, number + 1
    return bytes(out) + b"\0\0\1\xb9"


def mlp(file: bytes) -> bytes:
    units, place = [], 0
    while place < len(file):
        units.append(place)
        place += (struct.unpack_from(">H", file, place)[0] & 0xFFF) * 2
    # Discs have a number in the first two bytes.
    return packed(file, 0xA1, b"\x49\xff\0\0", units, 1)


def sound_of_film(vob: bytes) -> bytes:
    """The PCM in a file of ffmpeg, whose groups of samples are the same."""
    sound, place = bytearray(), 0
    while place + 14 < len(vob):
        code = vob[place + 3]
        if code == 0xBA:
            place += 14 + (vob[place + 13] & 7)
            continue
        end = place + 6 + struct.unpack_from(">H", vob, place + 4)[0]
        if code == 0xBD:
            sound += vob[place + 9 + vob[place + 8] + 7 : end]
        place = end
    return bytes(sound)


def pcm(bits: int, rate: int, channels: int) -> Callable[[bytes], bytes]:
    def change(vob: bytes) -> bytes:
        sound = sound_of_film(vob)
        fields = bytes([0x10, BITS[bits] << 4 | 15, RATES[rate] << 4 | 15, 0, channels - 1, 0x80, 0, 0, 0, 0])
        unit = rate // UNITS_PER_SECOND * channels * bits // 8
        return packed(sound, 0xA0, fields, list(range(0, len(sound), unit)), 2 * channels * bits // 8)

    return change
