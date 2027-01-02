"""Generate the synthetic test corpus with ffmpeg: small videos of generated patterns and what ffmpeg reads from them.

Usage: uv run scripts/make_samples.py [name filter ...]

Next to every sample `x` two text files are written, so that the tests need no external program:
- `x.packets`: stream index, pts, dts (microseconds or -), size, file offset or -, K for key packets;
- `x.frames`: pts in microseconds and the MD5 of the planes, one line for each frame in display order;
- `x.blocks` in its place for codecs without an exact inverse DCT: the size of the luma plane, of the chroma planes, then
  for each frame the rounded mean of every 8x8 block, plane after plane.
Samples below `unsupported/` only check that a missing feature is reported as such, those below `remux/` are for single tests of
cuts and of files in other containers.
"""

import base64
import hashlib
import json
import re
import struct
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from fractions import Fraction
from itertools import pairwise
from pathlib import Path

import wmv2_tools

CORPUS = Path(__file__).resolve().parent.parent / "tests" / "corpus"
MICROSECONDS = 1_000_000
WITHOUT_RESULTS = ("unsupported/", "shape/", "colors/", "remux/")
BIT_EXACT = ["-map_metadata", "-1", "-fflags", "+bitexact", "-flags:v", "+bitexact", "-flags:a", "+bitexact"]

# x264 leaves here the pictures it rebuilt, for streams that ffmpeg decodes wrongly
REBUILT = CORPUS / "rebuilt.yuv"


def pattern(size: str = "176x144", rate: str = "25", frames: int = 14, noise: int = 6) -> list[str]:
    graph = f"testsrc2=s={size}:r={rate},scroll=h=0.011:v=0.007,noise=alls={noise}:allf=t+u:all_seed=7"
    return ["-f", "lavfi", "-i", graph, "-frames:v", str(frames)]


def fractal(size: str = "176x144", frames: int = 14) -> list[str]:
    return ["-f", "lavfi", "-i", f"mandelbrot=s={size}:r=25:end_pts=40", "-frames:v", str(frames)]


def fractal_of_dv(size: str, rate: str) -> list[str]:
    return ["-f", "lavfi", "-i", f"mandelbrot=s={size}:r={rate}:end_pts=40", "-frames:v", "1"]


def film(seed: int, changes: str = "null") -> list[str]:
    """Ten seconds of five scenes that depend on the seed, changed by a filter."""
    source = "s=160x120:r=10"
    scenes = [
        f"gradients={source}:n=4:seed={seed}:speed=0.05:d=2",
        f"cellauto={source}:rule={[30, 110, 90][seed % 3]}:seed={seed}:ratio=0.4,gblur=2,trim=duration=2",
        f"mandelbrot={source}:start_x={-0.7 - seed / 50}:start_scale={0.5 / seed}:end_pts=30,trim=duration=2",
        f"life={source}:seed={seed}:ratio=0.2:mold=8:death_color=#404080,gblur=3,trim=duration=2",
        f"gradients={source}:n=3:seed={seed + 40}:type=radial:speed=0.1:d=2",
    ]
    parts = ";".join(f"{scene},format=yuv420p,setsar=1[s{index}]" for index, scene in enumerate(scenes))
    names = "".join(f"[s{index}]" for index in range(len(scenes)))
    graph = f"{parts};{names}concat=n={len(scenes)},{changes}"
    return ["-filter_complex", graph]


# five seconds of a film and as much of something else behind them
HALF_NEW = (
    "trim=1:6,setpts=PTS-STARTPTS[old];"
    "gradients=s=160x120:r=10:n=5:seed=77:speed=0.08:d=2.5,format=yuv420p,setsar=1[new];"
    "testsrc2=s=160x120:r=10:d=2.5,format=yuv420p,setsar=1[last];[old][new][last]concat=n=3"
)


LATER_SCENE = "gradients=s=160x120:r=25:n=5:seed=77:speed=0.02:d=1,setsar=1[new];[old][new]concat"


def with_tone(source: list[str]) -> list[str]:
    return [
        *source[:4],
        "-f",
        "lavfi",
        "-i",
        "sine=f=440:r=44100",
        *source[4:],
        "-shortest",
        "-c:a",
        "aac",
        "-b:a",
        "32k",
    ]


@dataclass(frozen=True)
class Sample:
    path: str
    source: list[str]
    options: list[str] = field(default_factory=list)


def x264(params: str, *, profile: str = "high", pixels: str = "yuv420p", crf: int = 27) -> list[str]:
    base = ["-c:v", "libx264", "-pix_fmt", pixels, "-profile:v", profile, "-crf", str(crf), "-threads", "1"]
    return [*base, "-x264-params", params]


