# audia

Pure-Rust audio library in one crate, MIT except for tables of Opus, Speex, Musepack and Monkey's Audio under BSD-3-Clause (which ones may be used is settled in `docs/DECISIONS.md`), written from scratch: demuxers, decoders, integrity checking, repair, tags, hashes and similarity, each behind its own feature. Sister of imagia (pictures) and vidia (video, the model for layout and conventions). Intended first user: czkawka.

Part of the rust-multimedia workspace: manifests, lints, `justfile`, CI and target directory shared by the projects are described in `../CLAUDE.md`.

## Where things are

- `src/` the library: `source/` input, `containers/` demuxers and writers, `codecs/` decoders, `samples/` decoded sound, `media.rs` tracks and packets, `reader/` the `AudioReader`, `whole.rs` functions on whole files, `overview.rs` tags and length for lists of songs, `threads.rs` threads that wait for the disk, `check.rs` the verdict about a file, `repair/` new files from damaged ones, `output.rs` where files are written, `cut/` parts of files without encoding, `hash.rs` hashes of the sound, `tags/` reading and writing of tags, `fingerprint/` acoustic fingerprints and similar files, `analyze/` loudness, peaks, clipping, silence and the end of the spectrum. `cli/` the `audia` program, which does all printing.
- `tests/suite/` one test program for everything that needs files; `tests/corpus/` generated samples with the results of ffmpeg, written by `scripts/make_samples.py` (`just samples`). `fuzz/` the targets of cargo-fuzz (`just fuzz`). `bench/` a crate of its own that measures audia next to Symphonia (`just benchmark`) and how fast it stops (`just cancel`).

## Docs

- `docs/DECISIONS.md` binding design decisions, licensing policy, non-goals, open questions; **start here**.
- `docs/TODO.md` what is missing, in the order of work; update it in the same commit as the work.
- `docs/ARCHITECTURE.md` modules and the contracts of `Source`, `Demuxer`, `Decoder` and `AudioReader`; read before adding a format.
- `docs/SOURCES.md` what each container and codec was written from; add a line with every new format.
- `docs/COMPARISONS.md` feature matrix next to other crates.
- `docs/MIGRATION.md` which calls of symphonia, lofty and rusty-chromaprint become which of audia; update it when the public API of checking, tags or fingerprints changes.
- `docs/results/` generated: `FORMATS.md` how every format compares with ffmpeg (`just corpus`), `DAMAGE.md` how much damage is found and repaired (`just damage`), `SPEED.md` how fast every codec is next to Symphonia and ffmpeg (`just benchmark`), `SIMILAR.md` how well fingerprints tell the same sound from another one (`just similar`), `CANCEL.md` how fast every operation stops in files of 800 MB (`just cancel`); look here for weak spots of a format.
- `docs/EXTERNAL_DEPS.md` problems in external projects and their workarounds.

## Traps

- Never read code under GPL, LGPL or MPL, not even for comparison; that includes FFmpeg and Symphonia. `ffmpeg` is a black box for making samples and comparing results; library code and `cargo test` never start it.
- "Unsupported" is never damage, and a healthy file reported as damaged is the worst error of all.
- Input is hostile: no panic, no endless loop, no allocation that a size field alone decides. Every new format goes into `tests/suite/hostile.rs`.
- Everything has to stop within 50 ms: a loop whose length comes from the file reads through `Input` or calls `Cancel::check_step`, and an operation returns `Cancelled` instead of taking it for damage. `tests/suite/cancel.rs` runs all operations with stops.
- Everything but files, `repair`, `cut` and `tags` also builds without `std`: import from `core` and `alloc`, take `LazyLock` from `crate::lazy`; `just features` finds what was forgotten.
- `Packet::time` is the time before trimming, so an encoder delay has negative times, and a jump forward makes the reader insert silence.
