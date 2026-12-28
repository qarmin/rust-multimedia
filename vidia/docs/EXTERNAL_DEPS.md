# External dependencies

Problems in external projects and their workarounds. Current state only. Nothing is reported upstream without the maintainer.

## zelazo (git `master`, 57baab3e)

- `Cursor` has no hidden variant, so the pointer of the player stays over the picture in full screen. No workaround. Status: to report.

## Muxers of GStreamer 1.26.11 and 1.28.10 (their files have to be read)

What concerns only sound or tags is in `audia/docs/EXTERNAL_DEPS.md`. `scripts/gstreamer_files.py` makes the files and `scripts/compare_files.py` compares them with ffmpeg.

- Every muxer: a recording whose program ends without the event for the end of the stream keeps what was written into the header at the start. `matroskamux` and `webmmux` then leave the length of the first moment and no index (`Cues`), `avimux` no index and no sizes, `mp4mux` no description at all unless it was told to reserve space for one, `flvmux` a length of 0. Files that were never finished are reported and repaired. Status: pitfall, not a bug.
- `matroskamux streamable=true`, `webmmux streamable=true`: no length and no index even when the recording ends properly, so these files are reported as never finished as well. Status: pitfall, not a bug.
- `mp4mux fragment-duration=...` with AC-3 or E-AC-3: the description of the sound (`dac3`, `dec3`) is known only after the first fragment was reserved, and the longer `moov` is written over the first bytes of this fragment. Other programs lose the whole first fragment without a word. Example: `audiotestsrc ! avenc_ac3 ! ac3parse ! mp4mux fragment-duration=500 ! filesink`. Workaround: `below_movie` in `src/containers/mp4/fragments.rs`, the file is damaged and can be repaired. Status: to report.
- `mp4mux fragment-duration=...`: the last fragment of an interrupted recording may have runs (`trun`) whose samples have no size, neither there nor as a default; it is that of the first sample of the fragment. ffmpeg refuses the whole file. Workaround: `FragmentDefaults::complete` in `src/containers/mp4/fragments.rs`, the file is damaged and can be repaired. Status: to report.
- `mp4mux`, `qtmux`: the edit list of a video with B-frames and pictures at uneven times is as long as all of its samples, although the first picture is shown later, so players that take it at its word leave out the last pictures. Workaround: `last_as_long` in `src/containers/mp4/edits.rs`, only `trim` and `remux` need it. Status: to report.
- `isomp4mux`, `isofmp4mux`, `cmafmux`: the edit list may leave out all of the sound, see `audia/docs/EXTERNAL_DEPS.md`. Workaround: `hide_all_until` and `join_tiny_ends` in `src/containers/mp4/edits.rs`. Status: to report.
- `avenc_mpeg2video` and `avenc_mpeg4` with `max-bframes`: the packets get their times in the order of coding, so in every container the pictures that are shown later have earlier times. ffmpeg shows them as they are, vidia puts the times in the order of the pictures. Status: to report.
- `flvmux`, `eflvmux`: with PCM, A-law or mu-law the length in the notes is that of the largest number (2^64 ns, about 584 years), and with a source that does not begin at 0 the length holds the start as well, 3602.6 s for a file of 2.6 s. The verdict is a wrong length, and a repair writes the right one. Status: to report.
- `eflvmux` without `flv-track-mode` for several tracks writes H.265 as codec 8 without its settings, which no program can read. It is reported as unsupported. Status: to report.
- `asfmux`: packets are longer than they say and their padding is not counted. Workaround: `src/containers/asf/packet.rs`. Status: to report.
- `oggmux` with a pause in Vorbis from `vorbisenc`: the numbers of the pages skip one, as if a page were lost, and what follows the pause is counted from the wrong position, so most of the sound is not played by anybody. vidia reports a missing page; audia ignores the numbers, because packets and positions fit together. Status: to report.
- `oggmux` with `concat` in front of it: where another source begins, the numbers of the pages skip one, although every picture is there. Workaround: `goes_on_with` in `src/containers/ogg/mod.rs`. Status: to report.
- `webmmux`, `matroskamux` with a gap in the sound of a live source: a block without data stands for each lost packet. Copies into another container leave such blocks out and keep the gap (`Converter::convert` in `src/containers/convert/mod.rs`), a packet of 0 bytes in MP4 would be damage. Status: pitfall, not a bug.
- `isomp4mux` with a video that changes its settings on the way: the last picture before the change gets the settings behind it, so no program can decode it (H.264). It is reported as damaged. Status: to report.
- `mxfmux` stops with a failed assertion when the source does not begin at 0. Status: to report.
- `opusparse` in front of a muxer breaks Opus with more than two channels, no program can decode it; without `opusparse` the file is right. The sound is reported as damaged. Status: to report.

