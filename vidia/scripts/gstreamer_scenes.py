"""Films of GStreamer that use what `gstreamer_files.py` leaves out: settings of the muxers, recordings in pieces, changes in the middle,
subtitles, covers, colours and turned pictures.

Usage: python3 scripts/gstreamer_scenes.py <directory> [--only REGEX] [--jobs N]

Needs the same programs as `gstreamer_files.py`; `scripts/compare_files.py` compares what vidia and audia read there with ffmpeg.
"""

import argparse
import re
import subprocess
from pathlib import Path

from gstreamer_files import Job, write_all

SOUND = "audiotestsrc num-buffers=120 samplesperbuffer=960 wave=pink-noise volume=0.3 ! audio/x-raw,rate=48000,channels=2 ! audioconvert"
AAC = f"{SOUND} ! avenc_aac ! aacparse"
OPUS = f"{SOUND} ! opusenc ! opusparse"
MP2 = f"{SOUND} ! avenc_mp2 ! mpegaudioparse"
X264 = "x264enc speed-preset=ultrafast key-int-max=25 ! h264parse"
X264B = "x264enc speed-preset=medium key-int-max=25 bframes=3 b-pyramid=true ! h264parse"
VP8 = "vp8enc deadline=1 keyframe-max-dist=25"
VP9 = "vp9enc deadline=1 cpu-used=8 keyframe-max-dist=25 ! vp9parse"
QUEUE = "queue max-size-time=0 max-size-bytes=0 max-size-buffers=0"


def source(size: str = "320x240", caps: str = "", pictures: int = 60, pattern: str = "ball") -> str:
    width, height = size.split("x")
    raw = f"video/x-raw,width={width},height={height},framerate=25/1{caps}"
    return f"videotestsrc num-buffers={pictures} pattern={pattern} ! {raw} ! videoconvert"


def film(muxer: str, *streams: str) -> str:
    chains = " ".join(f"{stream} ! {QUEUE} ! mux." for stream in streams)
    return f"{muxer} name=mux ! filesink location={{out}} {chains}"


def two_sizes(encoder: str) -> str:
    """A camera whose picture changes its size on the way."""
    first = f"{source()} ! {encoder} ! c."
    second = f"{source('176x144')} ! {encoder} ! c."
    return f"{first} {second} concat name=c"


def settings_of_muxers() -> dict[str, str]:
    mp4 = {
        "timescale": "mp4mux trak-timescale=90000 movie-timescale=90000",
        "old_timescale": "mp4mux trak-timescale=25",
        "dts_method_reorder": "mp4mux dts-method=reorder",
        "dts_method_asc": "mp4mux dts-method=asc",
        "small_chunks": "mp4mux interleave-time=1000000 interleave-bytes=1000",
        "dash": "mp4mux streamable=true fragment-duration=500 presentation-time=true",
        "dash_mode": "mp4mux fragment-mode=dash-or-mss fragment-duration=1000",
        "tiny_fragments": "mp4mux fragment-duration=1",
        "chunks": "isofmp4mux fragment-duration=1000000000 chunk-duration=200000000",
        "rewritten": "isofmp4mux fragment-duration=1000000000 header-update-mode=rewrite",
        "updated": "isofmp4mux fragment-duration=1000000000 header-update-mode=update write-mehd=true",
        "from_zero": "isofmp4mux fragment-duration=1000000000 offset-to-zero=true",
        "iso_interleave": "isomp4mux interleave-time=100000000",
    }
    matroska = {
        "version_1": "matroskamux version=1",
        "fine_times": "matroskamux timecodescale=100000",
        "from_zero": "matroskamux offset-to-zero=true",
        "small_clusters": "matroskamux max-cluster-duration=100000000 min-cluster-duration=0",
        "large_clusters": "matroskamux min-cluster-duration=30000000000 max-cluster-duration=30000000000",
        "all_keys": "matroskamux min-index-interval=0",
        "rare_keys": "matroskamux min-index-interval=2000000000",
        "late_clusters": "matroskamux cluster-timestamp-offset=5000000000",
    }
    ts = {
        "slow_tables": "mpegtsmux pat-interval=90000 pmt-interval=90000 si-interval=90000",
        "constant": "mpegtsmux bitrate=3000000 pcr-interval=1800",
        "alignment_1": "mpegtsmux alignment=1",
        "atsc": "atscmux",
    }
    found = {f"mp4-{name}.mp4": film(muxer, f"{source()} ! {X264B}", AAC) for name, muxer in mp4.items()}
    found |= {f"mkv-{name}.mkv": film(muxer, f"{source()} ! {VP8}", OPUS) for name, muxer in matroska.items()}
    found |= {f"mkv-{name}b.mkv": film(muxer, f"{source()} ! {X264B}", AAC) for name, muxer in matroska.items()}
    for name, muxer in ts.items():
        sound = f"{SOUND} ! avenc_ac3 ! ac3parse" if name == "atsc" else AAC
        found[f"ts-{name}.ts"] = film(muxer, f"{source()} ! {X264B}", sound)
    return found


