"""`dicom_rs::display` on DICOM files against pydicom and DCMTK's `dcm2img`.

Files are written by pydicom in Implicit VR, Explicit VR Little Endian and Explicit VR Big Endian: planar and interleaved RGB, signed and unsigned gray frames with rescale, windows and lookup table sequences, PALETTE COLOR with tables and segments of 8 and 16 bit entries, frames of single bits. Stored samples and palettes have to equal pydicom's, a shown gray frame has to be the rounded value pydicom computes and within one level of `dcm2img`.

Usage: cargo build --release -p imagia --example dicom_display --features dicom-object
    uv run --no-project --with pydicom --with numpy --with pillow python3 -I scripts/verify_dicom_display.py ../target/release/examples/dicom_display [DIR...]
Every file with pixels below the directories (pydicom's own `data/test_files`, for example) is compared in the same way.
Only the first four frames of a file are read. Not compared: files pydicom cannot read with these packages.
"""

import io
import itertools
import shutil
import subprocess
import sys
import warnings
from collections import Counter
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path

import numpy as np
import pydicom
from PIL import Image
from pydicom.dataset import Dataset, FileMetaDataset
from pydicom.pixels.processing import apply_color_lut, apply_modality_lut, apply_voi_lut
from pydicom.sequence import Sequence
from pydicom.uid import (
    ExplicitVRBigEndian,
    ExplicitVRLittleEndian,
    ImplicitVRLittleEndian,
    JPEG2000Lossless,
    JPEGLossless,
    JPEGLosslessSV1,
    JPEGLSLossless,
    RLELossless,
    SecondaryCaptureImageStorage,
    generate_uid,
)

WORK = Path(__file__).resolve().parents[1] / "tmp" / "scratch" / "dicom_display"
SYNTAXES = {"implicit": ImplicitVRLittleEndian, "little": ExplicitVRLittleEndian, "big": ExplicitVRBigEndian}
LOSSLESS = {JPEG2000Lossless, JPEGLossless, JPEGLosslessSV1, JPEGLSLossless, RLELossless}
ROWS, COLUMNS = 13, 17
WHITE = 255
MAX_FRAMES = 4
LOSSY_TOLERANCE = 1
REFUSED = "nsupported"
ROUNDING = 0.5 + 1e-6
PALETTE_COLOURS = ("Red", "Green", "Blue")


@dataclass(slots=True, frozen=True)
class Case:
    name: str
    path: Path


def is_big(ds: Dataset) -> bool:
    return ds.file_meta.TransferSyntaxUID == ExplicitVRBigEndian


def stored_bytes(samples: np.ndarray, big: bool, word_vr: bool) -> bytes:
    """Pixel data as the file holds it; bytes of an OW element are pairs in words, so big endian swaps them."""
    if samples.itemsize == 2:
        return samples.astype(samples.dtype.newbyteorder(">" if big else "<")).tobytes()
    data = samples.tobytes()
    data += b"\0" * (len(data) % 2)
    return np.frombuffer(data, "<u2").astype(">u2").tobytes() if big and word_vr else data


def base(
    syntax: str, samples: np.ndarray, bits: int, photometric: str, *, word_vr: bool, planar: bool = False
) -> Dataset:
    ds = Dataset()
    ds.file_meta = FileMetaDataset()
    ds.file_meta.TransferSyntaxUID = SYNTAXES[syntax]
    ds.file_meta.MediaStorageSOPClassUID = ds.SOPClassUID = SecondaryCaptureImageStorage
    ds.file_meta.MediaStorageSOPInstanceUID = ds.SOPInstanceUID = generate_uid()
    ds.Rows, ds.Columns = samples.shape[:2]
    ds.SamplesPerPixel = samples.shape[2] if samples.ndim == 3 else 1
    if samples.ndim == 3:
        ds.PlanarConfiguration = int(planar)
    ds.PhotometricInterpretation = photometric
    ds.BitsAllocated = samples.itemsize * 8
    ds.BitsStored = bits
    ds.HighBit = bits - 1
    ds.PixelRepresentation = int(samples.dtype.kind == "i")
    laid_out = np.ascontiguousarray(samples.transpose(2, 0, 1)) if planar else samples
    ds.PixelData = stored_bytes(laid_out, is_big(ds), word_vr)
    ds["PixelData"].VR = "OW" if word_vr else "OB"
    return ds