## Drivers of VA-API (Intel iHD 24 to 26, Mesa 25)

- The driver of Intel gives an image of a surface (`vaDeriveImage`) that lies in memory in tiles and puts it in order with the processor, which is slow. No workaround, the picture is still right. Status: pitfall, not a bug.
- When a process ends while the driver of Intel decodes, the driver may crash in its own cleanup. So `HardwareDecoder` waits for its pictures before it closes, and the program has to drop it before it calls `exit`. `transcode` waits for the thread of such an encoder for the same reason (`Ending` in `src/transcode/encoder.rs`). Status: pitfall.
- The deblocking filter of Intel (seen on Tiger Lake with iHD 26.1.2, where ffmpeg gives the same, and through Direct3D 11 with driver 32.0.101.7088) cuts the index of the chroma quantiser of HEVC at 57, which clause 8.7.2.5.5 of H.265 does not. Pictures differ by a few steps when `pps_cb_qp_offset` or `pps_cr_qp_offset` is above 6 and `slice_tc_offset_div2` is negative, as in `tests/corpus/hevc/chroma_offset.mp4`. Workaround: `refuse_inexact_filter_of_hevc` in `src/hw/streams.rs` leaves such streams to software. Status: pitfall.
- The driver of Intel puts our header of a HEVC slice into the stream as it is and adds no alignment, so the header has to end with it. Status: pitfall, not a bug.
- libva writes messages to the standard error unless it gets a callback; `src/hw/vaapi/display.rs` gives one that does nothing. Status: pitfall, not a bug.

## Interface of NVDEC (Video Codec SDK 13.0)

- The meaning of some fields is written down nowhere: how `pSliceDataOffsets` tells the tiles of AV1, and what `frameTagSize`, `offsetToDctParts` and `mcomp_filter_type` of VP9 are exactly. So AV1 is left to software and VP9 follows the names (`src/hw/nvidia/decode/`). Status: pitfall.
- A decoder has a fixed number of surfaces, at most 32, and closing it loses them, so its session stays until its last picture was shown. Status: pitfall.

## Interface of NVENC (Video Codec SDK 13.0)

- The library refuses programs that were written for a newer version than its own, and 13.0 needs a driver of series 570 or newer; with an older one software encodes and the reason names both versions (`src/hw/nvidia/encode/library.rs`). Status: pitfall.
- `nvEncOpenEncodeSessionEx` may give a session together with an error, and that one has to be closed as well, otherwise it counts against the few sessions that consumer cards allow (`src/hw/nvidia/encode/session.rs`). Status: pitfall.

## VideoToolbox (documentation of 2026)

- The names of properties are constants of the framework, and a program that names one of a newer system does not start on older ones, so what is newer than macOS 10.13 is looked up at run time (`newer_constant` in `src/hw/videotoolbox/objects.rs`). Status: pitfall, not a bug.
- `kVTCompressionPropertyKey_Quality` has no known scale, so pictures get a quantiser through `kVTEncodeFrameOptionKey_BaseFrameQP` where the encoder says that it takes one, otherwise through `kVTCompressionPropertyKey_MinAllowedFrameQP` and `...MaxAllowedFrameQP` (`src/hw/videotoolbox/compression.rs`). Status: pitfall, not a bug.

## Specifications of DirectX Video Acceleration (H.264 of 2007 with later updates, HEVC, VP8 and VP9 of 2015, AV1)

- That for AV1 describes `wminvalid` as "if 0 then the parameters should be assumed to be invalid", which is the opposite of its name; the code follows the name (`src/hw/dxva/av1.rs`), and a card of Intel shows wrong pictures with the opposite. It also gives the number of tiles as a power of two, which is wrong for tiles that are not uniform. Status: to report.
- `dxva.h` packs its structures to single bytes, which the specifications do not say; it only makes a difference for VP9 and for the entries of slices (`src/hw/dxva/structures.rs`). Status: pitfall, not a bug.
- `DecoderBeginFrame` may fail only because the decoder is busy (`E_PENDING`, `D3DERR_WASSTILLDRAWING`) and has to be called again (`src/hw/d3d11/session.rs`). Status: pitfall, not a bug.