H264 = [
    Sample("h264/baseline_cavlc.mp4", pattern(), x264("ref=2:keyint=8", profile="baseline")),
    Sample("h264/main_cabac_b.mp4", pattern(), x264("bframes=3:ref=3:b-pyramid=normal", profile="main")),
    Sample("h264/main_cavlc_b_temporal.mp4", pattern(), x264("cabac=0:bframes=2:direct=temporal", profile="main")),
    Sample("h264/high_8x8dct_cabac.mp4", fractal(), x264("bframes=3:ref=4:partitions=all:me=umh:subme=9:trellis=2")),
    Sample("h264/high_8x8dct_cavlc.mp4", fractal(), x264("cabac=0:bframes=3:ref=4:partitions=all:direct=auto")),
    Sample("h264/scaling_matrix.mp4", pattern(), x264("cqm=jvt:bframes=1")),
    # several groups of pictures, whose ends tell that there are matrices
    Sample(
        "h264/scaling_matrix_groups.mp4",
        pattern(frames=20, noise=2),
        x264("cqm=jvt:bframes=1:keyint=6:min-keyint=6:scenecut=0"),
    ),
    # more than eight pictures to predict from, whose number the headers with weights depend on
    Sample(
        "h264/many_references.mp4",
        [*pattern(frames=60, noise=2), "-vf", "fade=in:0:50"],
        x264("ref=12:bframes=2:weightp=2:keyint=30:min-keyint=30:scenecut=0"),
    ),
    Sample("h264/weighted_fade.mp4", [*pattern(), "-vf", "fade=in:0:12"], x264("bframes=2:weightp=2:weightb=1")),
    Sample("h264/interlaced_cabac.mp4", pattern(), x264("tff=1:bframes=2:ref=3")),
    Sample(
        "h264/interlaced_constrained.mp4",
        [
            *("-f", "lavfi", "-i", "testsrc2=s=176x160:r=25,noise=alls=27:allf=t:all_seed=7"),
            *("-vf", "tinterlace=interleave_top,fieldorder=tff", "-frames:v", "8"),
        ],
        x264(f"tff=1:cabac=0:constrained-intra=1:bframes=0:dump-yuv={REBUILT}", crf=28),
    ),
    Sample("h264/interlaced_cavlc.mp4", pattern(), x264("bff=1:cabac=0:bframes=2:direct=spatial")),
    Sample("h264/slices_cabac.mp4", pattern(), x264("slices=5:bframes=1")),
    Sample("h264/slices_cavlc.mp4", pattern(), x264("slice-max-size=300:cabac=0:bframes=1")),
    Sample(
        "h264/zerolatency_refresh.mp4", pattern(), x264("sliced-threads=1:slices=3:intra-refresh=1:bframes=0:keyint=6")
    ),
    Sample("h264/open_gop.mp4", pattern(frames=24), x264("open-gop=1:keyint=8:bframes=3")),
    Sample("h264/no_deblock_low_qp.mp4", pattern(size="96x80", frames=6), x264("no-deblock=1", crf=4)),
    Sample("h264/cropped.mp4", pattern(size="150x86"), x264("bframes=2")),
    Sample("h264/one_macroblock.mp4", pattern(size="16x16"), x264("bframes=1")),
    Sample("h264/high422.mp4", pattern(), x264("bframes=2", profile="high422", pixels="yuv422p")),
    Sample(
        "h264/high422_cavlc_10bit.mp4", pattern(), x264("cabac=0:bframes=2", profile="high422", pixels="yuv422p10le")
    ),
    Sample("h264/high10.mp4", pattern(), x264("bframes=2", profile="high10", pixels="yuv420p10le")),
    Sample("h264/high444_cabac.mp4", fractal(), x264("bframes=2:partitions=all", profile="high444", pixels="yuv444p")),
    Sample(
        "h264/high444_cavlc_interlaced_10bit.mp4",
        pattern(),
        x264("cabac=0:tff=1:bframes=2:chroma-qp-offset=3", profile="high444", pixels="yuv444p10le"),
    ),
    Sample(
        "h264/high444_lossless.mp4",
        pattern(size="96x80", frames=6),
        x264("qp=0:keyint=3", profile="high444", pixels="yuv444p"),
    ),
    Sample("h264/gray.mp4", pattern(), x264("bframes=1", pixels="gray")),
    Sample("h264/lossless.mp4", pattern(size="96x80", frames=8), x264("qp=0:bframes=1", profile="high444")),
    Sample(
        "h264/lossless_cavlc_422.mp4",
        pattern(size="96x80", frames=6),
        x264("qp=0:cabac=0:keyint=3", profile="high444", pixels="yuv422p"),
    ),
    Sample("h264/avc3_in_band.mp4", pattern(), [*x264("bframes=1:keyint=6"), "-tag:v", "avc3", "-bsf:v", "dump_extra"]),
]


def x265(params: str, *, pixels: str = "yuv420p", crf: int = 27) -> list[str]:
    params = ":".join(filter(None, ["log-level=error:pools=1:frame-threads=1", params]))
    return ["-c:v", "libx265", "-pix_fmt", pixels, "-crf", str(crf), "-tag:v", "hvc1", "-x265-params", params]


HEVC = [
    Sample("hevc/main.mp4", pattern(), x265("bframes=3:keyint=8")),
    Sample("hevc/open_gop.mp4", pattern(frames=24), x265("open-gop=1:keyint=8:bframes=3")),
    Sample("hevc/closed_gop.mkv", pattern(frames=24), x265("open-gop=0:keyint=8:bframes=2")),
    Sample(
        "hevc/leading.ts",
        pattern(frames=24),
        # the first group is lost, so the file begins with a key picture and others that are shown before it
        [*x265("open-gop=0:radl=2:keyint=8:min-keyint=8:bframes=3"), "-bsf:v", "noise=drop=lt(n\\,14)"],
    ),
    Sample("hevc/main10.mp4", pattern(), x265("bframes=2", pixels="yuv420p10le")),
    Sample("hevc/main12.mp4", pattern(frames=8), x265("bframes=2", pixels="yuv420p12le")),
    Sample("hevc/yuv444.mp4", pattern(frames=8), x265("bframes=2", pixels="yuv444p")),
    Sample("hevc/yuv422.mp4", pattern(frames=8), x265("bframes=2:rd=6:rect=1:cu-lossless=1", pixels="yuv422p")),
    Sample("hevc/yuv422_10.mp4", pattern(frames=8), x265("bframes=2:tskip=1", pixels="yuv422p10le")),
    Sample("hevc/gray.mp4", pattern(frames=8), x265("bframes=2", pixels="gray")),
    Sample("hevc/wavefront.mp4", pattern("320x192"), x265("wpp=1:ctu=16:min-cu-size=8:bframes=2")),
    Sample("hevc/slices.mp4", pattern("320x320"), x265("slices=3:ctu=32:bframes=2")),
    Sample(
        "hevc/tools.mp4",
        fractal(),
        x265("wpp=0:rect=1:amp=1:tskip=1:scaling-list=default:rd=6:me=star:ref=4:cu-lossless=1"),
    ),
    Sample("hevc/weighted_fade.mp4", [*pattern(), "-vf", "fade=in:0:12"], x265("weightp=1:weightb=1:bframes=2")),
    Sample("hevc/cropped.mp4", pattern(size="150x86"), x265("bframes=2")),
    Sample("hevc/in_band.mp4", pattern(), [*x265("repeat-headers=1:keyint=6"), "-tag:v", "hev1"]),
    Sample("hevc/low_qp_no_filters.mp4", pattern(size="96x80", frames=6), x265("deblock=0:sao=0:qp=4")),
    Sample("hevc/lossless.mp4", pattern(size="96x80", frames=6), x265("lossless=1")),
    # settings that nothing but the pictures themselves can tell when they are lost, with key pictures close to each other
    Sample(
        "hevc/unusual_samples.mp4",
        [
            *("-f", "lavfi", "-i", "mandelbrot=s=320x240:r=25:start_scale=0.6:end_scale=0.3:end_pts=400"),
            *("-frames:v", "33"),
        ],
        x265("strong-intra-smoothing=0:scaling-list=default:keyint=8:min-keyint=8:bframes=0"),
    ),
    Sample("hevc/chroma_offset.mp4", pattern(size="96x80", frames=4), x265("crqpoffs=12:deblock=-6,-6:qp=48")),
]


