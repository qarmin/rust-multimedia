#!/usr/bin/env python3
"""The codes of MPEG-2, tables B-1 to B-4, B-9 and B-12 to B-15 of ISO/IEC 13818-2, found with ffmpeg.

`mpeg2.py H263.TXT [--write] FILE.rs ...` compares the constants of the files with what is found, or writes them. The codes of vectors, table B-10,
are those of H.263 without the longest ones, see h263.py for the text. See oracle.py for the way the others are found.

The unknown part is in the middle one of three rows, each of which is a slice. The macroblock before it stays as it is,
and the one behind it has a random vector, which leads to the right piece only if the unknown part ends where it is thought
to end.
"""

import sys
from collections.abc import Callable, Iterator
from itertools import product
from pathlib import Path

import h263
import oracle
import predicted
import rust_tables
import transform
from predicted import BLOCKS, GRAY, LAST, LUMA_BLOCKS, MIDDLE, Vector
from rust_tables import Codes

ROWS = 3
FOLLOWING = 5
TRIES = 10
QUANTIZER = 8
# the only level of a block is odd with them, so that nothing is added to its last coefficient
ODD_QUANTIZERS = (5, 13, 21)
SAMPLES = 64
# Few codes are needed to begin with. All of them are found again.
NEXT = "1"
FORWARD_ONLY = {"P": "001", "B": "0010"}
INTRA = "00011"
PATTERN_ONLY = "01"
NO_LUMA, NO_CHROMA = "100", "00"
ALL_LUMA, ALL_LUMA_PATTERN = "111", 0b111100
END, OTHER_END = "10", "0110"
# the first coefficient of a block that is not intra has a shorter code than others
ONE = "1"
ESCAPE = "000001"
GRAY_BLOCKS = (NO_LUMA + END) * LUMA_BLOCKS + (NO_CHROMA + END) * (BLOCKS - LUMA_BLOCKS)
GRAY_MACROBLOCK = INTRA + GRAY_BLOCKS
LONGEST = {"increment": 11, "type": 6, "pattern": 9, "size": 10, "coefficient": 16}
# what the parts of a macroblock are called in tables B-2 to B-4
QUANTIZED, FORWARD, BACKWARD, PATTERN, IS_INTRA = (1 << bit for bit in range(5))
NAMES = {"QUANTIZER": QUANTIZED, "FORWARD": FORWARD, "BACKWARD": BACKWARD, "PATTERN": PATTERN, "INTRA": IS_INTRA}
FLAT_MATRIX = "00010000" * SAMPLES
# precision of DC coefficients with 11 bits, so that large differences have a place
FINE_DC, FINE_DC_UNIT = "11", 8
# macroblocks in the picture for skipped ones, of which the longest code skips 32
LONG_ROW = 36
REACH = 16
ESCAPE_INCREMENT = 33
# only in MPEG-1, where it stands for nothing
STUFFING, STUFFING_INCREMENT = "00000001111", 34
SKIPPING_33 = "00000001000"
ROW_MOVE = 8
# of the later one of two references
LATER_MOVE = (-6, 4)
Ask = Callable[[list[str]], Iterator]


def start_code(value: int) -> str:
    return oracle.to_bits(0x100 | value, 32)


def aligned(bits: str) -> str:
    return bits + "0" * (-len(bits) % 8)


def picture_header(kind: str, number: int, *, dc: str = "00", has_other_codes: bool = False) -> str:
    plain_vectors = "0" + "111"
    header = start_code(0) + oracle.to_bits(number, 10) + {"I": "001", "P": "010", "B": "011"}[kind] + "1" * 16
    header += {"I": "", "P": plain_vectors, "B": 2 * plain_vectors}[kind] + "0"
    reach = {"I": "1111" * 4, "P": "0001" * 2 + "1111" * 2, "B": "0001" * 4}[kind]
    whole_frame, is_top_first, has_frames_only, has_concealment, scale_type = "11", "0", "1", "0", "0"
    extension = start_code(0xB5) + "1000" + reach + dc + whole_frame + is_top_first + has_frames_only
    extension += has_concealment + scale_type + str(int(has_other_codes)) + "0" + "0" + "1" + "1" + "0"
    matrices = start_code(0xB5) + "0011" + "1" + FLAT_MATRIX + "000"
    return aligned(header) + aligned(extension) + aligned(matrices)