## Encoders of drivers in Media Foundation (Intel 32.0.101.7088 on Windows 11 22H2)

- The driver of Intel leaves the colours out of the sequence parameter set although the type of the output names them, so only the container tells them, and full range is refused by a look at the first picture (`Headers::check_first` in `src/hw/written.rs`). Status: to report.
- A drained encoder asks for no more pictures until it hears of the start of a stream again, and what it asked for before the drain counts no more; `MF_E_NOTACCEPTING` only means to wait for the next request (`src/hw/mediafoundation/stream.rs`). Status: pitfall, not a bug.
- Editions of Windows without media features (N, some servers) have no `mfplat.dll`, so it is opened at run time. Status: pitfall.

## imagia 0.4.1

- `Decode` has no way to stop a picture that is being decoded, so stopping a Motion JPEG video waits for the picture (0.2 s at 7680x4320, 0.05 s at 3840x2160). No workaround. Status: to report.

## FFmpeg 8.0.1 (only plays the files that are written)

- A key picture of HEVC right behind a clean random access or broken link access picture is lost (`Duplicate POC in a sequence: 0`), when the references of that one, which are not there after a cut, had the same count: the decoder makes them up and they stay until the next other picture. `src/edit/smart/patches.rs` encodes such a single picture instead of copying it. Status: to report.

- MPEG-4 Part 2: the prediction of a quarter of a macroblock (four vectors, also in direct mode) that begins to the right of or below the visible picture, whose size is no multiple of 16, comes from the visible edge instead of the coded one, unlike that of a whole macroblock. The encoder does not use such vectors (`quarters_reach` in `src/encoders/mpeg4/coder.rs`). Status: pitfall, the standard does not name the edge clearly.

- VP8 decoded with threads by frame (the default): a block that a vector moves entirely above the picture does not wait until the first line of the frame it refers to is there, so a few samples of the uppermost macroblocks can be wrong, other ones in every run; with `-threads 1`, with libvpx and in our decoder they are right. Seen with `life=size=320x180:rate=30:random_seed=1` written by our encoder, which leaves such vectors out (`shows_picture` in `src/encoders/vp8/motion.rs`). Status: to report.

## x264 build 165 (only makes samples)

- `constrained-intra=1` with `tff=1` or `bff=1` writes streams that break the standard. Where pairs of field and frame macroblocks lie side by side, the left neighbours of an intra macroblock belong to both macroblocks of the left pair (table 6-4), and samples of an inter macroblock are not available (clauses 8.3.1.2, 8.3.2.2, 8.3.3, 8.3.4). x264 looks only at the upper one: with an intra macroblock above an inter one it predicts from samples that are not available, the other way round it leaves out half a side that is. Example: `ffmpeg -f lavfi -i testsrc2=s=176x160:r=25,noise=alls=27:allf=t:all_seed=7 -vf tinterlace=interleave_top,fieldorder=tff -frames:v 8 -c:v libx264 -crf 28 -threads 1 -x264-params tff=1:cabac=0:constrained-intra=1:bframes=0:dump-yuv=x.yuv x.mp4`; ffmpeg decodes it with errors and to other pictures than `x.yuv`. `Constraint::LikeX264` in `src/decoders/h264/decoding/neighbours.rs` follows it. Status: to report.

## Doubtful licences of other projects

None of these is used by vidia any more. The quotes are from the packages on crates.io, whose versions were the newest ones on 2026-12-26. They show what the authors say about their own code; nobody has compared the code itself with that of FFmpeg, and only the authors know how it was made. So ask, do not accuse.

### rust_h265 0.5.0 (https://github.com/roticv/rust_h265): parts ported from FFmpeg under MIT OR Apache-2.0

The HEVC decoder of FFmpeg is under LGPL-2.1-or-later. A port of it is a derived work and cannot be given out under MIT or Apache-2.0 without the consent of its authors. The package has no LGPL text and no notice of FFmpeg.

- `src/residual_coding.rs:7`: "Mirrors FFmpeg `libavcodec/hevc/cabac.c` `ff_hevc_hls_residual_coding` line by line for the supported subset"
- `src/sps.rs:147`: "Ported from FFmpeg `ff_hevc_decode_short_term_rps` (ps.c ~lines 103-190)."
- `src/decoder.rs:3227`: "it mirrors FFmpeg's `transform_4x4_luma` line-for-line"
- `src/cu_tree.rs:10`: "The recursion structure mirrors FFmpeg `libavcodec/hevc/hevcdec.c`"; line 4303: "mirroring FFmpeg `hls_coding_unit:2591-2595`"
- `src/inverse_transform.rs:4`: "Mirrors FFmpeg's `dsp_template.c`"; `src/intra_pred.rs:4`: "Mirrors FFmpeg `pred_template.c`'s"
- `src/cabac_tables.rs:411`, `src/scaling_list.rs:3`, `src/sao.rs:15`: tables, structures and functions named after those of FFmpeg