def vp9(*options: str, profile: int = 0, pixels: str = "yuv420p", crf: int = 36) -> list[str]:
    base = ["-c:v", "libvpx-vp9", "-pix_fmt", pixels, "-profile:v", str(profile), "-crf", str(crf), "-b:v", "0"]
    return [*base, "-threads", "1", "-cpu-used", "4", *options]


VP9 = [
    Sample("vp9/profile0.webm", pattern(frames=24), vp9("-g", "10")),
    Sample("vp9/alt_ref.webm", pattern(frames=30), vp9("-auto-alt-ref", "1", "-lag-in-frames", "12")),
    Sample("vp9/profile1_444.webm", pattern(frames=8), vp9(profile=1, pixels="yuv444p")),
    Sample("vp9/profile1_440.webm", pattern(frames=8), vp9(profile=1, pixels="yuv440p")),
    Sample("vp9/profile2_10bit.webm", pattern(frames=8), vp9(profile=2, pixels="yuv420p10le")),
    Sample("vp9/profile3_12bit_422.webm", pattern(frames=8), vp9(profile=3, pixels="yuv422p12le")),
    Sample("vp9/tiles.webm", pattern("512x128", frames=8), vp9("-tile-columns", "1", "-tile-rows", "1")),
    Sample("vp9/odd_size.mp4", pattern("151x87"), vp9()),
    Sample("vp9/resilient.webm", pattern(), vp9("-error-resilient", "1", "-frame-parallel", "1")),
    Sample("vp9/lossless.webm", pattern("96x80", frames=6), vp9("-lossless", "1", crf=0)),
    Sample("vp9/realtime.ivf", pattern(frames=24), vp9("-deadline", "realtime", "-aq-mode", "3", "-g", "12")),
]


def vp8(*options: str, crf: int = 30) -> list[str]:
    base = ["-c:v", "libvpx", "-pix_fmt", "yuv420p", "-crf", str(crf), "-b:v", "300k"]
    return [*base, "-threads", "1", "-cpu-used", "2", *options]


ALT_REF = ["-auto-alt-ref", "1", "-lag-in-frames", "12"]
VP8 = [
    Sample("vp8/good.webm", pattern(frames=24), vp8("-g", "10")),
    Sample("vp8/alt_ref.webm", pattern(frames=30), vp8(*ALT_REF)),
    Sample("vp8/partitions.mkv", pattern(frames=12), vp8("-slices", "4", "-error-resilient", "partitions")),
    Sample("vp8/simple_filter.webm", pattern(frames=12), vp8("-profile:v", "1", "-sharpness", "3")),
    Sample("vp8/bilinear.webm", pattern(frames=12), vp8("-profile:v", "2")),
    Sample("vp8/whole_vectors.ivf", pattern(frames=12), vp8("-profile:v", "3")),
    Sample("vp8/odd_size.webm", pattern("151x87"), vp8()),
    Sample("vp8/realtime.ivf", pattern(frames=24), vp8("-deadline", "realtime", "-static-thresh", "100", "-g", "12")),
]


def mjpeg(*options: str, pixels: str = "yuvj420p") -> list[str]:
    return ["-c:v", "mjpeg", "-pix_fmt", pixels, "-q:v", "8", "-huffman", "default", *options]


MJPEG = [
    Sample("mjpeg/yuv420.avi", pattern(frames=8), mjpeg()),
    Sample("mjpeg/yuv422.mov", pattern(frames=8), mjpeg(pixels="yuvj422p")),
    Sample("mjpeg/yuv444.mkv", pattern(frames=8), mjpeg("-huffman", "optimal", pixels="yuvj444p")),
    Sample("mjpeg/odd_size.mkv", pattern("151x87", frames=8), mjpeg()),
]


def mpeg4(*options: str, quality: int = 7) -> list[str]:
    return ["-c:v", "mpeg4", "-q:v", str(quality), "-g", "8", *options]


def xvid(*options: str) -> list[str]:
    return ["-c:v", "libxvid", "-q:v", "7", "-g", "8", *options]


MPEG4 = [
    Sample("mpeg4/simple.avi", pattern(), mpeg4()),
    Sample("mpeg4/four_vectors.mp4", pattern(), mpeg4("-flags", "+mv4+aic", "-mbd", "rd", "-bf", "2")),
    Sample("mpeg4/quarter_samples.mkv", pattern(), mpeg4("-flags", "+qpel+mv4", "-bf", "2")),
    Sample("mpeg4/interlaced.mp4", pattern(), mpeg4("-flags", "+ildct+ilme", "-bf", "2")),
    Sample("mpeg4/interlaced_quarter_samples.avi", pattern(), mpeg4("-flags", "+ildct+ilme+qpel")),
    Sample("mpeg4/video_packets.mp4", pattern(), mpeg4("-ps", "300", "-bf", "1", quality=16)),
    Sample(
        "mpeg4/partitioned.mp4",
        pattern(),
        mpeg4("-data_partitioning", "1", "-ps", "400", "-flags", "+mv4", "-bf", "1", "-g", "6"),
    ),
    Sample("mpeg4/weighted.mov", pattern("151x87"), mpeg4("-mpeg_quant", "1", quality=3)),
    Sample("mpeg4/xvid_b.mkv", pattern(), xvid("-bf", "2")),
    Sample("mpeg4/xvid_global_motion.mkv", pattern(), xvid("-gmc", "1", "-flags", "+qpel+mv4", "-bf", "1")),
    Sample("mpeg4/packed.avi", pattern(), xvid("-bf", "2")),
    # its predicted pictures have hardly more bytes than one without content
    Sample(
        "mpeg4/smallest.mp4",
        ["-f", "lavfi", "-i", "testsrc2=s=16x16:r=25", "-frames:v", "14"],
        mpeg4("-bf", "2", quality=31),
    ),
]


def h263(*options: str, codec: str = "h263") -> list[str]:
    return ["-c:v", codec, "-q:v", "6", "-g", "8", *options]


H263 = [
    Sample("h263/phone.3gp", pattern(), h263()),
    Sample("h263/phone_sound.3gp", with_tone(pattern(frames=25)), h263()),
    Sample("h263/groups.mov", pattern("352x288", frames=9), h263("-ps", "200", "-q:v", "12")),
    Sample("h263/four_vectors.mov", pattern(), h263("-flags", "+mv4")),
    Sample("h263/sub_qcif.mov", pattern("128x96"), h263("-q:v", "20")),
    Sample("h263/version_2.mov", pattern(), h263("-umv", "1", codec="h263p")),
    Sample(
        "h263/version_2_tools.mov",
        pattern(),
        h263("-flags", "+mv4+aic+loop", "-aiv", "1", "-structured_slices", "1", "-ps", "300", codec="h263p"),
    ),
    Sample("h263/sorenson.flv", pattern(), h263(codec="flv1")),
    Sample("h263/sorenson_odd_size.mkv", pattern("150x86"), h263("-q:v", "2", codec="flv1")),
]


