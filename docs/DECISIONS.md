# Decisions

What concerns a single project is in its own `docs/DECISIONS.md`.

## Repository

- One repository and one cargo workspace with a directory for each project, as in czkawka. Why: a change of imagia and what vidia needs of it are one commit, and lock file, lints, CI and tools exist once.
- The projects stay separate crates with their own versions, changelogs, docs and licence files. Why: they are published and used separately, and their third party code has different licences.
- Crates depend on each other with `path` and `version` together. Why: the workspace builds the current source, crates.io gets the version.
- `bench/`, `fuzz/`, `verify/` and `player/` are excluded from the workspace. Why: competing crates, git dependencies and a window toolkit would enter the shared lock file and every build with `--workspace`.
- `rust-version` is set in each crate. Why: the projects promise different oldest versions, and clippy reads it from there.

## Lints

- One set in `[workspace.lints]`, the strictest that holds for most crates. Exceptions of a crate are `#![allow]` in its root (imagia: `indexing_slicing` and `allow_attributes`), and stricter rules are there as well (audia: `unsafe_code`, `unreachable_pub`). Why: cargo cannot override single lints of an inherited set.
- `fastest` does not set `panic = "abort"`. Why: all projects read hostile files and report a panic of a codec as an error.

## CI

- A pull request runs only the projects it touches, `main` always everything. Why: the full set is long, and `main` has to be known good as a whole.
- `passed` in `ci.yml` is the only check to require for merging. Why: skipped projects would otherwise block a pull request.
- The Rust version is pinned in `.github/actions/rust`. Why: a new clippy must not break unrelated pull requests; raising it is a commit of its own.
- No build cache in CI (`rust-cache`, `actions/cache`). Why: saving and restoring `target/` costs more than it saves.

## TODO decision

- rav1d is vendored twice, in `imagia/vendor/rav1d` and `vidia/vendor/rav1d`, about 50 000 lines each, and the copies have diverged (vidia: cancelling, strict checks, SIMD, hardware headers). Either one internal crate for both, which would have to be published, or two copies with fixes carried over by hand.