def samples_of(rng: np.random.Generator, dtype: str, bits: int, channels: int = 0) -> np.ndarray:
    shape = (ROWS, COLUMNS, channels) if channels else (ROWS, COLUMNS)
    low, high = (-(1 << (bits - 1)), 1 << (bits - 1)) if dtype.startswith("i") else (0, 1 << bits)
    return rng.integers(low, high, shape).astype(dtype)


def rgb_cases(rng: np.random.Generator) -> Iterator[tuple[str, Dataset]]:
    for syntax, (dtype, word_vr), planar in itertools.product(
        SYNTAXES, [("u1", False), ("u1", True), ("u2", True)], [False, True]
    ):
        bits = np.dtype(dtype).itemsize * 8
        ds = base(syntax, samples_of(rng, dtype, bits, 3), bits, "RGB", word_vr=word_vr, planar=planar)
        yield f"rgb{bits}-{syntax}-{'OW' if word_vr else 'OB'}-{'planes' if planar else 'pixels'}", ds


def table_item(first: int, bits: int, entries: np.ndarray, *, signed: bool) -> Dataset:
    item = Dataset()
    item.add_new("LUTDescriptor", "SS" if signed else "US", [len(entries), first, bits])
    item.add_new("LUTData", "US", [int(v) for v in entries])
    return item