def mpeg2(*options: str, quality: int = 6, pixels: str = "yuv420p") -> list[str]:
    return ["-c:v", "mpeg2video", "-pix_fmt", pixels, "-q:v", str(quality), "-g", "8", *options]


OTHER_CODES = ["-intra_vlc", "1", "-alternate_scan", "1", "-non_linear_quant", "1", "-qmax", "28", "-dc", "10"]
CLOSED = ["-flags", "+cgop", "-sc_threshold", "1000000000"]
MPEG2 = [
    Sample("mpeg2/simple.mkv", pattern(), mpeg2()),
    Sample("mpeg2/bidirectional.mp4", pattern(frames=20), mpeg2("-bf", "2")),
    Sample("mpeg2/closed_groups.avi", pattern(frames=20), mpeg2("-bf", "2", *CLOSED)),
    Sample("mpeg2/interlaced.mkv", pattern(), mpeg2("-flags", "+ildct+ilme", "-bf", "2")),
    Sample("mpeg2/other_codes.mkv", pattern(), mpeg2("-bf", "1", *OTHER_CODES, quality=3)),
    Sample("mpeg2/yuv422.mov", pattern(), mpeg2("-flags", "+ildct+ilme", "-bf", "1", pixels="yuv422p")),
    Sample("mpeg2/odd_size.mkv", pattern("151x87"), mpeg2("-bf", "1")),
]
MPEG1 = [
    Sample("mpeg1/bidirectional.mkv", pattern(), ["-c:v", "mpeg1video", "-q:v", "6", "-g", "8", "-bf", "2"]),
    Sample("mpeg1/low_quantizer.avi", pattern("96x80"), ["-c:v", "mpeg1video", "-q:v", "1", "-qmin", "1", "-g", "8"]),
]


def aom(*options: str, pixels: str = "yuv420p", crf: int = 40) -> list[str]:
    base = ["-c:v", "libaom-av1", "-pix_fmt", pixels, "-crf", str(crf), "-b:v", "0", "-cpu-used", "6"]
    return [*base, "-threads", "1", *options]


def svt(params: str, *, pixels: str = "yuv420p") -> list[str]:
    params = ":".join(filter(None, ["lp=1", params]))
    return ["-c:v", "libsvtav1", "-pix_fmt", pixels, "-crf", "40", "-preset", "8", "-svtav1-params", params]


AV1 = [
    Sample("av1/aom.mp4", pattern(frames=24), aom("-g", "10")),
    Sample("av1/aom_alt_ref.mkv", pattern(frames=30), aom("-lag-in-frames", "20")),
    Sample("av1/aom_444.mkv", pattern(frames=6), aom(pixels="yuv444p")),
    Sample("av1/aom_422_12bit.mkv", pattern(frames=6), aom(pixels="yuv422p12le")),
    Sample("av1/aom_10bit.mp4", pattern(frames=8), aom(pixels="yuv420p10le")),
    Sample("av1/aom_gray.mkv", pattern(frames=6), aom(pixels="gray")),
    Sample("av1/aom_grain.mkv", pattern(frames=8), aom("-aom-params", "film-grain-test=2")),
    Sample("av1/aom_tiles.webm", pattern("320x256", frames=6), aom("-tiles", "2x2", "-row-mt", "0")),
    Sample("av1/aom_screen.ivf", fractal(frames=8), aom("-aom-params", "tune-content=screen", crf=20)),
    Sample("av1/aom_lossless.mkv", pattern("96x80", frames=4), aom("-aom-params", "lossless=1", crf=0)),
    Sample("av1/aom_odd_size.mp4", pattern("151x87"), aom()),
    Sample("av1/svt.mp4", pattern(frames=30), svt("keyint=12")),
    Sample("av1/svt_superres.mkv", pattern("256x144", frames=10), svt("superres-mode=1:superres-denom=12")),
    Sample("av1/svt_10bit.webm", pattern(frames=10), svt("film-grain=8", pixels="yuv420p10le")),
    Sample("av1/rav1e.mp4", pattern(frames=12), ["-c:v", "librav1e", "-qp", "120", "-speed", "8", "-g", "6"]),
]

SMALL = x264("bframes=2:keyint=10")
OPEN_GOPS = x264("bframes=3:b-pyramid=normal:open-gop=1:keyint=8:scenecut=0")
FRAGMENTED = "frag_keyframe+empty_moov+default_base_moof"
MP4 = [
    Sample("mp4/audio_moov_last.mp4", with_tone(pattern(frames=25)), SMALL),
    Sample("mp4/audio_faststart.mp4", with_tone(pattern(frames=25)), [*SMALL, "-movflags", "+faststart"]),
    Sample("mp4/audio_ac3.mp4", with_tone(pattern(frames=25)), [*SMALL, "-c:a", "ac3"]),
    Sample("mp4/fragmented.mp4", with_tone(pattern(frames=25)), [*SMALL, "-movflags", FRAGMENTED]),
    Sample("mp4/fragmented_old_base.mp4", with_tone(pattern(frames=25)), [*SMALL, "-movflags", "frag_keyframe"]),
    Sample("mp4/dash.mp4", with_tone(pattern(frames=25)), [*SMALL, "-movflags", "+dash", "-frag_duration", "300000"]),
    Sample("mp4/negative_cts.mp4", pattern(), [*SMALL, "-movflags", "+negative_cts_offsets"]),
    Sample("mp4/delayed_start.mp4", ["-itsoffset", "0.5", *pattern()], SMALL),
    Sample("mp4/quicktime_pcm.mov", with_tone(pattern(frames=25)), [*SMALL, "-c:a", "pcm_s16le"]),
    Sample(
        "mp4/variable_rate.mp4", [*pattern(frames=20), "-vf", "select='not(eq(mod(n,3),1))'", "-fps_mode", "vfr"], SMALL
    ),
    Sample("mp4/rotated.mp4", pattern(), SMALL),
]

