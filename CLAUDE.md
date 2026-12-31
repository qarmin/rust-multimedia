# rust-multimedia

Workspace with three pure-Rust multimedia projects: `audia/` (sound), `imagia/` (pictures) and `vidia/` (video), each a library with a program in its `cli/`. Work on one of them starts with its own `CLAUDE.md`; this file is about what they share.

## Where things are

- `Cargo.toml` members, profiles, lints and the package fields common to all crates. Versions, `rust-version` and dependencies stay in the crates. `clippy.toml`, `.rustfmt.toml`, `pyproject.toml` (ruff, pyrefly and the Python tools of all `scripts/`) also hold for every project.
- `justfile` recipes common to all; `<project>/justfile` those of one project (`just vidia play VIDEO`, or `just play VIDEO` in `vidia/`).
- `fixer/` the `mmfix` program: damages audio, image and video files in 36 ways and repairs them with the three libraries, a table of before and after with a log for each file (`just verify` runs everything, `just mmfix check FILE` one file, `just install`); to verify a fix, run it first and read the log of the row.
- `scripts/` helpers of the repository: `timed.sh` (durations into `tmp/logs/timings.tsv`), `changed_projects.sh` (what CI has to run).
- `.github/workflows/`: `ci.yml` picks the projects and calls `audia.yml`, `imagia.yml`, `vidia.yml`; `nightly.yml` publishes the programs. `.github/actions/rust` is the only place with the Rust version of CI.
- `<project>/docs/`, `<project>/CHANGELOG.md`, `<project>/tmp/` belong to the project; tests write below the `tmp/` of their project.

## Docs

- `docs/DECISIONS.md` how the repository is organized and why; read before changing manifests, lints or CI.
- `fixer/docs/TODO.md` what `mmfix` cannot judge yet and the findings that need a look.
- `docs/TODO.md` open work in the shared parts; what concerns one project goes to its own `docs/TODO.md`.

## Traps

- `target/` is in the root, so a script that runs in `<project>/` finds programs in `../target/`. `bench/`, `fuzz/`, `verify/` and `player/` are workspaces of their own with their own `target/` and `Cargo.lock`; a changed dependency of a library also changes these lock files, and CI builds with `--locked`.
- `allow-*-in-tests` of `clippy.toml` does not reach `tests/` of members: clippy recognizes integration tests only in the root of the workspace. A new test program needs the `#![allow(...)]` line of the existing ones.
- vidia takes imagia by path, so a change of the public API of imagia has to keep vidia compiling in the same commit. Publishing goes imagia first.
