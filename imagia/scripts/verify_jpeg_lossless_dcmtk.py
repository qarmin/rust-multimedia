"""Lossless JPEG (DICOM .57/.70) against DCMTK in both directions: dcmcjpeg +el with predictors 1 to 7 and point
transforms 0 and 2 decoded by `examples/dicom_frame` and dcmdjpeg, our `Encode::JpegLossless` streams of every predictor
decoded by dcmdjpeg; 8, 12 and 16-bit gray and 8-bit RGB. Build `cargo build --profile rdebug --features
jpeg,jpeg-lossless,jpeg-ls,jpeg2000,htj2k,rle,png,pnm --example dicom_frame --example encode_to`, run
`uv run --no-project --with pydicom --with numpy --with pillow python3 -I scripts/verify_jpeg_lossless_dcmtk.py`."""

import os
import subprocess
import sys

import numpy as np
import pydicom

R = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EX = f"{R}/../target/rdebug/examples"
W = f"{R}/tmp/scratch/lossless_dcmtk"
os.makedirs(W, exist_ok=True)
sys.path.insert(0, f"{R}/scripts")
from pathlib import Path

import dicom_wrap as dw

rng = np.random.default_rng(9)
for w, h, spp, bits in [(45, 31, 1, 8), (45, 31, 1, 12), (45, 31, 1, 16), (33, 20, 3, 8)]:
    y, x = np.mgrid[0:h, 0:w]
    mx = (1 << bits) - 1
    src = (
        (
            (x * 5 + y * 3)[..., None] * (mx // 300)
            + np.arange(spp) * 17
            + rng.integers(0, 1 << max(bits - 6, 1), (h, w, spp))
        )
        % (mx + 1)
    ).astype(np.uint16)
    if spp == 1:
        src = src[..., 0]
    alloc = 16 if bits > 8 else 8
    pi = "RGB" if spp == 3 else "MONOCHROME2"
    dw.wrap(
        f"{W}/raw.dcm",
        h,
        w,
        spp,
        bits,
        alloc,
        src.astype("<u2" if alloc > 8 else "u1").tobytes(),
        "1.2.840.10008.1.2.1",
        False,
        pi,
    )
    res = []
    for sv in range(1, 8):
        for pt in [0, 2]:
            flags = ["+el", "+sv", str(sv), "+pt", str(pt)]
            r = subprocess.run(["dcmcjpeg", *flags, f"{W}/raw.dcm", f"{W}/c.dcm"], capture_output=True, text=True)
            if r.returncode:
                res.append(f"sv{sv}pt{pt}:enc-fail")
                continue
            subprocess.run(["dcmdjpeg", f"{W}/c.dcm", f"{W}/d.dcm"], check=True, capture_output=True)
            ref = pydicom.dcmread(f"{W}/d.dcm").pixel_array.astype(int)
            Path(f"{W}/f.jpg").write_bytes(dw.fragment(f"{W}/c.dcm"))
            r = subprocess.run(
                [
                    f"{EX}/dicom_frame",
                    "1.2.840.10008.1.2.4.57",
                    str(w),
                    str(h),
                    str(bits),
                    str(spp),
                    pi,
                    f"{W}/f.jpg",
                    f"{W}/f.raw",
                ],
                capture_output=True,
                text=True,
            )
            if r.returncode:
                res.append(f"sv{sv}pt{pt}:OURS-FAIL {r.stderr.strip().splitlines()[-1][-80:]}")
                continue
            o = np.fromfile(f"{W}/f.raw", "<u2").astype(int).reshape(ref.shape)
            res.append(f"sv{sv}pt{pt}:{np.abs(o - ref).max()}")
    pnm = f"{W}/in.{'ppm' if spp == 3 else 'pgm'}"
    with open(pnm, "wb") as f:
        f.write(f"P{6 if spp == 3 else 5}\n{w} {h}\n{mx}\n".encode())
        f.write(src.astype(">u2" if bits > 8 else "u1").tobytes())
    for sv in range(1, 8):
        subprocess.run([f"{EX}/encode_to", pnm, f"jpegll{sv}", f"{W}/o.jpg"], check=True)
        dw.wrap(
            f"{W}/o.dcm", h, w, spp, bits, alloc, Path(f"{W}/o.jpg").read_bytes(), "1.2.840.10008.1.2.4.57", True, pi
        )
        r = subprocess.run(["dcmdjpeg", f"{W}/o.dcm", f"{W}/od.dcm"], capture_output=True, text=True)
        if r.returncode:
            res.append(f"ours-sv{sv}:DCMDJPEG-FAIL")
            continue
        res.append(f"ours-sv{sv}:{np.abs(pydicom.dcmread(f'{W}/od.dcm').pixel_array.astype(int) - src).max()}")
    print(f"{w}x{h}x{spp} {bits}b", " ".join(res))