MKV = [
    Sample("mkv/audio.mkv", with_tone(pattern(frames=25)), SMALL),
    Sample("mkv/live.mkv", with_tone(pattern(frames=25)), [*SMALL, "-live", "1", "-cluster_time_limit", "300"]),
    Sample("mkv/clusters.mkv", pattern(frames=30), [*SMALL, "-cluster_time_limit", "200"]),
    Sample("mkv/audio_aac_5_1.mkv", with_tone(pattern(frames=25)), [*SMALL, "-ac", "6", "-b:a", "300k"]),
    Sample("mkv/audio_eac3.mkv", with_tone(pattern(frames=25)), [*SMALL, "-c:a", "eac3"]),
    Sample("mkv/audio_flac.mkv", with_tone(pattern(frames=25)), [*SMALL, "-c:a", "flac"]),
    Sample("mkv/audio_mp3.mkv", with_tone(pattern(frames=25)), [*SMALL, "-c:a", "libmp3lame"]),
    Sample("mkv/audio_opus.mkv", with_tone(pattern(frames=25)), [*SMALL, "-c:a", "libopus"]),
]

AVI = [
    Sample("avi/audio_mp3.avi", with_tone(pattern(frames=25)), [*SMALL, "-c:a", "libmp3lame"]),
    Sample("avi/audio_pcm.avi", with_tone(pattern(frames=25)), [*SMALL, "-c:a", "pcm_s16le"]),
    Sample("avi/open_gops.avi", pattern(frames=30), OPEN_GOPS),
    Sample("avi/no_b_frames.avi", pattern(), x264("bframes=0:keyint=5")),
]

TS_SOUND = ["-c:a", "mp2"]
MPEG = [
    Sample("mpegts/h264_open_gop.ts", with_tone(pattern(frames=30)), x264("open-gop=1:keyint=10:bframes=3")),
    Sample("mpegts/hevc.ts", with_tone(pattern(frames=25)), [*x265("bframes=2:keyint=10"), "-tag:v", "0", *TS_SOUND]),
    Sample("mpegts/mpeg2.m2ts", with_tone(pattern(frames=25)), [*mpeg2("-bf", "2"), *TS_SOUND]),
    Sample("mpegts/mpeg4.ts", pattern(), mpeg4("-bf", "1")),
    Sample("mpegps/mpeg2.vob", with_tone(pattern(frames=25)), [*mpeg2("-bf", "2"), *TS_SOUND]),
    Sample("mpegps/ac3.vob", with_tone(pattern(frames=25)), [*mpeg2("-bf", "2"), "-c:a", "ac3"]),
    Sample("mpegps/mpeg1.mpg", pattern(), ["-c:v", "mpeg1video", "-q:v", "6", "-g", "8", "-bf", "2"]),
    Sample("mpegps/h264.vob", pattern(), x264("bframes=2")),
]
FLV = [
    Sample("flv/audio_mp3.flv", with_tone(pattern(frames=25)), [*SMALL, "-c:a", "libmp3lame"]),
    Sample("flv/audio_aac.flv", with_tone(pattern(frames=25)), x264("bframes=0:keyint=5")),
    Sample("flv/hevc.flv", pattern(), [*x265("bframes=2:keyint=8"), "-tag:v", "0"]),
]
# most pictures are replaced by random ones with the tools that ffmpeg does not write
WMV2_TOOLS = "msmpeg4/wmv2_tools.avi"
MSMPEG4 = [
    Sample("msmpeg4/v2.avi", pattern("150x86"), ["-c:v", "msmpeg4v2", "-q:v", "4", "-g", "8"]),
    Sample("msmpeg4/v3.avi", pattern("150x86"), ["-c:v", "msmpeg4", "-q:v", "3", "-g", "8"]),
    Sample("msmpeg4/v3.mov", pattern("64x48"), ["-c:v", "msmpeg4", "-q:v", "3", "-g", "8"]),
    Sample("msmpeg4/coarse.mkv", pattern(), ["-c:v", "msmpeg4", "-q:v", "14", "-g", "8"]),
    Sample("msmpeg4/wmv1.wmv", pattern("150x86"), ["-c:v", "wmv1", "-q:v", "4", "-g", "8"]),
    # small pictures below 128 kbit/s predict the DC coefficients from samples
    Sample("msmpeg4/low_rate.wmv", pattern(), ["-c:v", "wmv1", "-b:v", "100k", "-g", "8"]),
    Sample("msmpeg4/wmv2.wmv", pattern("150x86"), ["-c:v", "wmv2", "-q:v", "4", "-g", "8"]),
    Sample(WMV2_TOOLS, pattern("160x96"), ["-c:v", "wmv2", "-q:v", "4", "-g", "6"]),
]

MXF_SOUND = ["-ar", "48000", "-c:a", "pcm_s16le"]
MXF = [
    Sample("mxf/mpeg2.mxf", with_tone(pattern(frames=20)), [*mpeg2("-bf", "2"), *MXF_SOUND]),
    Sample("mxf/h264.mxf", with_tone(pattern(frames=20)), [*x264("bframes=0:keyint=8"), *MXF_SOUND]),
    # all pictures lie in one element, which the labels do not tell
    Sample(
        "mxf/clip.mxf",
        pattern("256x144", frames=5),
        ["-c:v", "dnxhd", "-profile:v", "dnxhr_lb", "-pix_fmt", "yuv422p", "-f", "mxf_opatom"],
    ),
]

ASF = [
    Sample("asf/mpeg4.asf", with_tone(pattern(frames=25)), [*mpeg4("-g", "8"), "-c:a", "wmav2"]),
    Sample("asf/h264.wmv", with_tone(pattern(frames=25)), [*x264("bframes=0:keyint=8"), "-c:a", "libmp3lame"]),
    Sample("asf/open_gops.asf", pattern(frames=30), OPEN_GOPS),
]


def ffv1(level: int, pixels: str, *options: str) -> list[str]:
    return ["-c:v", "ffv1", "-level", str(level), "-pix_fmt", pixels, *options]


FFV1 = [
    Sample("ffv1/golomb.mkv", pattern("151x87", frames=6), ffv1(3, "yuv420p", "-coder", "0", "-g", "3")),
    Sample("ffv1/range_10bit.mkv", pattern("96x80", frames=6), ffv1(3, "yuv422p10le", "-slices", "6", "-context", "1")),
    Sample("ffv1/rgb_12bit.mp4", pattern("96x80", frames=4), ffv1(3, "gbrp12le", "-slicecrc", "0")),
    Sample("ffv1/version1.avi", pattern("96x80", frames=6), ffv1(1, "yuv444p", "-coder", "range_tab")),
    Sample("ffv1/version0.avi", pattern("96x80", frames=6), ffv1(0, "yuv420p", "-coder", "0")),
    Sample("ffv1/gray_16bit.mkv", pattern("96x80", frames=4), ffv1(3, "gray16le")),
]


