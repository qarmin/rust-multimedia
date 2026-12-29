"""Decodes OpenJPEG (opj_compress, opj_decompress) streams of several shapes, depths and coding options with `examples/dicom_frame` and compares
with the tool's own decode; also decodes our encoder's output with the tool. Tools in tmp/tools/bin or of the system, examples built with
`cargo build --profile rdebug --features jpeg,jpeg-lossless,jpeg-ls,jpeg2000,htj2k,rle,png,pnm --example dicom_frame
--example encode_to`. Run: `uv run --no-project --with numpy python3 -I scripts/verify_j2k_openjpeg.py`."""

import os
import subprocess
import sys

import numpy as np

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from j2k_reference import EXAMPLES, ROOT, ours_decode, picture, read_pnm, tool, write_pnm

W = f"{ROOT}/tmp/scratch/j2k_reference"
os.makedirs(W, exist_ok=True)
rng = np.random.default_rng(1)

rows = []
for w, h, c, bits in [
    (67, 45, 1, 8),
    (67, 45, 1, 12),
    (67, 45, 1, 16),
    (67, 45, 3, 8),
    (130, 70, 3, 10),
    (31, 300, 1, 16),
]:
    src = picture(rng, w, h, c, bits)
    name = f"{W}/s_{w}x{h}_{c}_{bits}"
    ext = ".ppm" if c == 3 else ".pgm"
    write_pnm(name + ext, src, bits)
    for label, extra in [
        ("rev", []),
        ("rev_rpcl_b32_n4", ["-p", "RPCL", "-b", "32,32", "-n", "4"]),
        ("rev_tiles_prec", ["-t", "32,32", "-c", "[64,64],[32,32]", "-p", "PCRL"]),
        ("rev_cprl_sop_eph", ["-p", "CPRL", "-SOP", "-EPH", "-n", "2"]),
        ("rev_modes63", ["-M", "63", "-p", "RLCP"]),
        ("rev_layers", ["-r", "40,10,1", "-p", "LRCP"]),
        ("irr_r20", ["-I", "-r", "20"]),
        ("irr_q40_tiles", ["-I", "-q", "40", "-t", "48,40"]),
        ("irr_modes_layers", ["-I", "-r", "30,10,4", "-M", "7"]),
        ("rev_nomct", ["-mct", "0"]),
    ]:
        j = f"{name}_{label}.j2k"
        r = subprocess.run([tool("opj_compress"), "-i", name + ext, "-o", j, *extra], capture_output=True)
        if r.returncode:
            rows.append((os.path.basename(j), "opj_compress failed", r.stderr.decode()[-200:]))
            continue
        subprocess.run([tool("opj_decompress"), "-i", j, "-o", j + ext], check=True, capture_output=True)
        ref = read_pnm(j + ext)
        try:
            ours = ours_decode(j, w, h, bits, c, "1.2.840.10008.1.2.4.91")
            rows.append(
                (
                    os.path.basename(j),
                    f"ours vs opj max {np.abs(ours - ref).max()} n>0 {(ours != ref).sum()}",
                    f"opj vs src max {np.abs(ref - src).max()}",
                )
            )
        except subprocess.CalledProcessError:
            rows.append((os.path.basename(j), "OURS FAILED", ""))
    for enc in ["j2kll", "j2kq90"]:
        j = f"{name}_ours_{enc}.j2k"
        subprocess.run([f"{EXAMPLES}/encode_to", name + ext, enc, j], check=True)
        r = subprocess.run([tool("opj_decompress"), "-i", j, "-o", j + ext], capture_output=True)
        if r.returncode:
            rows.append((os.path.basename(j), "OPJ DECOMPRESS FAILED", r.stderr.decode()[-200:]))
            continue
        ref = read_pnm(j + ext)
        ours = ours_decode(j, w, h, bits, c, "1.2.840.10008.1.2.4.91")
        rows.append(
            (
                os.path.basename(j),
                f"opj(ours) vs src max {np.abs(ref - src).max()}",
                f"opj vs ours max {np.abs(ref - ours).max()}",
            )
        )
for r in rows:
    print(*r, sep="  ")
