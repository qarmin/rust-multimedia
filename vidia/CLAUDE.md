# vidia

Pure-Rust video library, one crate with features for its users, the video counterpart of imagia: demuxers, video decoders, integrity checking, repair and similar video search, each container and codec behind its own feature. No C/C++ dependencies, no `ffmpeg` at run time. Intended first user: czkawka (broken files, similar videos).

Part of the rust-multimedia workspace: manifests, lints, `justfile`, CI and target directory shared by the projects are described in `../CLAUDE.md`.

## Where things are

- `src/` the library: `containers/` demuxers, `codecs/` opens the decoders and cuts tracks into segments, `edit/` trims, splits and joins files without encoding, `captions/` reads captions of television. `decoders/` a module for each decoder (`h264`, `hevc`, `av1`, `vp9`, `vp8`, `mpeg4` with H.263 and the MPEG-4 of Microsoft, `mpeg2`, `vc1`, `theora`, `ffv1`, `prores`, `dnxhd`, `dv`, `mjpeg`), `decoders/common` the `VideoDecoder` trait, the types they exchange (`media.rs`), errors, limits and bounds checked reads. `encoders/` the encoders and muxers, a module each (`common`, `mux`, `h264`, `hevc`, `av1`, `vp8`, `mjpeg`, `mpeg4`, `mpeg2`, `ffv1`, `vp9`, and `testing` with the check of a reconstruction against our decoder), behind the facade `encode/`. `hw/` decoding and encoding by the graphics card (feature `hardware`, off by default); the fallback to software is in `codecs/hardware.rs`.
- `cli/` the `vidia` binary, the only other crate of vidia. New codecs are modules with a feature, never crates (`docs/DECISIONS.md`). Large third party code is in `vendor/`, local changes are listed in the `README.md` there. `player/` a minimal player with a window (`just play VIDEO`), a workspace of its own that uses zelazo. `tests/corpus/` generated samples with the results of ffmpeg. `scripts/` helpers. `fuzz/` targets for `cargo fuzz`, a workspace of its own.
- `tmp/` (ignored) holds the inputs of the port: `tmp/file_fixer` (repair strategies), `tmp/problems` (comparison of H.264 decoders), `tmp/crates` (unpacked third party crates).

## Docs

- `docs/DECISIONS.md` design decisions, licensing policy, non-goals, open questions; **start here**.
- `docs/ARCHITECTURE.md` modules and data flow; read before touching more than one module.
- `docs/BEST_PRACTICES.md` how programs should use the library, with examples that `cargo test --doc` compiles; update it when the API changes.
- `docs/TODO.md` what is missing, by area; update it in the same commit as the work.
- `docs/COMPARISONS.md` feature matrix next to FFmpeg, similario_core and crates for a single part.
- `docs/EXTERNAL_DEPS.md` problems in external projects and their workarounds, and doubtful licences of crates with drafts of reports.
- `docs/results/RECOVERY.md` generated: how much of the video `repair` brings back, by sample and kind of damage.
- `docs/results/DAMAGE.md` generated: what comes back of pictures and sound in every container after damage as disks, transfers and carving do it (`scripts/measure_damage.py`).
- `docs/results/DETECTION.md` generated: how much damage `check` finds compared with ffmpeg.
- `docs/results/FIELDS.md` generated: what comes back when a single byte outside of the pictures and the sound is wrong, by container (`scripts/measure_fields.py`).
- `docs/results/DECODING.md` generated: time of decoding popular codecs next to ffmpeg (`just measure-decoding`); read it before working on the speed of a decoder.
- `docs/results/PICTURES.md` generated: time to take 100 pictures out of a video next to ffmpeg.
- `docs/results/ENCODING.md` generated: size at equal PSNR and time of every encoder next to a reference one (`scripts/measure_encoding.py`).
- `docs/results/CRF.md` generated: which quality of ours looks like which crf of x264, x265, SVT-AV1 and libvpx, with size and time there; read it before changing the scale of qualities.

## Traps

- No version is published and none will be soon: any API, public or private, may be changed freely, no compatibility code (`docs/DECISIONS.md`).
- "Unsupported" is never a verdict about a file: a codec or feature the library lacks must not be reported as damage. A false alarm on a healthy file is the worst error of `check`: compare every stricter rule with conformance streams (`scripts/compare_decoding.py`) and real films (`scripts/find_false_alarms.py`).
- `ffmpeg` is only a reference for making fixtures and comparing results in development; library code and `cargo test` never start it.
- Nothing that judges a file (`check`, `repair`) may decode with hardware: drivers conceal damage.
- Input is hostile: no panic, no unbounded allocation, no endless loop. Check sizes against `Limits`, poll `Cancel` in long loops, `interrupt::requested()` in the rows of a decoder. Long operations take a `Control`, new files are written through `NewFile` (`docs/ARCHITECTURE.md`).