def prores(profile: int, pixels: str, *options: str) -> list[str]:
    return ["-c:v", "prores_ks", "-profile:v", str(profile), "-pix_fmt", pixels, *options]


PRORES = [
    Sample("prores/proxy.mov", pattern("151x87", frames=6), prores(0, "yuv422p10le")),
    Sample(
        "prores/interlaced.mov",
        [*pattern("96x80", frames=5), "-vf", "setfield=tff"],
        prores(2, "yuv422p10le", "-flags", "+ildct"),
    ),
    # this encoder fills what a field has below the picture with whatever is in its memory
    Sample(
        "prores/fields_garbage_below.mov",
        [*fractal("176x144", frames=1), "-vf", "setfield=tff"],
        ["-c:v", "prores_aw", "-profile:v", "0", "-pix_fmt", "yuv422p10le", "-flags", "+ildct"],
    ),
    Sample(
        "prores/alpha_4444.mov",
        pattern("96x72", frames=4),
        prores(4, "yuva444p10le", "-alpha_bits", "8", "-mbs_per_slice", "4"),
    ),
]


def dnxhd(profile: str, pixels: str) -> list[str]:
    return ["-c:v", "dnxhd", "-profile:v", profile, "-pix_fmt", pixels]


DNXHD = [
    Sample("dnxhd/lb.mov", pattern("270x150", frames=4), dnxhd("dnxhr_lb", "yuv422p")),
    Sample("dnxhd/hqx_10bit.mov", pattern("270x150", frames=3), dnxhd("dnxhr_hqx", "yuv422p10le")),
    Sample("dnxhd/444.mov", pattern("270x150", frames=2), dnxhd("dnxhr_444", "yuv444p10le")),
]


def dv(pixels: str) -> list[str]:
    return ["-c:v", "dvvideo", "-pix_fmt", pixels]


# every frame has a fixed size, most of which quiet pictures leave empty
DV = [
    Sample("dv/home_50.dv", pattern("720x576", frames=2, noise=12), dv("yuv420p")),
    Sample("dv/home_60.avi", fractal_of_dv("720x480", "30000/1001"), dv("yuv411p")),
    Sample("dv/dvcpro.mov", pattern("720x576", frames=1), dv("yuv411p")),
    Sample("dv/dvcpro50.mov", fractal_of_dv("720x480", "30000/1001"), dv("yuv422p")),
    Sample("dv/high_720.mov", fractal_of_dv("960x720", "60000/1001"), dv("yuv422p")),
    Sample("dv/high_1080_50.mov", fractal_of_dv("1440x1080", "25"), dv("yuv422p")),
    # lines of two pictures alternate, so that some macroblocks have their fields apart
    Sample(
        "dv/high_1080_60.mov",
        [
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=1280x1080:r=60000/1001",
            "-frames:v",
            "1",
            "-vf",
            "tinterlace=interleave_top",
        ],
        dv("yuv422p"),
    ),
]
THEORA = ["-c:v", "libtheora"]
OGG = [
    Sample(
        "ogg/theora.ogv",
        with_tone(pattern("150x86", frames=25)),
        [*THEORA, "-q:v", "5", "-g", "10", "-c:a", "libvorbis"],
    ),
    Sample("ogg/theora.mov", pattern("64x48"), [*THEORA, "-q:v", "6"]),
    Sample("ogg/theora_422.ogv", pattern(), [*THEORA, "-q:v", "2", "-pix_fmt", "yuv422p"]),
    Sample("ogg/theora_444.mkv", pattern(), [*THEORA, "-q:v", "8", "-pix_fmt", "yuv444p"]),
    Sample("ogg/vp8.ogg", with_tone(pattern(frames=25)), [*vp8("-g", "10", *ALT_REF), "-c:a", "libvorbis"]),
]
# without a container, so without times
BARE = [
    Sample("bare/interlaced.m2v", pattern(), mpeg2("-flags", "+ildct+ilme", "-bf", "2")),
    Sample("bare/bidirectional.m1v", pattern(), ["-c:v", "mpeg1video", "-q:v", "6", "-g", "8", "-bf", "2"]),
    Sample(
        "mpeg2/leading.mkv",
        # another scene begins with the pictures that are shown before the second key picture, and the first group is lost
        [
            *("-f", "lavfi", "-i", "testsrc2=s=160x120:r=25,trim=end_frame=7[old];" + LATER_SCENE),
            *("-frames:v", "20"),
        ],
        [*mpeg2("-bf", "2", "-sc_threshold", "1000000000", "-g", "9"), "-bsf:v", "noise=drop=lt(n\\,7)"],
    ),
    Sample("bare/quarter_samples.m4v", pattern(), [*mpeg4("-flags", "+qpel", "-bf", "2"), "-f", "m4v"]),
    Sample("bare/slices.h264", pattern(), x264("slices=3:bframes=2")),
    Sample("bare/main.hevc", pattern(), x265("bframes=2")),
    Sample("bare/aom.obu", pattern("96x80"), aom()),
]

SIMILAR = [
    Sample("similar/first.mp4", film(1), x264("keyint=30", crf=23)),
    Sample("similar/first_boxed.webm", film(1, "scale=200:150,pad=200:190:0:20"), vp9(crf=40)),
    Sample("similar/first_mirrored.mkv", film(1, "hflip,fps=8"), x265("", crf=30)),
    Sample("similar/first_clip.mkv", film(1, "trim=1:7,setpts=PTS-STARTPTS,scale=120:90"), x264("", crf=30)),
    Sample("similar/first_half.mp4", film(1, HALF_NEW), x264("", crf=28)),
    Sample("similar/second.mp4", film(2), x264("", crf=28)),
    Sample("similar/second_square.avi", film(2, "scale=128:128"), x264("bframes=0", crf=30)),
    Sample("similar/third.mp4", film(3), x264("", crf=28)),
]

