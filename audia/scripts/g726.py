"""Decode G.726 as the text of the recommendation says, equation by equation in its modular arithmetic.

The decoder of ffmpeg drifts away from the test sequences of ITU-T, this one does not, so it makes the expected sound of the samples. The names of variables are those of the text.
"""

from dataclasses import dataclass, field

MASK = 0xFFFF
LEVELS = {
    2: ([116, 365], [4074, 439], [0, 7]),
    3: ([2048, 135, 273, 373], [4092, 30, 137, 582], [0, 1, 2, 7]),
    4: (
        [2048, 4, 135, 213, 273, 323, 373, 425],
        [4084, 18, 41, 64, 112, 198, 355, 1122],
        [0, 0, 0, 1, 1, 1, 3, 7],
    ),
    5: (
        [2048, 4030, 28, 104, 169, 224, 274, 318, 358, 395, 429, 459, 488, 514, 539, 566],
        [14, 14, 24, 39, 40, 41, 58, 100, 141, 179, 219, 280, 358, 440, 529, 696],
        [0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 2, 3, 4, 5, 6, 6],
    ),
}
"""DQLN, WI and FI for the magnitude of a code, by the bits of a code."""


def signed(value: int) -> int:
    return value - (MASK + 1) if value >> 15 else value


def extended(value: int) -> int:
    """From 15 to 16 bits."""
    return value + (1 << 15) if value >> 14 else value


def floating(sign: int, magnitude: int) -> int:
    exponent = magnitude.bit_length()
    return (sign << 10) + (exponent << 6) + ((magnitude << 6) >> exponent if magnitude else 32)


def fmult(an: int, srn: int) -> int:
    sign = an >> 15
    factor = floating(sign, (16384 - (an >> 2)) & 8191 if sign else an >> 2)
    exponent = ((srn >> 6) & 15) + ((factor >> 6) & 15)
    mantissa = (((srn & 63) * (factor & 63) + 48) >> 4) << 7
    magnitude = mantissa >> (26 - exponent) if exponent <= 26 else (mantissa << (exponent - 26)) & 32767
    return (-magnitude) & MASK if (srn >> 10) ^ sign else magnitude


