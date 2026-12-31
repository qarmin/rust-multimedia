# vidia

Pure-Rust video library in one crate: it reads containers (MP4, MKV, AVI, ...), decodes the video codecs inside them, says whether a file is intact, repairs damaged files, cuts videos without encoding them again and finds similar videos. No C or C++ code and no `ffmpeg` at run time. Every container and codec sits behind its own cargo feature. It is the video counterpart of [imagia](https://github.com/qarmin/rust-multimedia/tree/main/imagia).

The project is at an early stage: [`docs/TODO.md`](docs/TODO.md) lists what is missing, [`docs/COMPARISONS.md`](docs/COMPARISONS.md) compares it with FFmpeg.

## Formats

Every line is a cargo feature. All of them are on by default, `containers` and `codecs` are the groups.

| container | files | check | repair |
|---|---|---|---|
| `mp4` | MP4, MOV, M4V, 3GP, also fragmented | yes | yes, also without an index (H.264 and HEVC with their sound) |
| `mkv` | Matroska, WebM | yes, with checksums | yes |
| `avi` | AVI, OpenDML | yes | yes |
| `flv` | FLV with Enhanced RTMP | yes | yes |
| `mpegts` | TS, M2TS, MTS | yes | yes |
| `mpegps` | MPG, VOB | yes | yes |
| `ogg` | OGV, OGM, chained files | yes, with checksums | yes, when the first pages are whole |
| `ivf` | IVF | yes | yes |
| `asf` | ASF, WMV, WMA | yes | yes |
| `mxf` | MXF with one clip in it, frame or clip wrapped | yes | no |
| with the codec | bare streams of H.264, HEVC, MPEG-1, MPEG-2, MPEG-4, VC-1, AV1 (both layouts of OBUs) and DV, RCV files of the tools for WMV3 | yes | yes |

| codec | decodes | implementation |
|---|---|---|
| `h264` | 8 to 14 bit, 4:0:0 to 4:4:4, interlaced, lossless, slice groups | own, from the specification |
| `hevc` | 8 to 16 bit, 4:0:0, 4:2:0, 4:2:2 and 4:4:4, with the extensions for screen content | own, from the specification |
| `av1` | all profiles | vendored `rav1d`, patched |
| `vp9` | all profiles | own, from the specification |
| `vp8` | everything | own |
| `mpeg4` | DivX, Xvid: Simple and Advanced Simple profiles | own |
| `h263` | H.263 with the more usual optional modes (long vectors, overlapped motion compensation, intra prediction, deblocking, slices, alternative codes, modified quantization), Sorenson H.263 (Flash) | own |
| `msmpeg4` | the MPEG-4 of Microsoft: `MPG4`, `MP42`, `MP43` (`DivX 3`), `WMV1` and `WMV2` (Windows Media Video 7 and 8, the latter without X8 intra pictures) | own |
| `mpeg2` | MPEG-1 and MPEG-2, main and 4:2:2 profiles, interlaced | own |
| `vc1` | VC-1 and WMV3 (Windows Media Video 9): Simple, Main and Advanced profiles, interlaced | own, from the specification |
| `theora` | everything, and VP3.1 (`VP31`) | own, from the specification |
| `ffv1` | versions 0, 1 and 3, 8 to 16 bit, YUV (also 4:1:1 and 4:1:0), RGB and monochrome; checksums of the slices | own, from RFC 9043 |
| `prores` | ProRes 422 and 4444, interlaced, with transparency | own, from SMPTE RDD 36 |
| `dnxhd` | DNxHD and DNxHR (VC-3), 8 to 12 bit, 4:2:0 to 4:4:4 and RGB, interlaced; checksums of the frames, transparency neither shown nor checked | own, from SMPTE ST 2019-1 |
| `dv` | DV of camcorders, DVCAM, DVCPRO, DVCPRO50 and DVCPRO HD | own, from SMPTE ST 314 and ST 370 |
| `mjpeg` | 4:2:0, 4:2:2 and 4:4:4 | `imagia` |
| `sound` | nothing, but `check` and `repair` find damaged packets of AAC, AC-3, E-AC-3 and FLAC, and in part those of MP3 and MP2 | own |

| encoder | writes | implementation |
|---|---|---|
| `encode-h264` | High profile with CABAC (Baseline with CAVLC on request), 8 bit 4:2:0, I, P and B pictures with partitions down to 8x8 and quarter pixel motion, levels chosen by rate and distortion, look ahead, weighted prediction of fades, key pictures at scene cuts, deblocking | own |
| `encode-hevc` | profiles Main and Main 10, CABAC with rate distortion optimisation, 8 or 10 bit 4:2:0, I, P and B pictures, deblocking and SAO | own, `src/encoders/hevc` |
| `encode-av1` | 8 or 10 bit 4:2:0, key and predicted frames, deblocking and CDEF | own, `src/encoders/av1` |
| `encode-mpeg4` | MPEG-4 Part 2 Simple Profile (the DivX and Xvid kind), I and P pictures, one half pixel vector per macroblock | own, `src/encoders/mpeg4` |
| `encode-mpeg2` | MPEG-2 Main Profile, progressive frames, I and P pictures, half pixel motion | own, `src/encoders/mpeg2` |
| `encode-ffv1` | lossless FFV1 version 3 with the range coder, slices and checksums, 8, 9, 10, 12, 14 or 16 bit, 4:2:0, 4:2:2, 4:4:4 or RGB, also with transparency | own, `src/encoders/ffv1` |
| `encode-vp9` | profile 0, 8 bit 4:2:0, key and predicted frames (one reference, vectors of eighths of a sample), loop filter, partitions chosen by rate distortion cost; frames do not depend on the probabilities of earlier frames | own, `src/encoders/vp9` |
| `encode-vp8` | intra macroblocks with all modes, in predicted frames also one, two or four vectors of quarter samples per macroblock into the last or a golden frame, levels, modes and strength of the loop filter chosen by rate and distortion | own, `src/encoders/vp8` |
| `encode-mjpeg` | baseline JPEG pictures, 8 bit 4:2:0, 4:2:2 and 4:4:4 | own |
| `mux-mp4`, `mux-avi`, `mux-mkv`, `mux-ivf` | one video track into a seekable output, indexes at the end | own |

`encode` is the group of all of them. The feature `transcode` encodes the video of an MP4 or Matroska file again and copies everything else into the new one: `vidia encode in.mp4 -o out.mp4 --codec hevc --quality 60`; `--bitrate 2000` aims at a bit rate (kbit/s) instead. Files of other containers become an MP4 or Matroska file with their sound copied (`vidia encode old.avi -o new.mkv`). `vidia encode in.mp4 -o /dev/stdout --fragmented` writes an MP4 of the video alone that can be watched while it is made. The feature `smart-cut` cuts H.264 and HEVC at any picture and encodes only those around the cuts (`trim --start encode`). The smaller feature `convert` does that without encoding: `vidia trim recording.ts -o recording.mp4`.

The feature `hardware`, off by default, decodes H.264, HEVC, VP9 and AV1 with the graphics card (VA-API on Linux; NVDEC on Linux and Windows, without AV1; Direct3D 11 on Windows for cards of any vendor; VideoToolbox on macOS, H.264 and HEVC only) for programs that ask for it, with software in its place where the driver refuses: `vidia decode --hardware`, `vidia hardware` lists the devices, `--only-hardware` makes a refusal an error. The feature `encode-hardware` does the same for encoding H.264, HEVC and AV1 with VA-API, NVENC and, for H.264 and HEVC, Media Foundation on Windows and VideoToolbox on macOS: `vidia encode --hardware`. Neither was tried on a device yet.

The tools are the features `check`, `repair`, `edit`, `convert`, `transcode`, `similar` and `quality` (PSNR and SSIM next to the original); `serde` stores the signatures of `similar`, `mmap` opens files by path.

## Quick start

In a clone of the repository, inside `vidia/`:

```sh
just play video.mp4                                # watch it, without sound
just run probe video.mp4
just runr check video.mp4                          # intact, damaged (where and how) or unsupported
just runr repair video.mp4                         # writes video.repaired.mp4
just runr similar directory/                       # groups of videos that show the same
just runr pictures video.mp4 -o frames -n 100 --within 320x  # 100 pictures in one go, or --at, --keys, --sheet 5x4
just runr trim video.mp4 -o scene.mp4 --keep 1:20-2:05  # cut without encoding again, also --remove, --start exact, --no-sound
just runr trim film.mkv -o scene.mkv --keep 1:20.4-2:05 --start encode  # H.264 and HEVC at any picture: only those up to the next key picture are encoded
just runr trim recording.ts -o recording.mp4  # only another container, the same packets
just runr captions recording.ts -o recording.srt  # closed captions of television as subtitles
just runr trim recording.ts -o recording.mkv --captions  # the same as a track of the new file, --subtitles file.srt for others
just runr subtitles film.mkv -o film.srt  # the words of a track of subtitles
just runr split video.mp4 -o part.mp4 --at 10:00,20:00  # part.1.mp4, part.2.mp4, part.3.mp4
just runr join part.1.mp4 part.2.mp4 -o whole.mp4 # the opposite, for files with the same tracks
just run decode video.mp4                          # digest of every frame
just run decode video.mp4 --png frame.png --at 12  # one frame as a picture
just runr encode video.mp4 -o small.mp4 --codec hevc --only-smaller  # encode again, sound and all else is copied
just runr encode video.mp4 -o small.mp4 --within 1280x720 --max-frame-rate 30 --crop black --keep 1:20-2:05
just runr encode dvd.mpg -o film.mkv --deinterlace  # progressive pictures of an interlaced video
just runr compare video.mp4 small.mp4              # PSNR and SSIM of all pictures and of the worst one, --scale for another size
```

```rust
use vidia::{MappedFile, check::{CheckOptions, Verdict, check}};

let file = MappedFile::open("video.mp4")?;
let report = check(&file, &CheckOptions::default())?;
if report.verdict == Verdict::Damaged {
    for problem in &report.problems {
        println!("{:?} {:?} {}", problem.offset, problem.time, problem.message);
    }
}
```

On generated samples with seeded damage, `check` notices far more than `ffmpeg -v error`: see [`docs/results/DETECTION.md`](docs/results/DETECTION.md). What `repair` brings back is measured in [`docs/results/RECOVERY.md`](docs/results/RECOVERY.md) and, for whole files with sound, in [`docs/results/DAMAGE.md`](docs/results/DAMAGE.md).

More programs are in [`examples/`](examples).

## Development

`just` lists the recipes: `just play VIDEO` and `just play-samples hevc` show what the decoders make of a file, `just compare VIDEO` compares every frame with ffmpeg, then `just test`, `just lint`, `just fix`, `just fuzz check`.

## Documentation

- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) modules and data flow
- [`docs/BEST_PRACTICES.md`](docs/BEST_PRACTICES.md) how to use the library so that it does little work
- [`docs/DECISIONS.md`](docs/DECISIONS.md) design decisions and open questions
- [`docs/COMPARISONS.md`](docs/COMPARISONS.md) next to FFmpeg and other crates
- [`docs/TODO.md`](docs/TODO.md) what is missing

## License

Own code is MIT (`LICENSE_MIT_CODE`). Vendored code keeps its own permissive licence, listed in `LICENSE_THIRD_PARTY`.