ANAMORPHIC = [*pattern("64x48", frames=2), "-vf", "setsar=16/11"]
JPEG = ["-c:v", "mjpeg", "-pix_fmt", "yuvj420p", "-q:v", "9"]
# the first four have the shape of samples only in the container, the others only in the codec
SHAPES = [
    Sample("shape/container.mp4", ANAMORPHIC, JPEG),
    Sample("shape/container.mkv", ANAMORPHIC, JPEG),
    Sample("shape/container.avi", ANAMORPHIC, JPEG),
    Sample("shape/container.wmv", ANAMORPHIC, ["-c:v", "msmpeg4v3", "-q:v", "9"]),
    Sample("shape/codec.h264", ANAMORPHIC, x264("")),
    Sample("shape/codec.hevc", ANAMORPHIC, x265("")),
    Sample("shape/codec.m4v", ANAMORPHIC, [*mpeg4(), "-f", "m4v"]),
    Sample("shape/codec.m2v", [*ANAMORPHIC[:-1], "setdar=16/9"], mpeg2()),
    Sample("shape/codec.ogv", ANAMORPHIC, ["-c:v", "libtheora", "-q:v", "3"]),
]

HDR = [*pattern("64x48", frames=2), "-vf", "setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc"]
# the stream says that it knows nothing about its colours
UNTOLD = "metadata=colour_primaries=2:transfer_characteristics=2:matrix_coefficients=2"
# the display of a studio, which the file of ffmpeg leaves to the stream
LIGHT = "master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1):max-cll=1000,400"
COLORS = [
    Sample("colors/container.mp4", HDR, [*x264(""), "-bsf:v", f"h264_{UNTOLD}"]),
    Sample("colors/container.mkv", HDR, [*x265(""), "-bsf:v", f"hevc_{UNTOLD}"]),
    Sample("colors/codec.hevc", HDR, x265("", pixels="yuv420p10le")),
    Sample("colors/codec.obu", HDR, aom()),
    Sample("colors/light.mp4", HDR, x265(LIGHT, pixels="yuv420p10le")),
]


def text(kind: str, content: str) -> list[str]:
    return ["-f", kind, "-i", "data:text/plain;base64," + base64.b64encode(content.encode()).decode()]


SUBTITLES = """1
00:00:00,080 --> 00:00:00,160
Zażółć <i>gęślą</i>

2
00:00:00,240 --> 00:00:00,300
jaźń
"""
CHAPTERS = """;FFMETADATA1
[CHAPTER]
TIMEBASE=1/1000
START=0
END=160
title=Świt
[CHAPTER]
TIMEBASE=1/1000
START=160
END=320
title=Dusk
"""
SOUND = ["-f", "lavfi", "-i", "sine=f=440:r=8000:d=0.32"]
EVERYTHING = [*pattern("64x48", frames=8)[:4], *SOUND, *text("srt", SUBTITLES), *text("ffmetadata", CHAPTERS)]
TRACKS = ["-map", "0:v", *["-map", "1:a"] * 4, "-map", "2:s", "-map_chapters", "3", "-frames:v", "8"]
CODECS = ["-c:a:0", "pcm_s16be", "-c:a:1", "alac", "-c:a:2", "libopus", "-c:a:3", "flac", "-c:s", "srt"]
LABELS = ["-metadata", "title=Ćma", "-metadata:s:a:0", "language=ger", "-metadata:s:a:1", "title=Second voice"]
# Short bursts, which make Vorbis change between its two sizes of blocks.
BURSTS = "anoisesrc=d=2:r=48000:seed=3,volume='if(lt(mod(t,0.37),0.05),1,0.05)':eval=frame"
THEORA = [*pattern("64x48")[:4], "-f", "lavfi", "-i", BURSTS]
VORBIS_OPUS = [
    "-map",
    "0:v",
    *["-map", "1:a"] * 2,
    "-frames:v",
    "50",
    "-c:v",
    "libtheora",
    "-g",
    "10",
    "-c:a:0",
    "libvorbis",
]
SMALL_PICTURES = pattern("64x48", frames=40, noise=2)
DTS = ["-c:v", "mpeg1video", "-q:v", "20", "-c:a", "dca", "-strict", "-2", "-ac", "2", "-b:a", "256k"]
REMUX = [
    Sample("remux/dts.ts", with_tone(pattern("64x48", frames=10)), DTS),
    Sample("remux/dts.vob", with_tone(pattern("64x48", frames=10)), DTS),
    # several pictures share a packet, of which only the first one has a time
    Sample("remux/shared_packets.mpg", SMALL_PICTURES, ["-c:v", "mpeg2video", "-g", "10", "-q:v", "14"]),
    Sample("remux/everything.mkv", EVERYTHING, [*x264("bframes=2:keyint=4"), *TRACKS, *CODECS, *LABELS]),
    Sample("remux/vorbis_opus.ogv", THEORA, [*VORBIS_OPUS, "-c:a:1", "libopus", "-b:a:1", "24k"]),
]

WMV2_SPATIAL = "unsupported/wmv2_spatial.avi"
UNSUPPORTED = [
    Sample(WMV2_SPATIAL, pattern("64x48", frames=4), ["-c:v", "wmv2", "-g", "1"]),
    # ffmpeg stores codecs that Blu-ray discs do not have as private data
    Sample("unsupported/private.m2ts", pattern("64x48", frames=8), mpeg4()),
]

SAMPLES = [
    *H264,
    *HEVC,
    *AV1,
    *VP9,
    *VP8,
    *MPEG4,
    *H263,
    *MPEG2,
    *MPEG1,
    *MJPEG,
    *MP4,
    *MKV,
    *AVI,
    *MPEG,
    *FLV,
    *MSMPEG4,
    *ASF,
    *MXF,
    *FFV1,
    *PRORES,
    *DNXHD,
    *DV,
    *OGG,
    *BARE,
    *SHAPES,
    *COLORS,
]
SAMPLES += [*SIMILAR, *REMUX, *UNSUPPORTED]
ROTATED = "mp4/rotated.mp4"
# ffmpeg adds chroma planes to monochrome H.264, vidia does not.
MONOCHROME = {"gray.mp4", "aom_gray.mkv"}


# Encoders of codecs that only bound the error of their inverse DCT: `x.blocks` holds block means instead of digests.
INEXACT = {
    "dvvideo",
    "dnxhd",
    "prores_aw",
    "prores_ks",
    "msmpeg4",
    "msmpeg4v2",
    "wmv1",
    "wmv2",
    "mjpeg",
    "mpeg4",
    "h263",
    "h263p",
    "flv1",
    "libxvid",
    "mpeg2video",
    "mpeg1video",
}
# ffmpeg leaves out a picture at the end unless they are unpacked first.
PACKED = "packed.avi"
BLOCK = 8


def run(command: list[str]) -> str:
    result = subprocess.run(command, check=False, capture_output=True, text=True)
    if result.returncode != 0:
        message = f"{' '.join(command)}\n{result.stderr}"
        raise RuntimeError(message)
    return result.stdout