def gray_cases(rng: np.random.Generator) -> Iterator[tuple[str, Dataset]]:
    layouts = [("u1", 8), ("u2", 12), ("u2", 16), ("i2", 12), ("i2", 16), ("i1", 8)]
    for syntax, (dtype, bits), photometric in itertools.product(SYNTAXES, layouts, ["MONOCHROME1", "MONOCHROME2"]):
        signed = dtype.startswith("i")
        top = 1 << bits
        middle = 0 if signed else top // 2

        def dataset(
            syntax: str = syntax, dtype: str = dtype, bits: int = bits, photometric: str = photometric
        ) -> Dataset:
            return base(syntax, samples_of(rng, dtype, bits), bits, photometric, word_vr=True)

        name = f"gray-{dtype}-{bits}-{syntax}-{photometric[-1]}"
        for function in ("LINEAR", "LINEAR_EXACT", "SIGMOID"):
            ds = dataset()
            ds.WindowCenter, ds.WindowWidth = [middle + top // 10, 1], [top // 3, 2]
            ds.VOILUTFunction = function
            yield f"{name}-{function}", ds
        if bits == 12:
            ds = dataset()
            overlay = rng.integers(0, 16, ROWS * COLUMNS).astype("u2") << 12
            order = ">u2" if is_big(ds) else "<u2"
            ds.PixelData = ((np.frombuffer(ds.PixelData, order) & 0xFFF) | overlay).astype(order).tobytes()
            ds.WindowCenter, ds.WindowWidth = middle, top // 2
            yield f"{name}-high-bits", ds
        ds = dataset()
        ds.RescaleSlope, ds.RescaleIntercept, ds.RescaleType = "1.5", "-100.25", "HU"
        ds.WindowCenter, ds.WindowWidth = f"{middle * 1.5:.1f}", str(top // 2)
        yield f"{name}-rescale", ds

        first = middle - 20
        ds = dataset()
        entries = np.sort(rng.integers(0, 1 << 12, 57))
        ds.VOILUTSequence = Sequence([table_item(first, 12, entries, signed=signed)])
        yield f"{name}-voi-table", ds
        ds = dataset()
        entries = np.sort(rng.integers(0, 1 << 16, 64))
        ds.ModalityLUTSequence = Sequence([table_item(first, 16, entries, signed=signed)])
        ds.ModalityLUTSequence[0].ModalityLUTType = "US"
        ds.WindowCenter, ds.WindowWidth = "30000", "50000"
        yield f"{name}-modality-table", ds


def palette_cases(rng: np.random.Generator) -> Iterator[tuple[str, Dataset]]:
    layouts = [("u1", 8), ("u2", 10), ("u2", 16)]
    tables = [(256, 0), (200, 17), (199, 3)]
    for syntax, (dtype, bits), entry_bits, (count, first) in itertools.product(SYNTAXES, layouts, [8, 16], tables):
        ds = base(syntax, samples_of(rng, dtype, bits), bits, "PALETTE COLOR", word_vr=True)
        for colour in PALETTE_COLOURS:
            name = f"{colour}PaletteColorLookupTable"
            ds.add_new(f"{name}Descriptor", "US", [count, first, entry_bits])
            entries = rng.integers(0, 1 << entry_bits, count).astype(f"u{entry_bits // 8}")
            ds.add_new(f"{name}Data", "OW", stored_bytes(entries, is_big(ds), word_vr=True))
        yield f"palette-{dtype}-{bits}-{syntax}-{count}from{first}-{entry_bits}bit", ds


def segments(rng: np.random.Generator, entry_bits: int) -> tuple[int, np.ndarray]:
    """Number of entries and the segments of a table: values, a line and both again from the start of the data."""
    values = rng.integers(0, 1 << entry_bits, 9)
    line = 40
    offset = [0] * (32 // entry_bits)
    data = [0, len(values), *values, 1, line, int(rng.integers(0, 1 << entry_bits)), 2, 2, *offset]
    return 2 * (len(values) + line), np.array(data, f"u{entry_bits // 8}")


def segmented_cases(rng: np.random.Generator) -> Iterator[tuple[str, Dataset]]:
    for syntax, entry_bits in itertools.product(SYNTAXES, [8, 16]):
        ds = base(syntax, samples_of(rng, "u1", 8), 8, "PALETTE COLOR", word_vr=True)
        for colour in PALETTE_COLOURS:
            count, data = segments(rng, entry_bits)
            name = f"{colour}PaletteColorLookupTable"
            ds.add_new(f"{name}Descriptor", "US", [count, 5, entry_bits])
            ds.add_new(f"Segmented{name}Data", "OW", stored_bytes(data, is_big(ds), word_vr=True))
        yield f"segments-{syntax}-{entry_bits}bit", ds


def bit_cases(rng: np.random.Generator) -> Iterator[tuple[str, Dataset]]:
    for syntax in SYNTAXES:
        ds = base(syntax, samples_of(rng, "u1", 1), 1, "MONOCHROME2", word_vr=True)
        ds.BitsAllocated = 1
        ds.NumberOfFrames = MAX_FRAMES
        bits = rng.integers(0, 2, MAX_FRAMES * ROWS * COLUMNS).astype("u1")
        ds.PixelData = stored_bytes(np.packbits(bits, bitorder="little"), is_big(ds), word_vr=True)
        yield f"bits-{syntax}", ds


def generated(seed: int = 7) -> Iterator[Case]:
    rng = np.random.default_rng(seed)
    for name, ds in itertools.chain(
        rgb_cases(rng), gray_cases(rng), palette_cases(rng), segmented_cases(rng), bit_cases(rng)
    ):
        path = WORK / f"{name}.dcm"
        ds.save_as(path, enforce_file_format=True)
        yield Case(name, path)


def found(directories: list[str]) -> Iterator[Case]:
    for directory in directories:
        for path in sorted(p for p in Path(directory).rglob("*") if p.is_file()):
            try:
                ds = pydicom.dcmread(path)
            except (pydicom.errors.InvalidDicomError, NotImplementedError, OSError):
                continue
            if "PixelData" in ds and "TransferSyntaxUID" in ds.file_meta:
                yield Case(path.name, path)


def ours(binary: str, mode: str, path: Path, index: int) -> np.ndarray | str:
    out = WORK / "out.raw"
    done = subprocess.run([binary, mode, str(path), str(index), str(out)], capture_output=True, text=True, check=False)
    if done.returncode:
        return (done.stderr.strip().splitlines() or ["no message"])[-1]
    width, height, _, channels = map(int, done.stdout.split())
    samples = np.fromfile(out, "<u2").astype(np.int64)
    return samples.reshape((height, width, channels) if channels > 1 else (height, width))


def frames(ds: Dataset) -> list[np.ndarray]:
    if ds.BitsAllocated == 1 and is_big(ds) and ds["PixelData"].VR == "OW":
        # pydicom takes the bytes of the words as they are in the file, DCMTK swaps them
        ds.PixelData = np.frombuffer(ds.PixelData, ">u2").astype("<u2").tobytes()
    pixels = ds.pixel_array
    return list(pixels[:MAX_FRAMES]) if int(ds.get("NumberOfFrames") or 1) > 1 else [pixels]


def coloured_by_pydicom(ds: Dataset, frame: np.ndarray) -> np.ndarray:
    """pydicom refuses an odd number of entries of 8 bits because of the byte that pads them, so the table takes it in, and does not swap the words of big endian tables, so it gets them in little endian."""
    count, first, bits = ds.RedPaletteColorLookupTableDescriptor
    segmented = "SegmentedRedPaletteColorLookupTableData" in ds
    plain = Dataset()
    plain.file_meta = FileMetaDataset()
    plain.file_meta.TransferSyntaxUID = ExplicitVRLittleEndian
    plain.PhotometricInterpretation = ds.PhotometricInterpretation
    odd_bytes = bits == 8 and not segmented
    for colour in PALETTE_COLOURS:
        name = f"{colour}PaletteColorLookupTable"
        plain.add_new(f"{name}Descriptor", "US", [count + count % 2 if odd_bytes else count, first, bits])
        data = f"Segmented{name}Data" if segmented else f"{name}Data"
        value = ds[data].value
        plain.add_new(data, "OW", np.frombuffer(value, ">u2").astype("<u2").tobytes() if is_big(ds) else value)
    entries = count or 1 << 16
    return apply_color_lut(frame.clip(max=min(first + entries - 1, np.iinfo(frame.dtype).max)), plain)


def pydicom_tolerance(ds: Dataset) -> float:
    if ds.PhotometricInterpretation != "PALETTE COLOR":
        return ROUNDING
    # the standard does not say how a value halfway on a line is rounded
    return 1 if "SegmentedRedPaletteColorLookupTableData" in ds else 0


def dcmtk_tolerance(ds: Dataset) -> float:
    """`dcm2img` keeps rescaled values as integers and shows LINEAR_EXACT as LINEAR: one unit of the window apart."""
    return 1 + WHITE / float(np.atleast_1d(ds.WindowWidth)[0]) if "WindowWidth" in ds else 1


def shown_by_pydicom(ds: Dataset, frame: np.ndarray) -> np.ndarray | None:
    """The shown frame from 0 to 255, not rounded; `None` where the choice of a window is left to the program."""
    # pydicom subtracts the first mapped value in the type of the samples, which overflows for signed bytes
    values = apply_modality_lut(frame.astype(np.int32), ds)
    if "WindowCenter" in ds:
        shown = apply_voi_lut(values, ds, prefer_lut=False)
        if "ModalityLUTSequence" in ds:
            low, high = 0.0, float((1 << ds.ModalityLUTSequence[0].LUTDescriptor[2]) - 1)
        else:
            signed = ds.PixelRepresentation == 1
            low = -(2.0 ** (ds.BitsStored - 1)) if signed else 0.0
            high = 2.0 ** (ds.BitsStored - 1) - 1 if signed else 2.0**ds.BitsStored - 1
            slope, intercept = float(ds.get("RescaleSlope", 1)), float(ds.get("RescaleIntercept", 0))
            low, high = low * slope + intercept, high * slope + intercept
        shown = (shown - low) / (high - low)
    elif "VOILUTSequence" in ds:
        shown = apply_voi_lut(values, ds) / ((1 << ds.VOILUTSequence[0].LUTDescriptor[2]) - 1)
    else:
        return None
    return WHITE * (1 - shown if ds.PhotometricInterpretation == "MONOCHROME1" else shown)


def shown_by_dcmtk(ds: Dataset, path: Path, index: int) -> np.ndarray | None:
    voi = ["+Wi", "1"] if "WindowCenter" in ds else ["+Wl", "1"]
    done = subprocess.run(
        ["dcm2img", "-q", "+op", "-O", "+F", str(index + 1), *voi, str(path)], capture_output=True, check=False
    )
    if done.returncode or not done.stdout:
        return None
    return np.asarray(Image.open(io.BytesIO(done.stdout))).astype(np.int64)


def check_stored(binary: str, case: Case, ds: Dataset, frame: np.ndarray, index: int) -> str | None:
    got = ours(binary, "stored", case.path, index)
    if isinstance(got, str):
        return f"stored: {got}"
    expected = frame.astype(np.int64) & ((1 << int(ds.BitsStored)) - 1)
    if got.shape != expected.shape:
        return f"stored: {got.shape} instead of {expected.shape}"
    worst = int(np.abs(got - expected).max())
    syntax = ds.file_meta.TransferSyntaxUID
    lossy = syntax.is_encapsulated and syntax not in LOSSLESS
    return f"stored: {worst} apart" if worst > (LOSSY_TOLERANCE if lossy else 0) else None


def check_shown(binary: str, case: Case, ds: Dataset, frame: np.ndarray, index: int) -> Iterator[str]:
    palette = ds.PhotometricInterpretation == "PALETTE COLOR"
    expected = coloured_by_pydicom(ds, frame).astype(np.float64) if palette else shown_by_pydicom(ds, frame)
    if expected is None:
        return
    got = ours(binary, "shown", case.path, index)
    if isinstance(got, str):
        yield f"shown: {got}"
        return
    worst = float(np.abs(got - expected).max())
    if worst > pydicom_tolerance(ds):
        yield f"shown: {worst:.2f} from pydicom"
    if not palette and (theirs := shown_by_dcmtk(ds, case.path, index)) is not None:
        apart = int(np.abs(got - theirs).max())
        if apart > dcmtk_tolerance(ds):
            yield f"shown: {apart} from dcm2img"


def check(binary: str, case: Case, ds: Dataset, frame: np.ndarray, index: int) -> Iterator[str]:
    if stored := check_stored(binary, case, ds, frame, index):
        yield f"frame {index} {stored}"
    if ds.SamplesPerPixel == 1:
        yield from (f"frame {index} {problem}" for problem in check_shown(binary, case, ds, frame, index))


def main() -> int:
    binary, *directories = sys.argv[1:]
    warnings.simplefilter("ignore")
    shutil.rmtree(WORK, ignore_errors=True)
    WORK.mkdir(parents=True)
    summary: Counter[str] = Counter()
    for case in itertools.chain(generated(), found(directories)):
        ds = pydicom.dcmread(case.path)
        try:
            read = frames(ds)
        except (AttributeError, NotImplementedError, RuntimeError, ValueError) as e:
            summary["not read by pydicom"] += 1
            print(f"SKIP  {case.name}: {str(e).splitlines()[0][:120]}")
            continue
        problems = [problem for index, frame in enumerate(read) for problem in check(binary, case, ds, frame, index)]
        refused = bool(problems) and all(REFUSED in problem for problem in problems)
        summary["refused" if refused else "differ" if problems else "equal"] += 1
        for problem in problems:
            print(f"{'NO   ' if refused else 'DIFF '} {case.name} {problem}")
    print(dict(summary))
    return int(summary["differ"] > 0)


if __name__ == "__main__":
    sys.exit(main())
