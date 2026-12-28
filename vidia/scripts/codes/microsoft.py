#!/usr/bin/env python3
"""The codes of motion vectors and macroblocks in Microsoft's MPEG-4 version 3 (`MP43`, `DIV3`), found with ffmpeg.

`microsoft.py vectors|macroblocks` prints the constants of `src/decoders/mpeg4/microsoft/tables.rs`. See oracle.py and
predicted.py for the way they are found.
"""

import sys
from collections.abc import Iterator

import oracle
import predicted
from predicted import BLOCKS, CODED, GRAY, LUMA_BLOCKS, MIDDLE, TRIES, Vector

LONGEST_VECTOR = 18
LONGEST_MACROBLOCK = 22
SHORT_VECTORS = 8
PLAIN_BITS = 6
PLAIN_OFFSET = 32
ESCAPE = "escape"
PATTERNS = 1 << BLOCKS
QUANTIZER = 8
# what a coded block of a predicted macroblock is brighter or darker by
STEPS = (2, 3)
# from the tables of SMPTE 421M that this format shares: a coefficient of one that is the last, without its sign, in the
# first place of a block (11.8, low motion), and differences of DC coefficients (11.7, low motion)
LEVEL_OF_LUMA, LEVEL = "1010", "11"
DC_OF_LUMA = {0: "1", 1: "010", -1: "011", 2: "00010", -2: "00011"}
DC_OF_CHROMA = {0: "00", 1: "010", -1: "011", 2: "1010", -2: "1011"}


class Pictures(predicted.Pictures):
    fourcc = b"MP43"
    encoder = "msmpeg4"
    # what a difference of one in the DC coefficient of luma does to the samples with this quantizer
    dc_step = 2.0

    def __init__(self) -> None:
        super().__init__()
        self.choose_vectors(0)
        self.known_vectors: list[tuple[str, Vector]] = []
        self.pieces = {vector: piece for piece, vector in self.middle.items()}
        self.no_blocks = self.find_no_blocks()

    def choose_vectors(self, vector_set: int) -> None:
        self.vector_set = vector_set
        self.moving = "01"[vector_set]

    def header(self) -> str:
        is_predicted, has_skipped, coefficients, dc = "01", "1", "0", "0"
        return is_predicted + oracle.to_bits(QUANTIZER, 5) + has_skipped + coefficients + dc + str(self.vector_set)

    def find_no_blocks(self) -> str:
        """The code of a macroblock with a vector and nothing else: any vector may follow it."""
        longest, tries, fewest = 5, 24, 4
        for code in (oracle.to_bits(value, count) for count in range(1, longest + 1) for value in range(1 << count)):
            self.no_blocks = code
            # skipped as well, so that only the last one counts
            shown = self.show([predicted.SKIP] * tries)
            if None not in shown and len(set(shown)) > fewest:
                return code
        message = "no code without blocks"
        raise RuntimeError(message)

    def vector_of(self, picture: bytes | None) -> Vector | None:
        return self.middle.get(predicted.luma_of(picture, MIDDLE)) if picture else None

    def vectors(self, prefixes: list[str]) -> Iterator[Vector | str | None]:
        raw = [(self.random.randrange(8, 56), self.random.randrange(8, 56)) for _ in range(TRIES)]
        plain = [oracle.to_bits(x, PLAIN_BITS) + oracle.to_bits(y, PLAIN_BITS) for x, y in raw]
        start = CODED + self.no_blocks
        shown = self.show([start + prefix + bits for prefix in prefixes for bits in [""] * TRIES + plain])
        seen = [self.vector_of(picture) for picture in shown]
        expected = [(x - PLAIN_OFFSET, y - PLAIN_OFFSET) for x, y in raw]
        for place in range(0, len(seen), 2 * TRIES):
            whole, escaped = seen[place : place + TRIES], seen[place + TRIES : place + 2 * TRIES]
            if None not in whole and len(set(whole)) == 1:
                yield whole[0]
            else:
                yield ESCAPE if escaped == expected else None

    def inter(self, count: int) -> tuple[str, Vector]:
        """What follows a type with so many coded blocks."""
        code, vector = self.random.choice(self.known_vectors)
        return code + "".join(LEVEL + self.noise(1) for _ in range(count)), vector

    def intra(self, pattern: int) -> tuple[str, int]:
        """What follows the type of an intra macroblock, and the first difference."""
        bits, first = "0", self.random.choice(list(DC_OF_LUMA))
        for block in range(BLOCKS):
            is_luma, is_coded = block < LUMA_BLOCKS, pattern >> (BLOCKS - 1 - block) & 1
            codes = DC_OF_LUMA if is_luma else DC_OF_CHROMA
            bits += codes[first if block == 0 else self.random.choice(list(codes))]
            if is_coded:
                bits += (LEVEL_OF_LUMA if is_luma else LEVEL) + self.noise(1)
        return bits, first

    def inter_pattern(self, picture: bytes, vector: Vector) -> int | None:
        """Which blocks are coded, if all others are what the vector leads to."""
        moved = self.pieces[vector]
        before = [predicted.quarter(moved, block) for block in range(LUMA_BLOCKS)]
        before += predicted.blocks_of(self.first)[LUMA_BLOCKS:]
        pattern = 0
        for samples, old in zip(predicted.blocks_of(picture), before, strict=True):
            changes = {new - sample for new, sample in zip(samples, old, strict=True)}
            is_coded = len(changes) == 1 and abs(next(iter(changes))) in STEPS
            if changes != {0} and not is_coded:
                return None
            pattern = pattern << 1 | is_coded
        return pattern

    def macroblocks(self, prefixes: list[str]) -> Iterator[int | None]:
        """Types with their patterns; those of predicted macroblocks count from 64."""
        guesses = [(prefix, guess) for prefix in range(len(prefixes)) for guess in range(BLOCKS + 1 + PATTERNS)]
        found: dict[int, int] = {}
        for count in (1, 1, TRIES):
            asked = [(prefixes[prefix], guess) for prefix, guess in guesses for _ in range(count)]
            seen = self.try_types(asked)
            groups = [set(seen[place : place + count]) for place in range(0, len(seen), count)]
            kept = [(guess, group) for guess, group in zip(guesses, groups, strict=True) if None not in group]
            guesses = [guess for guess, _ in kept]
            found = {
                prefix: seen for (prefix, _), group in kept if len(group) == 1 for seen in group if seen is not None
            }
        for prefix in range(len(prefixes)):
            yield found.get(prefix)

    def try_types(self, asked: list[tuple[str, int]]) -> list[int | None]:
        """What the prefixes mean if the guesses about them are right: a number of blocks, or an intra pattern."""
        middles, facts = [], []
        for prefix, guess in asked:
            content, fact = self.inter(guess) if guess <= BLOCKS else self.intra(guess - BLOCKS - 1)
            middles.append(CODED + prefix + content)
            facts.append(fact)
        seen: list[int | None] = []
        for picture, (_, guess), fact in zip(self.show(middles), asked, facts, strict=True):
            pattern = None
            if picture and isinstance(fact, tuple):
                pattern = self.inter_pattern(picture, fact)
                pattern = pattern + PATTERNS if pattern is not None and pattern.bit_count() == guess else None
            elif picture:
                pattern = intra_pattern(picture, fact * self.dc_step)
                pattern = pattern if pattern == guess - BLOCKS - 1 else None
            seen.append(pattern)
        return seen