Status: to report. Draft:

> Title: Parts ported from FFmpeg (LGPL-2.1+) are published as MIT OR Apache-2.0
>
> Several comments say that code was ported from or mirrors FFmpeg, for example `src/residual_coding.rs` ("Mirrors FFmpeg `libavcodec/hevc/cabac.c` ... line by line") and `src/sps.rs` ("Ported from FFmpeg `ff_hevc_decode_short_term_rps`"). That code is LGPL-2.1-or-later, so a port of it could not be relicensed as MIT OR Apache-2.0. Could you say how these parts were written? If they are ports, they would have to be written anew from ITU-T H.265, or the crate would have to be published under the LGPL. The same question for `rust_h264`, whose `CLAUDE.md` says that `filter_mb_mbaff` was "ported from FFmpeg's `ff_h264_filter_mb`".

### rust_h264 0.6.1 (https://github.com/roticv/rust_h264): one filter ported from FFmpeg under MIT OR Apache-2.0

Same author and same question on a smaller scale: the H.264 decoder of FFmpeg is under LGPL-2.1-or-later as well.

- `CLAUDE.md:201`: "MBAFF (`filter_mb_mbaff`, ported from FFmpeg's `ff_h264_filter_mb`)"
- `src/deblock.rs:759`: "following FFmpeg's `ff_h264_filter_mb`"

Status: to report, together with `rust_h265` (draft above).

### oxideav-msmpeg4 0.0.12 (https://github.com/OxideAV/oxideav-msmpeg4): tables taken out of a binary of Microsoft, under MIT

Whether bare tables of codes are protected at all, and whether taking them out for compatibility is allowed, depends on the country, so this is a risk and not a proven violation. The MIT licence of the package cannot settle it, and its README does not warn of it.

- `README.md:62`: "As of round 405 every VLC both directions consume is binary-extracted wire codes"
- `src/mcbpcy.rs:14`: "The `code` column is the **actual DLL wire bit-pattern**"; the same in `src/mv.rs:155`
- `src/lib.rs:37`: addresses inside of the library of Microsoft (`0x1c25cbc0` and others)

What vidia does instead: `scripts/codes/microsoft.py` finds the codes by asking a decoder which pictures it makes of them. Status: to report, as a question. Draft:

> Title: Origin of the tables that were extracted from the Microsoft DLL
>
> The README and the comments say that the tables of codes were extracted from a Microsoft binary, while the crate is published as MIT. Could the README tell users about this origin and why you consider it fine? The codes can also be found without the binary, by giving bit patterns to a decoder and looking at the pictures.

### rusty_vp9 0.4.0 (https://github.com/Remade-With-Rust/remade_ffmpeg_rs): code of libvpx without its copyright notice, under Apache-2.0

libvpx is under BSD-3-Clause, so a port may be published, also as part of an Apache-2.0 project, but the copyright notice, the conditions and the disclaimer of libvpx have to go with it. The package has only the text of Apache-2.0 with "Copyright 2026 Mata Network". This one is easy to repair.

- `src/predict_ref.rs:1`: "transcribed from libvpx"; line 333: "Exact port of libvpx"
- `src/inter.rs:18`: "Transcribed verbatim from libvpx `vp9_filter.c`."
- `src/token.rs:142`: "Exact port of libvpx `decode_coefs`."
- `src/geom_tables.rs:1`, `src/prob_tables.rs:1`, `src/scan_tables.rs:2`: "GENERATED from libvpx (BSD-3)"
- `src/encode/varpart.rs:24`: "Ported from libvpx `vp9_encodeframe.c`"

Status: to report. Draft:

> Title: The BSD-3-Clause notice of libvpx is missing from rusty_vp9
>
> Several files say that they were ported, transcribed or generated from libvpx (`src/token.rs`, `src/predict_ref.rs`, `src/inter.rs`, the generated tables). BSD-3-Clause asks to keep the copyright notice, the conditions and the disclaimer, but the package contains only the Apache-2.0 text. Adding the licence of libvpx as a file of the package and naming it in the README would solve it.