def recordings_in_pieces() -> dict[str, str]:
    """`{part}` becomes a path with the number of the piece."""
    found = {}
    for name, muxer, extension in (
        ("mp4", "mp4mux", "mp4"),
        ("mkv", "matroskamux", "mkv"),
        ("ts", "mpegtsmux", "ts"),
        ("mov", "qtmux", "mov"),
    ):
        split = f"splitmuxsink name=mux muxer-factory={muxer} max-size-time=1000000000 location={{part}}"
        found[f"pieces_{name}.{extension}"] = (
            f"{split} {source()} ! {X264B} ! {QUEUE} ! mux.video {AAC} ! {QUEUE} ! mux.audio_0"
        )
        found[f"pieces_async_{name}.{extension}"] = (
            f"{split} async-finalize=true {source()} ! {X264} ! {QUEUE} ! mux.video {AAC} ! {QUEUE} ! mux.audio_0"
        )
    found["pieces_hls.ts"] = (
        "hlssink2 name=mux target-duration=1 max-files=0 playlist-location={part}.m3u8 location={part}"
        f" {source()} ! {X264B} ! {QUEUE} ! mux.video {AAC} ! {QUEUE} ! mux.audio"
    )
    return found


def looks_of_pictures() -> dict[str, str]:
    def tagged(tags: str) -> str:
        return f"{source()} ! taginject tags={tags}"

    muxers = {
        "mp4": "mp4mux",
        "mov": "qtmux",
        "mkv": "matroskamux",
        "avi": "avimux",
        "flv": "flvmux",
        "ts": "mpegtsmux",
    }
    muxers["fmp4.mp4"] = "isofmp4mux"
    muxers["iso.mp4"] = "isomp4mux"
    found = {}
    for kind, muxer in muxers.items():
        name, _, extension = kind.rpartition(".")
        stem = name or extension
        for turn in ("rotate-90", "rotate-180", "rotate-270", "flip-rotate-0", "flip-rotate-90"):
            line = f"{tagged(f'image-orientation={turn}')} ! {X264}"
            found[f"{stem}-{turn}.{extension}"] = film(muxer, line)
        wide = f"{source(caps=',pixel-aspect-ratio=16/11')} ! {X264}"
        found[f"{stem}-wide_samples.{extension}"] = film(muxer, wide)
        for colours in ("bt709", "bt2020-10", "1:4:7:1", "2:3:5:1"):
            line = f"{source(caps=f',colorimetry={colours}')} ! {X264}"
            found[f"{stem}-colours_{colours.replace(':', '')}.{extension}"] = film(muxer, line)
    for name, muxer in (("mkv", "matroskamux"), ("webm", "webmmux")):
        wide = f"{source(caps=',pixel-aspect-ratio=16/11,colorimetry=bt709')} ! {VP9}"
        found[f"{name}-vp9_wide_samples.{name}"] = film(muxer, wide)
        turned = f"{tagged('image-orientation=rotate-90')} ! {VP9}"
        found[f"{name}-vp9_rotate-90.{name}"] = film(muxer, turned)
    return found