def encode(sample: Sample, target: Path) -> None:
    target.parent.mkdir(parents=True, exist_ok=True)
    quiet = ["ffmpeg", "-hide_banner", "-loglevel", "error", "-y"]
    # the last one of two lists of flags wins
    flags = [option + "+bitexact" for name, option in pairwise(sample.options) if name == "-flags"]
    exact = [*BIT_EXACT, *(["-flags:v", *flags] if flags else [])]
    if sample.path.startswith("remux/"):
        # the titles of chapters would go with everything else
        exact.remove("-map_metadata")
        exact.remove("-1")
    run([*quiet, *sample.source, *sample.options, *exact, str(target)])
    if sample.path == ROTATED:
        plain = target.with_stem("plain")
        target.rename(plain)
        run([*quiet, "-display_rotation", "90", "-i", str(plain), "-c", "copy", *BIT_EXACT, str(target)])
        plain.unlink()
    elif sample.path == WMV2_TOOLS:
        wmv2_tools.add_tools(target)
    elif sample.path == WMV2_SPATIAL:
        wmv2_tools.announce_spatial(target)


def microseconds(ticks: object, base: Fraction) -> str:
    return "-" if ticks is None else str(round(int(str(ticks)) * base * MICROSECONDS))


def packets(target: Path) -> str:
    entries = "packet=stream_index,pts,dts,size,pos,flags:stream=index,time_base"
    # The skipping of samples outside an edit list is a matter of playback, a checker has to see all of them.
    probe = json.loads(run(["ffprobe", "-v", "error", "-show_entries", entries, "-of", "json", str(target)]))
    bases = {stream["index"]: Fraction(stream["time_base"]) for stream in probe["streams"]}
    lines = []
    for packet in probe["packets"]:
        index = packet["stream_index"]
        base = bases[index]
        times = [microseconds(packet.get(name), base) for name in ("pts", "dts")]
        key = "K" if packet["flags"].startswith("K") else "-"
        lines.append("\t".join([str(index), *times, packet["size"], packet.get("pos", "-"), key]))
    return "\n".join(lines) + "\n"


def frames(target: Path) -> str:
    command = [
        "ffmpeg",
        "-v",
        "error",
        "-copyts",
        "-noautorotate",
        "-i",
        str(target),
        "-map",
        "0:v:0",
        "-fps_mode",
        "passthrough",
    ]
    if target.name in MONOCHROME:
        command += ["-vf", "extractplanes=y"]
    output = run([*command, "-f", "framemd5", "-"])
    base = Fraction(1)
    lines = []
    for line in output.splitlines():
        if found := re.match(r"#tb 0: (\S+)", line):
            base = Fraction(found[1])
        elif not line.startswith("#"):
            values = [value.strip() for value in line.split(",")]
            lines.append(f"{microseconds(values[2], base)}\t{values[5]}")
    return "\n".join(lines) + "\n"


def rebuilt_frames(target: Path) -> str:
    """Digests of what the encoder saw, with the times of the frames."""
    times = [line.split("\t")[0] for line in frames(target).splitlines()]
    pictures = REBUILT.read_bytes()
    REBUILT.unlink()
    size = len(pictures) // len(times)
    digests = (hashlib.md5(pictures[index * size :][:size]).hexdigest() for index in range(len(times)))
    return "".join(f"{time}\t{digest}\n" for time, digest in zip(times, digests, strict=True))


def blocks(target: Path) -> bytes:
    probe = ["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height,pix_fmt"]
    stream = json.loads(run([*probe, "-of", "json", str(target)]))["streams"][0]
    width, height = stream["width"], stream["height"]
    pixels = stream["pix_fmt"].replace("yuva", "yuv")
    layout, _, depth = pixels.removeprefix("yuvj").removeprefix("yuv").partition("p")
    # samples of more than 8 bits lose the others in the means
    extra_bits = int(depth.removesuffix("le") or 8) - 8
    steps = {"444": 1, "411": 4}.get(layout, 2)
    chroma = ((width + steps - 1) // steps, (height + 1) // 2 if layout == "420" else height)
    # Several threads of ffmpeg lose the vectors of fields that bidirectional pictures refer to.
    command = ["ffmpeg", "-v", "error", "-threads", "1", "-noautorotate"]
    source = target
    if target.name == PACKED:
        source = target.with_stem("unpacked")
        run([*command, "-i", str(target), "-c", "copy", "-bsf:v", "mpeg4_unpack_bframes", str(source)])
    command += ["-i", str(source), "-map", "0:v:0", "-fps_mode", "passthrough"]
    raw = subprocess.run([*command, "-pix_fmt", pixels, "-f", "rawvideo", "-"], check=True, capture_output=True).stdout
    values = memoryview(raw).cast("H") if extra_bits else memoryview(raw)
    if source != target:
        source.unlink()
    output = bytearray(struct.pack("<4H", width, height, *chroma))
    position = 0
    while position < len(values):
        for plane_width, plane_height in ((width, height), chroma, chroma):
            plane = values[position : position + plane_width * plane_height]
            position += len(plane)
            for y in range(0, plane_height, BLOCK):
                rows = [plane[row * plane_width :][:plane_width] for row in range(y, min(y + BLOCK, plane_height))]
                for x in range(0, plane_width, BLOCK):
                    samples = [sample for row in rows for sample in row[x : x + BLOCK]]
                    output.append((sum(samples) + len(samples) // 2) // len(samples) >> extra_bits)
    return bytes(output)


def make(sample: Sample) -> str:
    target = CORPUS / sample.path
    encode(sample, target)
    if not sample.path.startswith(WITHOUT_RESULTS):
        target.with_name(target.name + ".packets").write_text(packets(target))
        if INEXACT.intersection(sample.options):
            target.with_name(target.name + ".blocks").write_bytes(blocks(target))
        else:
            is_rebuilt = any(str(REBUILT) in option for option in sample.options)
            text_of_frames = rebuilt_frames(target) if is_rebuilt else frames(target)
            target.with_name(target.name + ".frames").write_text(text_of_frames)
    return f"{sample.path}: {target.stat().st_size} bytes"


def main() -> None:
    filters = sys.argv[1:]
    chosen = [sample for sample in SAMPLES if not filters or any(part in sample.path for part in filters)]
    with ThreadPoolExecutor() as pool:
        for line in pool.map(make, chosen):
            print(line)


if __name__ == "__main__":
    main()
