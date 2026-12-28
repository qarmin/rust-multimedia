#!/usr/bin/env python3
"""The codes of the types of macroblocks in predicted pictures of `WMV2`, found with ffmpeg.

`wmv2.py` prints the constant of `src/decoders/mpeg4/microsoft/tables.rs`. Everything else has the codes of `WMV1`. See
microsoft.py for the way they are found.
"""

import microsoft
import oracle
import predicted
from microsoft import PATTERNS, QUANTIZER, SHORT_VECTORS, marked, rust
from predicted import CODED, LAST, MIDDLE, SKIP

LONGEST_MACROBLOCK = 26
SETS = 3
SKIPS_EACH = "01"
# with a quantizer up to 10
SETS_BY_CODE = ("0", "11", "10")
# frame rate and bit rate, no optional tool, one slice
SETTINGS = oracle.to_bits(10, 5) + oracle.to_bits(200, 11) + "000000" + "001"
# bits of an intra picture that tell its type, its number and its quantizer, and the two that these settings leave out
BEFORE_OPTIONS, OPTIONS = 13, 2


class Pictures(microsoft.Pictures):
    fourcc = b"WMV2"
    encoder = "wmv2"
    dc_step = 1.25
    config = oracle.to_bytes(SETTINGS + "0" * 7)

    def __init__(self, codes: int) -> None:
        self.codes = codes
        super().__init__()

    def first_picture(self) -> tuple[bytes, bytes]:
        packet, _ = super().first_picture()
        bits = "".join(oracle.to_bits(byte, 8) for byte in packet)
        packet = oracle.to_bytes(bits[:BEFORE_OPTIONS] + bits[BEFORE_OPTIONS + OPTIONS :])
        return packet, self.decode([packet])[0]

    def show(self, middles: list[str]) -> list[bytes | None]:
        packets = []
        for middle in middles:
            # which macroblocks are skipped stands in front of all of them
            is_coded = middle.startswith(CODED)
            skips = SKIP * MIDDLE + middle[0] + SKIP * (LAST - MIDDLE - 1) + CODED
            coefficients, dc = "0", "0"
            header = "1" + oracle.to_bits(QUANTIZER, 5) + SKIPS_EACH + skips + SETS_BY_CODE[self.codes]
            header += coefficients + dc + str(self.vector_set)
            tail = self.no_blocks + self.moving + self.noise(64)
            packets += [self.packet, oracle.to_bytes(header + (middle[1:] if is_coded else "") + tail)]
        return [picture if self.ends_well(picture) else None for picture in self.decode(packets)[1::2]]

    def find_no_blocks(self) -> str:
        """The code of a macroblock with a vector and nothing else: any vector may follow it."""
        longest, tries, fewest = 6, 24, 4
        for code in (oracle.to_bits(value, count) for count in range(1, longest + 1) for value in range(1 << count)):
            self.no_blocks = code
            shown = self.show([predicted.SKIP] * tries)
            if None not in shown and len(set(shown)) > fewest:
                return code
        message = "no code without blocks"
        raise RuntimeError(message)


def types(codes: int) -> list[int]:
    pictures = Pictures(codes)
    vectors = oracle.walk(pictures.vectors, SHORT_VECTORS)
    pictures.known_vectors = [
        (code, vector) for code, vector in vectors.items() if not isinstance(vector, str) and vector != (0, 0)
    ]
    patterns = {pattern: code for code, pattern in oracle.walk(pictures.macroblocks, LONGEST_MACROBLOCK).items()}
    return [marked(patterns[pattern]) for pattern in range(2 * PATTERNS)]


def main() -> None:
    print(rust("LATE_MACROBLOCKS", f"[[u32; 128]; {SETS}]", [types(codes) for codes in range(SETS)]))


if __name__ == "__main__":
    main()