def changes_in_the_middle() -> dict[str, str]:
    encoders = {"h264": X264, "h264b": X264B, "vp8": VP8, "vp9": VP9, "mpeg2": "avenc_mpeg2video ! mpegvideoparse"}
    found = {}
    for name, muxer, extension, codecs in (
        ("mkv", "matroskamux", "mkv", "h264 h264b vp8 vp9"),
        ("webm", "webmmux", "webm", "vp8 vp9"),
        ("fmp4", "isofmp4mux", "mp4", "h264 vp9"),
        ("iso", "isomp4mux", "mp4", "h264 vp9"),
        ("ts", "mpegtsmux", "ts", "h264 h264b mpeg2"),
        ("ps", "mpegpsmux", "mpg", "h264 mpeg2"),
        ("flv", "flvmux", "flv", "h264"),
        ("ogg", "oggmux", "ogg", "vp8"),
    ):
        for codec in codecs.split():
            found[f"{name}-two_sizes_{codec}.{extension}"] = film(muxer, two_sizes(encoders[codec]))
            same = f"{source()} ! {encoders[codec]} ! c. {source(pattern='snow', pictures=30)} ! {encoders[codec]} ! c. concat name=c"
            found[f"{name}-two_films_{codec}.{extension}"] = film(muxer, same)
        sound = f"{AAC} ! c. {SOUND.replace('channels=2', 'channels=1')} ! avenc_aac ! aacparse ! c. concat name=c"
        if name in {"ts", "fmp4"}:
            found[f"{name}-two_channel_counts.{extension}"] = film(muxer, sound)
    return found


def texts_and_covers(directory: Path) -> dict[str, str]:
    directory = directory / "streams"
    directory.mkdir(parents=True, exist_ok=True)
    subtitles = directory / "text.srt"
    lines = ("Zażółć", "<i>slanted</i>", "two\nlines")
    texts = [
        f"{number + 1}\n00:00:0{number},{100 * number + 100:03} --> 00:00:0{number},{100 * number + 700:03}\n{text}\n"
        for number, text in enumerate(lines)
    ]
    subtitles.write_text("\n".join(texts), encoding="utf-8")
    cover, song = directory / "cover.png", directory / "cover.flac"
    if not song.exists():
        start = ["ffmpeg", "-nostdin", "-y", "-v", "error", "-f", "lavfi", "-i"]
        subprocess.run([*start, "testsrc2=s=64x64", "-frames:v", "1", str(cover)], check=True)
        names = ["-metadata", "title=Zażółć", "-metadata", "artist=Ł", "-metadata", "date=2001-02-03"]
        rest = ["-i", str(cover), "-t", "3", "-map", "0", "-map", "1", "-disposition:v", "attached_pic", *names]
        subprocess.run([*start, "sine=440:r=48000", *rest, str(song)], check=True)
    text = f"filesrc location={subtitles} ! subparse"
    found = {}
    for name, muxer, extension in (
        ("mkv", "matroskamux", "mkv"),
        ("mp4", "mp4mux", "mp4"),
        ("mov", "qtmux", "mov"),
        ("mp4_frag", "mp4mux fragment-duration=500", "mp4"),
    ):
        line = film(muxer, f"{source()} ! {X264}", AAC, text)
        found[f"{name}-subtitles.{extension}"] = line
        found[f"{name}-two_films.{extension}"] = film(
            muxer, f"{source()} ! {X264}", f"{source(pattern='snow')} ! {X264}"
        )
    found["ts-two_films.ts"] = film("mpegtsmux", f"{source()} ! {X264}", AAC, f"{source(pattern='snow')} ! {X264}", MP2)
    decoded = f"filesrc location={song} ! flacparse ! flacdec ! audioconvert"
    encoders = {
        "mp4": ("mp4mux", "avenc_aac ! aacparse"),
        "mov": ("qtmux", "avenc_aac ! aacparse"),
        "mkv": ("matroskamux", "opusenc ! opusparse"),
        "mka": ("matroskamux", "flacenc ! flacparse"),
        "webm": ("webmmux", "opusenc ! opusparse"),
        "flv": ("flvmux", "audioresample ! audio/x-raw,rate=44100 ! avenc_aac ! aacparse"),
        "ogg": ("oggmux", "vorbisenc"),
        "opus": ("oggmux", "opusenc"),
        "oga": ("oggmux", "flacenc ! flacparse"),
        "mp3": ("id3mux v2-version=4", "lamemp3enc ! mpegaudioparse"),
        "flac": ("identity", "flacenc"),
        "wav": ("wavenc", "identity"),
        "aiff": ("aiffmux", "audio/x-raw,format=S16BE"),
        "asf": ("asfmux", "avenc_wmav2"),
        "avi": ("avimux", "lamemp3enc ! mpegaudioparse"),
    }
    for extension, (muxer, encoder) in encoders.items():
        if extension in {"mp3", "flac", "wav", "aiff"}:
            found[f"cover.{extension}"] = f"{decoded} ! {encoder} ! {muxer} ! filesink location={{out}}"
        else:
            found[f"cover.{extension}"] = film(muxer, f"{decoded} ! {encoder}")
    found["cover_old.mp3"] = found["cover.mp3"].replace("v2-version=4", "write-v1=true v2-version=3")
    return found