@dataclass
class Decoder:
    bits: int
    yu: int = 544
    yl: int = 34816
    dms: int = 0
    dml: int = 0
    ap: int = 0
    td: int = 0
    a: list[int] = field(default_factory=lambda: [0] * 2)
    b: list[int] = field(default_factory=lambda: [0] * 6)
    sr: list[int] = field(default_factory=lambda: [32] * 2)
    dq: list[int] = field(default_factory=lambda: [32] * 6)
    pk: list[int] = field(default_factory=lambda: [0] * 2)

    def next(self, code: int) -> int:
        """The next sample, in 14 bits."""
        dqln, wi, fi = (table[self.magnitude_of(code)] for table in LEVELS[self.bits])
        dqs = code >> (self.bits - 1)
        sezi = sum(map(fmult, self.b, self.dq)) & MASK
        sei = (sezi + sum(map(fmult, self.a, self.sr))) & MASK
        y = self.scale()
        dql = (dqln + (y >> 2)) & 4095
        dqmag = 0 if dql >> 11 else ((128 + (dql & 127)) << 7) >> (14 - ((dql >> 7) & 15))
        dqi = (-dqmag if dqs else dqmag) & MASK
        sr = (dqi + extended(sei >> 1)) & MASK
        is_jump = self.td == 1 and dqmag > self.threshold()
        tdp = self.adapt_predictor((dqi + extended(sezi >> 1)) & MASK, dqs, dqmag)
        self.adapt_scale(y, wi, fi, tdp)
        if is_jump:
            self.a, self.b, self.td, self.ap = [0] * 2, [0] * 6, 0, 256
        self.dq = [floating(dqs, dqmag), *self.dq[:5]]
        self.sr = [floating(sr >> 15, (-sr) & 32767 if sr >> 15 else sr), self.sr[0]]
        return signed(sr)

    def magnitude_of(self, code: int) -> int:
        mask = (1 << (self.bits - 1)) - 1
        return (~code if code >> (self.bits - 1) else code) & mask

    def scale(self) -> int:
        al = min(self.ap >> 2, 64)
        dif = (self.yu + 16384 - (self.yl >> 6)) & 16383
        difs = dif >> 13
        prodm = (((16384 - dif) & 8191 if difs else dif) * al) >> 6
        return ((self.yl >> 6) + ((16384 - prodm) & 16383 if difs else prodm)) & 8191

    def threshold(self) -> int:
        ylint = self.yl >> 15
        thr = 31 << 10 if ylint > 9 else (32 + ((self.yl >> 10) & 31)) << ylint
        return (thr + (thr >> 1)) >> 1

    def adapt_predictor(self, dqsez: int, dqs: int, dqmag: int) -> int:
        pk0 = dqsez >> 15
        a1, a2 = map(signed, self.a)
        fa1 = max(-8191, min(8191, a1)) << 2
        uga2 = ((-16384 if pk0 ^ self.pk[1] else 16384) + (fa1 if pk0 ^ self.pk[0] else -fa1)) >> 7
        uga1 = -192 if pk0 ^ self.pk[0] else 192
        if dqsez == 0:
            uga1 = uga2 = 0
        a2p = max(-12288, min(12288, a2 + uga2 - (a2 >> 7)))
        a1p = max(a2p - 15360, min(15360 - a2p, a1 + uga1 - (a1 >> 8)))
        leak = 9 if self.bits == 5 else 8
        gains = [0 if dqmag == 0 else -128 if dqs ^ (dq >> 10) else 128 for dq in self.dq]
        self.b = [(b + gain - (signed(b) >> leak)) & MASK for b, gain in zip(self.b, gains, strict=True)]
        self.a = [a1p & MASK, a2p & MASK]
        self.pk = [pk0, self.pk[0]]
        return int(a2p < 53760 - 65536)

    def adapt_scale(self, y: int, wi: int, fi: int, tdp: int) -> None:
        dif = ((wi << 5) + 131072 - y) & 131071
        yut = (y + (dif >> 5) + (4096 if dif >> 16 else 0)) & 8191
        is_below, is_inside = ((yut + 15840) & 16383) >> 13, ((yut + 11264) & 16383) >> 13
        self.yu = 544 if is_below else yut if is_inside else 5120
        dif = (self.yu + ((1048576 - self.yl) >> 6)) & 16383
        self.yl = (self.yl + dif + (507904 if dif >> 13 else 0)) & 524287
        dif = ((fi << 9) + 8192 - self.dms) & 8191
        self.dms = (self.dms + (dif >> 5) + (3840 if dif >> 12 else 0)) & 4095
        dif = ((fi << 11) + 32768 - self.dml) & 32767
        self.dml = (self.dml + (dif >> 7) + (16128 if dif >> 14 else 0)) & 16383
        dif = ((self.dms << 2) + 32768 - self.dml) & 32767
        difm = (32768 - dif) & 16383 if dif >> 14 else dif
        ax = 0 if y >= 1536 and difm < self.dml >> 3 and tdp == 0 else 1
        dif = ((ax << 9) + 2048 - self.ap) & 2047
        self.ap = (self.ap + (dif >> 4) + (896 if dif >> 10 else 0)) & 1023
        self.td = tdp


def decode(data: bytes, bits: int, *, first_is_lowest: bool = False) -> list[int]:
    """Samples of 16 bits. The first code lies in the highest bits of a byte, in AU in the lowest ones."""
    decoder = Decoder(bits)
    packed, total = int.from_bytes(data, "little" if first_is_lowest else "big"), len(data) * 8
    places = range(0, total - bits + 1, bits)
    codes = (packed >> (at if first_is_lowest else total - at - bits) & ((1 << bits) - 1) for at in places)
    return [max(-32768, min(32767, decoder.next(code) << 2)) for code in codes]
