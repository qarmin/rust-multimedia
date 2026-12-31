# Comparisons

How well damage is noticed next to `ffmpeg -v error` is measured in [results/DETECTION.md](results/DETECTION.md).

### FFmpeg 8.0.1 (`ffmpeg`, `ffprobe`)

| | vidia | FFmpeg |
|---|---|---|
| what it is | Rust library and program, MIT with permissive parts | C libraries and programs, LGPL or GPL |
| containers read | MP4/MOV, Matroska/WebM, AVI, MPEG-TS, MPEG-PS, FLV, Ogg, IVF, ASF/WMV, MXF, bare streams | nearly everything that exists |
| video codecs | H.264, HEVC, AV1, VP9, VP8, MPEG-4 Part 2, H.263, MPEG-2, MPEG-1, Microsoft MPEG-4 v1 to v3, WMV1 and WMV2 (without X8 intra pictures), VC-1 and WMV3, Theora, VP3.1, FFV1, ProRes, DNxHD and DNxHR, DV, Motion JPEG | nearly everything that exists |
| sound | partial: packets are found and copied, those of AAC, AC-3 and FLAC checked, those of MP3 and MP2 in part, nothing is decoded | yes |
| encoders | partial: H.264 High or Baseline and HEVC with B pictures, AV1, VP9, VP8, MPEG-4 Part 2, MPEG-2, Motion JPEG and FFV1, 4:2:0 (Motion JPEG and FFV1 also 4:2:2 and 4:4:4) with 8 bits (HEVC, AV1 and VP9 also 10, FFV1 also 9 to 16, RGB and transparency), into MP4, Matroska, AVI and IVF; sizes in `results/ENCODING.md` | yes, many |
| decoding by the graphics card | partial: H.264, HEVC, VP9 and AV1, 4:2:0 of 8 and 10 bits, without film grain, through VA-API on Linux, NVDEC on Linux and Windows (without AV1), Direct3D 11 on Windows (H.264 of 8 bits only), and for H.264 and HEVC VideoToolbox on macOS, tried only on Intel with VA-API and Direct3D 11, with software in its place where the driver refuses; feature `hardware` | yes, many interfaces |
| encoding by the graphics card | partial: H.264 and AV1 of 8 bits, HEVC of 8 and 10 bits, only predicted from the picture before, through VA-API on Linux, NVENC on Linux and Windows and, without AV1, Media Foundation on Windows and VideoToolbox on macOS, tried only on Intel with VA-API and Media Foundation (H.264 and HEVC), with software in its place where the driver refuses; feature `encode-hardware` | yes, many interfaces |
| playback, filters, protocols | no | yes |
| verdict about a file | yes: intact, damaged or unsupported, with an exit code | partial: messages in a log, many kinds of damage are concealed in silence |
| place of the damage | byte in the file and time | partial: only some messages have either |
| repair that keeps damaged pictures or leaves them out | yes, without encoding again | partial: `-c copy` writes damaged packets too |
| MP4 without its index (`moov`) | partial: H.264, HEVC, ProRes, DNxHD and Motion JPEG, with sound in AAC, AC-3, MPEG audio, AMR or without compression | no |
| MP4 whose index does not fit the data | yes, for bytes that were added or lost | no |
| encoding a file again (`encode`) | partial: MP4 and Matroska keep their sound, subtitles, chapters, times, rotation and shape; cut, crop (black bars found by itself), scale, take out noise, make interlaced pictures progressive (one for each frame or for each field), fewer pictures a second, stop when it gets no smaller, decode the new file before it replaces the old one (`--verify`); files of other containers become one of these with their sound (AAC, MPEG layers, AC-3, Opus, FLAC, ALAC, uncompressed; DTS, Vorbis and WMA only in Matroska), and between MP4 and Matroska also with the words of subtitles that are text (styles are lost), chapters, title, common tags (artist, date, comment and the like), names and languages of the tracks; captions of television and HDR10+ go along into H.264, HEVC and AV1; 8 bits, HEVC and AV1 also 10, no other filters | yes |
| PSNR and SSIM of two videos (`compare`) | yes, also by time where pictures are missing, and of different sizes (`--scale`) | yes, as filters, VMAF with an extra library |
| cutting, splitting and joining without encoding again (`trim`, `split`, `join`) | yes: parts to keep or to remove, at key pictures, in MP4 at any picture, H.264 and HEVC at any picture with only those around the cut encoded again (`--start encode`), times start at zero, chapters move along, leading pictures of open groups are left out; `trim` and `split` also from every container into MP4 and Matroska with the sound | partial: `-ss -to -c copy` for one part, several need the concat demuxer or a file for each; also into other containers; nothing that encodes only at the cuts |
| closed captions of television as subtitles (`captions`) | partial: CEA-608 to SRT, VTT or a track of the new file, without colours and places | partial: CEA-608 |
| tracks of subtitles as a file (`subtitles`) | partial: words of tracks of text in MP4 and Matroska as SRT or VTT, without styles | yes |
| cropping without encoding again (`trim --crop`) | H.264 and HEVC in MP4 and Matroska, black or still borders found by itself; everything else of the file stays | partial: bit stream filters for H.264 and HEVC, in the samples of the codec and without a look at the borders |
| many pictures of one video | one pass, groups side by side, 100 at exact times (`docs/results/PICTURES.md`) | one command and one start of the program for each, or a pass over the whole video |
| hostile files | limits for sizes, panics are caught, cancelling at any time within about 0.1 s (`examples/stop.rs`) | partial: limits by options |
| speed | on one core as fast for ProRes, DNxHD, FFV1 and Motion JPEG, 1.1 to 3 times slower for the others (1920x1080, AV1 is the slowest); `check` decodes segments on all cores, `--threads` and the player use several for one picture or for pictures side by side with most codecs | assembler for all common codecs, many threads |

### similario_core 0.2.1 (similar videos in czkawka 12)

| | vidia `similar` | similario_core |
|---|---|---|
| external programs | none | `ffmpeg` and `ffprobe` |
| signature | 1000 signs of a 3D transform for each of 5 windows, with a mask of those that mean something | 1000 signs of a 3D transform for each window |
| other size, codec, bit rate | yes | yes |
| black bars | yes | yes |
| quicker search | `--quick`: 3 windows of 1.5 s for less than half of the work | fewer windows by an option |
| clips cut out of a longer video | yes (`clips`) | yes |
| mirrored copies | yes (`mirrored`) | no |
| sound compared | no | yes |
| cache on disk | no; signatures implement serde for the application to store | yes |
| codecs | those listed above, the rest is reported as unsupported | those of the installed `ffmpeg` |

### Rust crates for a single part

| crate | what it does | in vidia |
|---|---|---|
| `rust_h264` 0.6.1 | H.264 decoder without containers | own decoder with stricter checks for damage |
| `re_mp4` 0.6.0 | reads MP4 | own demuxer, which goes on after damage and knows fragments and edit lists |
| `matroska-demuxer` 0.8.3 | reads Matroska | own demuxer, which goes on after damage and compares checksums |