def sounds() -> dict[str, str]:
    found = {}
    for size in ("2.5", "5", "10", "40", "60"):
        encoder = f"opusenc frame-size={size}"
        for extension, muxer in (("ogg", "oggmux"), ("mka", "matroskamux"), ("mp4", "mp4mux"), ("ts", "mpegtsmux")):
            found[f"opus_{size.replace('.', '_')}.{extension}"] = film(muxer, f"{SOUND} ! {encoder}")
    silent = SOUND.replace("wave=pink-noise", "wave=silence")
    for extension, muxer in (("ogg", "oggmux"), ("mka", "matroskamux"), ("mp4", "mp4mux")):
        found[f"opus_dtx.{extension}"] = film(muxer, f"{silent} ! opusenc dtx=true")
    aac = f"{SOUND} ! avenc_aac ! aacparse"
    found["bare_adts.aac"] = f"{aac} ! audio/mpeg,stream-format=adts ! filesink location={{out}}"
    found["bare_vbr.mp3"] = f"{SOUND} ! lamemp3enc target=quality quality=4 ! filesink location={{out}}"
    found["bare_cbr.mp3"] = f"{SOUND} ! lamemp3enc target=bitrate cbr=true bitrate=128 ! filesink location={{out}}"
    found["seekable.flac"] = f"{SOUND} ! flacenc seekpoints=-1 padding=100 ! filesink location={{out}}"
    found["surround.flac"] = f"{SOUND.replace('channels=2', 'channels=6')} ! flacenc ! filesink location={{out}}"
    for bits in ("S16LE", "S24LE", "F32LE"):
        raw = f"{SOUND.replace('channels=2', 'channels=6')} ! audio/x-raw,format={bits}"
        found[f"surround_{bits.lower()}.wav"] = f"{raw} ! wavenc ! filesink location={{out}}"
    return found


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--only", default="")
    parser.add_argument("--jobs", type=int, default=6)
    arguments = parser.parse_args()
    directory = arguments.directory.absolute()
    directory.mkdir(parents=True, exist_ok=True)
    pipelines = settings_of_muxers() | recordings_in_pieces() | looks_of_pictures() | changes_in_the_middle()
    pipelines |= texts_and_covers(directory) | sounds()
    jobs = []
    for name, line in pipelines.items():
        target = directory / name
        part = target.with_name(f"{target.stem}_%02d{target.suffix}")
        first = target.with_name(f"{target.stem}_00{target.suffix}") if "{part}" in line else target
        if re.search(arguments.only, name):
            jobs.append(Job(name, line.format(out=target, part=part), first))
    write_all(jobs, arguments.jobs)


if __name__ == "__main__":
    main()