def intra_pattern(picture: bytes, change: float) -> int | None:
    """Which blocks have more than their mean, if that of the first one is right."""
    shown = predicted.blocks_of(picture)
    if abs(sum(shown[0]) / len(shown[0]) - GRAY - change) > 1:
        return None
    pattern = 0
    for block in shown:
        pattern = pattern << 1 | (len(set(block)) > 1)
    return pattern


def marked(code: str) -> int:
    """A code as a number with a one in front that marks its length."""
    return int("1" + code, 2)


def rust(name: str, kind: str, values: list) -> str:
    return f"pub(super) const {name}: {kind} = {values};"


def types_as_rust(pictures: Pictures) -> str:
    vectors = oracle.walk(pictures.vectors, SHORT_VECTORS)
    pictures.known_vectors = [
        (code, vector) for code, vector in vectors.items() if not isinstance(vector, str) and vector != (0, 0)
    ]
    patterns = {pattern: code for code, pattern in oracle.walk(pictures.macroblocks, LONGEST_MACROBLOCK).items()}
    return rust("MACROBLOCKS", "[u32; 128]", [marked(patterns[pattern]) for pattern in range(2 * PATTERNS)])


def vectors_as_rust(pictures: Pictures) -> str:
    codes, differences, escapes = [], [], []
    for vector_set in (0, 1):
        pictures.choose_vectors(vector_set)
        found = oracle.walk(pictures.vectors, LONGEST_VECTOR)
        escapes += [marked(code) for code, vector in found.items() if vector == ESCAPE]
        known = sorted((marked(code), vector) for code, vector in found.items() if vector != ESCAPE)
        codes.append([code for code, _ in known])
        differences.append([[vector[axis] for _, vector in known] for axis in (0, 1)])
    return "\n\n".join(
        (
            rust("VECTOR_ESCAPES", "[u32; 2]", escapes),
            rust("VECTORS", "[[u32; 1099]; 2]", codes),
            rust("DIFFERENCES", "[[[i8; 1099]; 2]; 2]", differences),
        )
    )


def main() -> None:
    pictures = Pictures()
    print(types_as_rust(pictures) if sys.argv[1:] == ["macroblocks"] else vectors_as_rust(pictures))


if __name__ == "__main__":
    main()
