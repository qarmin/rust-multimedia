"""Finds the coefficients that a block of samples was made of."""

import math

SIZE = 8


def _basis(frequency: int, place: int) -> float:
    scale = math.sqrt((1 if frequency == 0 else 2) / SIZE)
    return scale * math.cos((2 * place + 1) * frequency * math.pi / (2 * SIZE))


BASIS = [[_basis(frequency, place) for place in range(SIZE)] for frequency in range(SIZE)]


# places as column and row in the order of the zigzag scan
ZIGZAG = sorted(((x, y) for y in range(SIZE) for x in range(SIZE)), key=lambda at: (sum(at), at[sum(at) % 2]))


def coefficients(samples: bytes, threshold: float) -> dict[int, float]:
    """The large coefficients by their place in the zigzag scan."""
    rows = [[sum(BASIS[u][x] * samples[y * SIZE + x] for x in range(SIZE)) for u in range(SIZE)] for y in range(SIZE)]
    found = {}
    for index, (u, v) in enumerate(ZIGZAG):
        value = sum(BASIS[v][y] * rows[y][u] for y in range(SIZE))
        if index and abs(value) > threshold:
            found[index] = value
    return found
