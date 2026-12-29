"""Shared by the comparisons of JPEG 2000 with OpenJPEG and OpenJPH: test pictures, PNM files and our decode through `examples/dicom_frame`."""

import os
import shutil
import subprocess
import sys
from pathlib import Path

import numpy as np

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EXAMPLES = f"{ROOT}/../target/rdebug/examples"


def tool(name: str) -> str:
    """One built below `tmp/tools` goes before that of the system."""
    found = shutil.which(name, path=f"{ROOT}/tmp/tools/bin{os.pathsep}{os.environ['PATH']}")
    if found is None:
        sys.exit(f"{name} is missing")
    return found


def picture(rng: np.random.Generator, w: int, h: int, c: int, bits: int) -> np.ndarray:
    y, x = np.mgrid[0:h, 0:w]
    base = (x * 3 + y * 5)[..., None] + np.arange(c) * 17
    v = base * ((1 << bits) - 1) // (w * 3 + h * 5 + 40) + rng.integers(0, 1 << max(bits - 5, 1), (h, w, c))
    return np.clip(v, 0, (1 << bits) - 1).astype(np.uint16)


def write_pnm(path: str, a: np.ndarray, bits: int) -> None:
    h, w, c = a.shape
    with open(path, "wb") as f:
        f.write(f"P{6 if c == 3 else 5}\n{w} {h}\n{(1 << bits) - 1}\n".encode())
        f.write(a.astype(">u2" if bits > 8 else "u1").tobytes())


def read_pnm(path: str) -> np.ndarray:
    d = Path(path).read_bytes()
    parts, at = [], 0
    while len(parts) < 4:
        while d[at : at + 1].isspace():
            at += 1
        if d[at : at + 1] == b"#":
            at = d.index(b"\n", at)
            continue
        s = at
        while not d[at : at + 1].isspace():
            at += 1
        parts.append(d[s:at])
    at += 1
    w, h, mx = int(parts[1]), int(parts[2]), int(parts[3])
    c = 3 if parts[0] == b"P6" else 1
    dt = ">u2" if mx > 255 else "u1"
    return np.frombuffer(d[at:], dtype=dt, count=w * h * c).reshape(h, w, c).astype(np.int64)


def ours_decode(path: str, w: int, h: int, bits: int, c: int, uid: str) -> np.ndarray:
    out = path + ".raw"
    subprocess.run(
        [
            f"{EXAMPLES}/dicom_frame",
            uid,
            str(w),
            str(h),
            str(bits),
            str(c),
            "RGB" if c == 3 else "MONOCHROME2",
            path,
            out,
        ],
        check=True,
    )
    return np.fromfile(out, dtype="<u2").reshape(h, w, c).astype(np.int64)
