"""Pictures of 3x3 macroblocks that are predicted from one with noise, for the search of codes with oracle.py.

The macroblock in the middle has what is unknown, the ones behind it are skipped, and the last one has a random vector:
only when the unknown part ends where it is thought to end, the skipped ones stay as they are and the last one is a
shifted piece of the picture before.
"""

import math
import random
import subprocess
from functools import cached_property

import oracle

SIDE = 48
MACROBLOCK = 16
BLOCK = 8
MIDDLE = 4
SKIPPED = (0, 1, 2, 3, 5, 6, 7)
LAST = 8
LUMA_BLOCKS = 4
BLOCKS = 6
GRAY = 128
TRIES = 14
FARTHEST = 32
Vector = tuple[int, int]
SKIP = "1"
CODED = "0"


class Pictures:
    """The formats tell their name in AVI files, the encoder of ffmpeg, and how a predicted picture begins."""

    width = height = SIDE
    fourcc: bytes
    encoder: str
    # settings of the stream that the file keeps
    config = b""
    # a macroblock with a vector and nothing else, whose vector follows
    no_blocks: str
    # what no code of a vector of zero begins with: a picture is also as it was behind the place of an error
    moving: str

    def __init__(self) -> None:
        self.random = random.Random(2)
        self.packet, self.first = self.first_picture()

    def header(self) -> str:
        raise NotImplementedError

    def first_picture(self) -> tuple[bytes, bytes]:
        """A coded intra picture of soft noise, and what it looks like."""
        noise = random.Random(1)
        columns, rows = self.width // 3 + 1, self.height // 3 + 1
        grid = [[noise.randrange(30, 226) for _ in range(columns)] for _ in range(rows)]
        luma = bytes(grid[y // 3][x // 3] for y in range(self.height) for x in range(self.width))
        source = luma + bytes([GRAY]) * (len(luma) // 2)
        size = f"{self.width}x{self.height}"
        command = ["ffmpeg", "-v", "error", "-f", "rawvideo", "-pix_fmt", "yuv420p", "-s", size, "-i", "-"]
        command += ["-c:v", self.encoder, "-q:v", "3", "-f", "rawvideo", "-"]
        packet = subprocess.run(command, input=source, capture_output=True, check=True).stdout
        return packet, self.decode([packet])[0]

    def decode(self, packets: list[bytes]) -> list[bytes]:
        data = oracle.avi(self.fourcc, self.width, self.height, packets, self.config)
        return oracle.decode("test.avi", data, len(packets), self.width * self.height * 3 // 2)

    def noise(self, count: int) -> str:
        return oracle.to_bits(self.random.getrandbits(count), count)

    def show(self, middles: list[str]) -> list[bytes | None]:
        """The pictures with each of these in the middle, or `None` where something else is not as it should be."""
        packets = []
        for middle in middles:
            tail = SKIP * (LAST - MIDDLE - 1) + CODED + self.no_blocks + self.moving + self.noise(64)
            packets += [self.packet, oracle.to_bytes(self.header() + SKIP * MIDDLE + middle + tail)]
        return [picture if self.ends_well(picture) else None for picture in self.decode(packets)[1::2]]

    def ends_well(self, picture: bytes) -> bool:
        stays = bool(picture) and all(luma_of(picture, index) == luma_of(self.first, index) for index in SKIPPED)
        return stays and self.last.get(luma_of(picture, LAST), (0, 0)) != (0, 0)

    @cached_property
    def middle(self) -> dict[bytes, Vector]:
        return self.shifted(MIDDLE)

    @cached_property
    def last(self) -> dict[bytes, Vector]:
        return self.shifted(LAST)

    def shifted(self, index: int) -> dict[bytes, Vector]:
        """All pieces of the picture that a vector can lead to, by halves of a sample."""

        def sample(x: int, y: int) -> int:
            return self.first[min(max(y, 0), SIDE - 1) * SIDE + min(max(x, 0), SIDE - 1)]

        def piece(dx: int, dy: int) -> bytes:
            x0, y0 = index % 3 * MACROBLOCK + (dx >> 1), index // 3 * MACROBLOCK + (dy >> 1)
            taps = [(i, j) for j in range(1 + (dy & 1)) for i in range(1 + (dx & 1))]
            return bytes(
                (sum(sample(x + i, y + j) for i, j in taps) + len(taps) // 2) // len(taps)
                for y in range(y0, y0 + MACROBLOCK)
                for x in range(x0, x0 + MACROBLOCK)
            )

        reach = range(-FARTHEST, FARTHEST)
        pieces: dict[bytes, Vector] = {}
        for vector in sorted(((dx, dy) for dy in reach for dx in reach), key=lambda vector: math.hypot(*vector)):
            pieces.setdefault(piece(*vector), vector)
        return pieces


def luma_of(picture: bytes, index: int) -> bytes:
    left, top = index % 3 * MACROBLOCK, index // 3 * MACROBLOCK
    return b"".join(picture[(top + y) * SIDE + left :][:MACROBLOCK] for y in range(MACROBLOCK))


def quarter(luma: bytes, index: int) -> bytes:
    left, top = index % 2 * BLOCK, index // 2 * BLOCK
    return b"".join(luma[(top + y) * MACROBLOCK + left :][:BLOCK] for y in range(BLOCK))


def blocks_of(picture: bytes) -> list[bytes]:
    """The six blocks of the macroblock in the middle."""
    luma = luma_of(picture, MIDDLE)
    shown = [quarter(luma, index) for index in range(LUMA_BLOCKS)]
    half = SIDE // 2
    for plane in range(BLOCKS - LUMA_BLOCKS):
        start = SIDE * SIDE + plane * half * half
        shown.append(b"".join(picture[start + (BLOCK + y) * half + BLOCK :][:BLOCK] for y in range(BLOCK)))
    return shown
