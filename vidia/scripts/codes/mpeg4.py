#!/usr/bin/env python3
"""The codes of intra blocks in MPEG-4 part 2, tables B-13, B-14 and B-16 of ISO/IEC 14496-2, found with ffmpeg.

`mpeg4.py [--write] FILE.rs ...` compares the constants of the files with what is found, or writes them. All other codes are those of H.263, see
h263.py, whose text gives the few that are needed here. See oracle.py and predicted.py for the way the codes are found.
"""

import sys
from collections.abc import Callable, Iterator

import oracle
import predicted
import rust_tables
import transform
from predicted import CODED, GRAY, LUMA_BLOCKS, TRIES
from rust_tables import Codes

# larger differences leave the range of 8 bits, which ffmpeg does not take; their codes have one more zero each
LARGEST_SIZE = 7
LAST_SIZE = 12
LONGEST_COEFFICIENT = 12
ESCAPE = "0000011"
# the codes of coefficients that are the last ones of their block are found before the others, the shortest has 4 bits
SHORT_COEFFICIENT = 5
QUANTIZER = 8
# with this one a difference of one in a DC coefficient is one in the samples
FINE_QUANTIZER = 1
SAMPLES = 64
FIRST_CHROMA = LUMA_BLOCKS
# an intra macroblock without coded chroma blocks, and no prediction of its coefficients
INTRA = CODED + "00011" + "0"
NOTHING_CODED, FIRST_BLOCK_CODED = "0011", "00010"
# sizes of zero, which is where the search begins; they are found again
NO_LUMA, NO_CHROMA = "011", "11"
Coefficient = tuple[int, int, int]


class Pictures(predicted.Pictures):
    fourcc = b"XVID"
    encoder = "mpeg4"
    no_blocks = "1" + "11"
    moving = "01"
    quantizer = QUANTIZER

    def header(self) -> str:
        start, is_predicted, seconds, marker, time = oracle.to_bits(0x1B6, 32), "01", "0", "1", "00001"
        is_coded, rounding, threshold, reach = "1", "0", "000", "001"
        header = start + is_predicted + seconds + marker + time + marker + is_coded + rounding + threshold
        return header + oracle.to_bits(self.quantizer, 5) + reach

    def sizes(self, block: int) -> Callable[[list[str]], Iterator[int | None]]:
        """Looks for the sizes of DC coefficients in this block."""

        def ask(prefixes: list[str]) -> Iterator[int | None]:
            sizes = range(LARGEST_SIZE + 1)
            asked = [(prefix, size) for prefix in prefixes for size in sizes for _ in range(TRIES)]
            values = [self.noise(size) for _, size in asked]
            shown = self.show(
                [self.with_dc(block, prefix, bits) for (prefix, _), bits in zip(asked, values, strict=True)]
            )
            is_right = [
                picture is not None and abs(mean(picture, block) - expected_mean(bits)) <= 1
                for picture, bits in zip(shown, values, strict=True)
            ]
            for place in range(0, len(is_right), len(sizes) * TRIES):
                tries = [is_right[place + size * TRIES :][:TRIES] for size in sizes]
                fitting = [size for size, results in zip(sizes, tries, strict=True) if all(results)]
                yield fitting[0] if len(fitting) == 1 else None

        return ask

    @staticmethod
    def with_dc(block: int, prefix: str, bits: str) -> str:
        """An intra macroblock with one difference."""
        codes = [NO_LUMA] * LUMA_BLOCKS + [NO_CHROMA] * (predicted.BLOCKS - LUMA_BLOCKS)
        codes[block] = prefix + bits
        return INTRA + NOTHING_CODED + "".join(codes)

    def coefficients(self, last: str | None) -> Callable[[list[str]], Iterator[Coefficient | None]]:
        """Looks for codes that end their block, and with one of these for all others."""

        def ask(prefixes: list[str]) -> Iterator[Coefficient | None]:
            ends = ["" for _ in range(TRIES)] + [last + sign for sign in "01" * (TRIES // 2) if last]
            rest = NO_LUMA * (LUMA_BLOCKS - 1) + NO_CHROMA * (predicted.BLOCKS - LUMA_BLOCKS)
            start = INTRA + FIRST_BLOCK_CODED + NO_LUMA
            shown = self.show([start + prefix + self.noise(1) + end + rest for prefix in prefixes for end in ends])
            seen = [first_coefficient(picture) if picture else None for picture in shown]
            for place in range(0, len(seen), len(ends)):
                yield meaning(seen[place : place + TRIES], 1) or meaning(seen[place + TRIES : place + len(ends)], 2)

        return ask


def mean(picture: bytes, block: int) -> float:
    return sum(predicted.blocks_of(picture)[block]) / SAMPLES


def expected_mean(bits: str) -> int:
    value = int(bits or "0", 2)
    if bits.startswith("0"):
        value -= (1 << len(bits)) - 1
    return min(max(GRAY + value, 0), 255)


def first_coefficient(picture: bytes) -> tuple[int, int, int]:
    """How many coefficients the first block has, the zeros in front of the first of them, and its level."""
    found = transform.coefficients(predicted.blocks_of(picture)[0], QUANTIZER)
    place = min(found, default=0)
    return len(found), place - 1, round((abs(found.get(place, 0)) + 1 - QUANTIZER) / (2 * QUANTIZER))


def meaning(seen: list[tuple[int, int, int] | None], count: int) -> Coefficient | None:
    """Whether a coefficient is the last one, the zeros before it and its level."""
    if len(set(seen)) != 1 or seen[0] is None or seen[0][0] != count:
        return None
    _, zeros, level = seen[0]
    return 2 - count, zeros, level


def find_all() -> dict[str, Codes]:
    pictures = Pictures()
    short = oracle.walk(pictures.coefficients(None), SHORT_COEFFICIENT)
    last = next(code for code, coefficient in short.items() if coefficient == (1, 0, 1))
    coefficients = oracle.walk(pictures.coefficients(last), LONGEST_COEFFICIENT)
    pictures.quantizer = FINE_QUANTIZER
    found: dict[str, Codes] = {}
    for name, block in (("LUMA_DC_SIZES", 0), ("CHROMA_DC_SIZES", FIRST_CHROMA)):
        found[name] = oracle.walk(pictures.sizes(block), LARGEST_SIZE)
        longest = max(found[name], key=len)
        for size in range(LARGEST_SIZE + 1, LAST_SIZE + 1):
            longest = "0" + longest
            found[name][longest] = size
    found["INTRA_COEFFICIENTS"] = {code: about for code, about in coefficients.items() if not code.startswith(ESCAPE)}
    return found


def main() -> int:
    return rust_tables.handle(find_all(), sys.argv[1:])


if __name__ == "__main__":
    sys.exit(main())