def slice_of(row: int, macroblocks: str, quantizer: int = QUANTIZER) -> str:
    return start_code(row + 1) + aligned(oracle.to_bits(quantizer, 5) + "0" + macroblocks)


class Pictures(predicted.Pictures):
    fourcc = b"mpg2"
    encoder = "mpeg2video"
    kind = "P"

    def __init__(self, vectors: Codes) -> None:
        super().__init__()
        self.vector_codes = {value: code for code, value in vectors.items()}
        self.stay = NEXT + FORWARD_ONLY["P"] + 2 * self.vector_codes[0]
        self.pieces = moved_pieces(self.shifted(FOLLOWING))
        self.references = [self.packet]
        self.middles: list[dict[Vector, bytes]] = []

    def vector(self) -> Vector:
        """One that stays in the picture and moves."""
        while True:
            vector = (self.random.randrange(-15, 1), self.random.randrange(-15, 16))
            if vector != (0, 0) and vector in self.pieces:
                return vector

    def vector_bits(self, vector: Vector) -> str:
        """The codes of a difference, which may go around the end of the range."""
        wrapped = ((part + REACH) % (2 * REACH) - REACH for part in vector)
        return "".join(self.vector_codes[part] for part in wrapped)

    def ask(
        self, middles: list[str], before: list[Vector] | None = None, *, dc: str = "00", has_other_codes: bool = False
    ) -> list[bytes | None]:
        """The pictures with these macroblocks in the middle. `before` are their vectors, which others start from."""
        packets, vectors = [], []
        stay = NEXT + FORWARD_ONLY[self.kind] + 2 * self.vector_codes[0]
        for index, middle in enumerate(middles):
            vector, past = self.vector(), before[index] if before else (0, 0)
            code = self.vector_bits((vector[0] - past[0], vector[1] - past[1]))
            rows = [ROWS * stay, stay + NEXT + middle + NEXT + FORWARD_ONLY[self.kind] + code, ROWS * stay]
            data = picture_header(self.kind, len(self.references), dc=dc, has_other_codes=has_other_codes)
            data += "".join(slice_of(row, macroblocks) for row, macroblocks in enumerate(rows))
            packets += [*self.references, oracle.to_bytes(data)]
            vectors.append(vector)
        count = len(self.references) + 1
        # shown behind the first one, and before another one in the bidirectional case
        shown = self.decode(packets)[1::count]
        return [
            picture if self.is_right(picture, vector) else None for picture, vector in zip(shown, vectors, strict=True)
        ]

    def is_right(self, picture: bytes, vector: Vector) -> bool:
        others = (index for index in range(LAST + 1) if index not in {MIDDLE, FOLLOWING})
        stays = bool(picture) and all(
            predicted.luma_of(picture, index) == predicted.luma_of(self.first, index) for index in others
        )
        return stays and predicted.luma_of(picture, FOLLOWING) == self.pieces[vector]

    def coefficients(self, *, has_other_codes: bool) -> Ask:
        """Zeros before a level and the level, for the first block of an intra macroblock."""
        end = OTHER_END if has_other_codes else END

        def ask(prefixes: list[str]) -> Iterator[tuple[int, int] | str | None]:
            rest = (NO_LUMA + end) * (LUMA_BLOCKS - 1) + (NO_CHROMA + end) * (BLOCKS - LUMA_BLOCKS)
            middles = [
                INTRA + NO_LUMA + prefix + sign + end + rest for prefix in prefixes for sign in "01" * (TRIES // 2)
            ]
            shown = self.ask(middles, has_other_codes=has_other_codes)
            for place, prefix in enumerate(prefixes):
                seen = {coefficient(picture) if picture else None for picture in shown[place * TRIES :][:TRIES]}
                if prefix in {end, ESCAPE}:
                    yield prefix
                else:
                    yield seen.pop() if len(seen) == 1 else None

        return ask

    def sizes(self, block: int) -> Ask:
        def ask(prefixes: list[str]) -> Iterator[int | None]:
            sizes = range(LONGEST["size"] + 1)
            tries = [(prefix, self.noise(size)) for prefix in prefixes for size in sizes for _ in range(TRIES)]
            middles = []
            for prefix, bits in tries:
                codes = [NO_LUMA] * LUMA_BLOCKS + [NO_CHROMA] * (BLOCKS - LUMA_BLOCKS)
                codes[block] = prefix + bits
                middles.append(INTRA + "".join(code + END for code in codes))
            shown = self.ask(middles, dc=FINE_DC)
            is_right = [
                picture is not None and abs(mean(picture, block) - GRAY - difference(bits) / FINE_DC_UNIT) <= 1
                for picture, (_, bits) in zip(shown, tries, strict=True)
            ]
            for place in range(0, len(is_right), len(sizes) * TRIES):
                fitting = [size for size in sizes if all(is_right[place + size * TRIES :][:TRIES])]
                yield fitting[0] if len(fitting) == 1 else None

        return ask

    def patterns(self, prefixes: list[str]) -> Iterator[int | None]:
        """Coded blocks, each with a single level that makes it brighter or darker."""
        counts = range(1, BLOCKS + 1)
        middles = [
            PATTERN_ONLY + prefix + "".join(ONE + self.noise(1) + END for _ in range(count))
            for prefix, count, _ in product(prefixes, counts, range(TRIES))
        ]
        seen = [changed_blocks(picture, self.first) if picture else None for picture in self.ask(middles)]
        for place in range(0, len(seen), len(counts) * TRIES):
            tries = [set(seen[place + index * TRIES :][:TRIES]) for index in range(len(counts))]
            fitting = [found for found in tries if len(found) == 1 and None not in found]
            yield fitting[0].pop() if len(fitting) == 1 else None

    def types(self, prefixes: list[str]) -> Iterator[int | None]:
        """Which parts a macroblock has: all possible ones are tried."""
        motions = (0, FORWARD) if self.kind == "P" else (FORWARD, BACKWARD, FORWARD | BACKWARD)
        guesses = [motion | pattern for motion in motions for pattern in (0, PATTERN)]
        guesses = [IS_INTRA, *(guess for guess in guesses if guess)]
        guesses += [guess | QUANTIZED for guess in guesses if guess & (IS_INTRA | PATTERN)]
        asked = [(prefix, guess) for prefix in prefixes for guess in guesses for _ in range(TRIES)]
        contents = [self.content(guess) for _, guess in asked]
        middles = [prefix + bits for (prefix, _), (bits, _, _) in zip(asked, contents, strict=True)]
        shown = self.ask(middles, [vector for _, vector, _ in contents])
        is_right = [
            picture is not None and predicted.luma_of(picture, MIDDLE) in expected
            for picture, (_, _, expected) in zip(shown, contents, strict=True)
        ]
        for place in range(0, len(is_right), len(guesses) * TRIES):
            fitting = [guess for index, guess in enumerate(guesses) if all(is_right[place + index * TRIES :][:TRIES])]
            yield fitting[0] if len(fitting) == 1 else None

    def content(self, parts: int) -> tuple[str, Vector, set[bytes]]:
        """What follows a type with these parts, the vector that the next one starts from, and how the luma may look."""
        quantizer = self.random.choice(ODD_QUANTIZERS) if parts & QUANTIZED else QUANTIZER
        bits = oracle.to_bits(quantizer, 5) if parts & QUANTIZED else ""
        size = predicted.MACROBLOCK**2
        if parts & IS_INTRA:
            return bits + GRAY_BLOCKS, (0, 0), {bytes([GRAY]) * size}
        forward, moved = (0, 0), []
        for flag, middles in zip((FORWARD, BACKWARD), self.middles, strict=True):
            if parts & flag:
                vector = self.random.choice([vector for vector in middles if max(map(abs, vector)) < 8])
                bits += self.vector_bits(vector)
                moved.append(middles[vector])
                forward = vector if flag == FORWARD else forward
        moved = moved or [self.middles[0][0, 0]]
        luma = bytes((sum(samples) + len(moved) - 1) // len(moved) for samples in zip(*moved, strict=True))
        if not parts & PATTERN:
            return bits, forward, {luma}
        sign = self.noise(1)
        bits += ALL_LUMA + (ONE + sign + END) * LUMA_BLOCKS
        # (2 + 1) * 16 * 2 * quantizer / 32, and an eighth of it in each sample
        change = 3 * quantizer / 8 * (-1 if sign == "1" else 1)
        steps = {int(change // 1), -int(-change // 1)}
        return bits, forward, {bytes(min(max(sample + step, 0), 255) for sample in luma) for step in steps}

    def use(self, kind: str) -> None:
        """Looks for types of pictures of this kind, bidirectional ones between two others."""
        self.middles = [moved_pieces(self.shifted(MIDDLE)), {}]
        if kind == "B":
            inside = NEXT + GRAY_MACROBLOCK
            move = NEXT + FORWARD_ONLY["P"] + self.vector_bits(LATER_MOVE)
            rows = [ROWS * self.stay, inside + move + inside, ROWS * self.stay]
            slices = "".join(slice_of(row, macroblocks) for row, macroblocks in enumerate(rows))
            self.references.append(oracle.to_bytes(picture_header("P", 2) + slices))
            earlier, self.first = self.first, self.decode(self.references)[-1]
            self.middles[1] = moved_pieces(self.shifted(MIDDLE))
            self.first = earlier
        self.kind = kind


class Row(predicted.Pictures):
    """A picture of a single long row, for skipped macroblocks."""

    fourcc = Pictures.fourcc
    encoder = Pictures.encoder
    width, height = LONG_ROW * predicted.MACROBLOCK, predicted.MACROBLOCK

    def increments(self, vectors: Codes) -> Ask:
        code = {value: code for code, value in vectors.items()}
        stay, back = (NEXT + FORWARD_ONLY["P"] + code[step] + code[0] for step in (0, ROW_MOVE))
        # each vector starts from the last one, which intra macroblocks end
        contents = [FORWARD_ONLY["P"] + code[-ROW_MOVE] + code[0] + back, GRAY_MACROBLOCK + stay]

        def ask(prefixes: list[str]) -> Iterator[int | None]:
            # there is a macroblock in front and one behind
            skips = range(LONG_ROW - 2)
            packets = []
            for prefix, skipped, content in product(prefixes, skips, contents):
                row = stay + prefix + content + stay * (LONG_ROW - 3 - skipped)
                packets += [self.packet, oracle.to_bytes(picture_header("P", 1) + slice_of(0, row))]
            seen = [self.moved(picture) for picture in self.decode(packets)[1::2]]
            count = len(contents)
            for place in range(0, len(seen), len(skips) * count):
                fitting = [
                    skipped for skipped in skips if seen[place + skipped * count :][:count] == [[skipped + 1]] * count
                ]
                yield fitting[0] if len(fitting) == 1 else None

        return ask

    def moved(self, picture: bytes) -> list[int]:
        """The macroblocks that are not as before."""
        size = predicted.MACROBLOCK

        def columns(shown: bytes, index: int) -> list[bytes]:
            return [shown[y * self.width + index * size :][:size] for y in range(self.height)]

        return [index for index in range(LONG_ROW) if columns(picture, index) != columns(self.first, index)]


def moved_pieces(pieces: dict[bytes, Vector]) -> dict[Vector, bytes]:
    return {vector: piece for piece, vector in pieces.items()}


def difference(bits: str) -> int:
    value = int(bits or "0", 2)
    return value - (1 << len(bits)) + 1 if bits.startswith("0") else value


def mean(picture: bytes, block: int) -> float:
    return sum(predicted.blocks_of(picture)[block]) / SAMPLES


def coefficient(picture: bytes) -> tuple[int, int] | None:
    """The zeros before the only coefficient of the first block, and its level."""
    unit = 2 * QUANTIZER
    found = transform.coefficients(predicted.blocks_of(picture)[0], unit / 2)
    if len(found) != 1:
        return None
    ((place, value),) = found.items()
    return place - 1, round(abs(value) / unit)


def changed_blocks(picture: bytes, before: bytes) -> int | None:
    pattern = 0
    for new, old in zip(predicted.blocks_of(picture), predicted.blocks_of(before), strict=True):
        changes = {sample - other for sample, other in zip(new, old, strict=True)}
        if len(changes) != 1:
            return None
        pattern = pattern << 1 | (changes != {0})
    return pattern


def find_all(vectors: Codes) -> dict[str, Codes]:
    pictures = Pictures(vectors)
    increments = Row().increments(vectors)
    found: dict[str, Codes] = {
        "ADDRESS_INCREMENTS": oracle.walk(increments, LONGEST["increment"]),
        "PATTERNS": oracle.walk(pictures.patterns, LONGEST["pattern"]),
        "LUMA_DC_SIZES": oracle.walk(pictures.sizes(0), LONGEST["size"]),
        "CHROMA_DC_SIZES": oracle.walk(pictures.sizes(LUMA_BLOCKS), LONGEST["size"]),
        "COEFFICIENTS": oracle.walk(pictures.coefficients(has_other_codes=False), LONGEST["coefficient"]),
        "INTRA_COEFFICIENTS": oracle.walk(pictures.coefficients(has_other_codes=True), LONGEST["coefficient"]),
    }
    for kind, name in (("P", "PREDICTED_TYPES"), ("B", "BIDIRECTIONAL_TYPES")):
        pictures.use(kind)
        found[name] = oracle.walk(pictures.types, LONGEST["type"])
    for name in ("COEFFICIENTS", "INTRA_COEFFICIENTS"):
        found[name] = {code: about for code, about in found[name].items() if isinstance(about, tuple)}
    if next(increments([SKIPPING_33 + NEXT])) == ESCAPE_INCREMENT:
        found["ADDRESS_INCREMENTS"][SKIPPING_33] = ESCAPE_INCREMENT
    found["ADDRESS_INCREMENTS"][STUFFING] = STUFFING_INCREMENT
    # what 8 bits and the usual chroma format have no use for has the last free code
    for name, unused in (("PATTERNS", 0), ("LUMA_DC_SIZES", 11), ("CHROMA_DC_SIZES", 11)):
        found[name][free_code(found[name])] = unused
    return found


def free_code(codes: Codes) -> str:
    """The shortest one that neither begins others nor begins with others."""
    longest = max(map(len, codes))
    candidates = (oracle.to_bits(value, length) for length in range(1, longest + 1) for value in range(1, 1 << length))
    return next(
        code for code in candidates if not any(code.startswith(other) or other.startswith(code) for other in codes)
    )


def main() -> int:
    vectors = h263.vectors(h263.table(Path(sys.argv[1]).read_text(encoding="utf-8"), "14"))
    found = find_all({**vectors})
    found["VECTOR_CODES"] = {code: part for code, part in vectors.items() if abs(part) <= REACH}
    names = dict.fromkeys(("INTRA_TYPES", "PREDICTED_TYPES", "BIDIRECTIONAL_TYPES"), NAMES)
    increments = {"ESCAPE_INCREMENT": ESCAPE_INCREMENT, "STUFFING_INCREMENT": STUFFING_INCREMENT}
    return rust_tables.handle(found, sys.argv[2:], {**names, "ADDRESS_INCREMENTS": increments})


if __name__ == "__main__":
    sys.exit(main())
