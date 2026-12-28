# rust-multimedia

Pure-Rust libraries and command line programs for pictures, sound and video: decoding, encoding, integrity checks, repair, tags and search for similar files. No C or C++ code and no external programs at run time, and every format sits behind its own cargo feature.

| project | what it is for | library | program |
|---|---|---|---|
| [audia](audia/README.md) | sound: containers, decoders, integrity check, repair, cutting, tags, hashes, similar files | `audia` | `audia-cli` |
| [imagia](imagia/README.md) | pictures: decoders and encoders, camera raw, SVG, DICOM, metadata, resizing | `imagia`, [`imagia-extras`](imagia/imagia-extras/README.md) for rare formats | `imagia-cli` |
| [vidia](vidia/README.md) | video: containers, decoders and encoders, integrity check, repair, cutting without encoding, similar videos | `vidia` | `vidia-cli` |

The projects are separate crates with their own versions, so a program takes only what it needs. vidia uses imagia for its pictures; audia depends on neither of them. The README of each project lists its formats and shows how to use the library and the program.

## Quick start

As a library, `imagia` is on crates.io, the others come from this repository for now:

```toml
[dependencies]
imagia = "0.4"
audia = { git = "https://github.com/qarmin/rust-multimedia" }
vidia = { git = "https://github.com/qarmin/rust-multimedia" }
```

As programs, with [just](https://github.com/casey/just) in a clone of the repository:

```sh
just runr audia check song.flac        # intact, damaged or unsupported
just runr imagia --help
just runr vidia probe video.mp4
just install                           # all three into ~/.cargo/bin, or `just install vidia`
```

## Development

One cargo workspace with one `Cargo.lock`, one set of lints and one `target/`. `just` lists all recipes:

```sh
just doctor          # are the needed tools installed; `just setup` installs them
just lint            # format, clippy and Python checks, like CI
just fix             # formats and fixes, before a commit
just test            # tests of all projects
just vidia test      # tests of one; recipes of a project also work as `just test` in its directory
```

A pull request runs the CI jobs of the projects it changes (a change of imagia also runs vidia), a push to `main` runs all of them and builds the programs for Linux, Windows and macOS.

- [docs/DECISIONS.md](docs/DECISIONS.md) - how the repository is organized and why
- [docs/TODO.md](docs/TODO.md) - what is missing in the shared parts
- `docs/` and `CHANGELOG.md` in the directory of each project - everything about that project

## License

Own code is under the MIT license ([LICENSE_MIT_CODE](LICENSE_MIT_CODE)). Each project also contains ported or vendored code and tables under other permissive licenses, listed in its `LICENSE_THIRD_PARTY`: [audia](audia/LICENSE_THIRD_PARTY), [imagia](imagia/LICENSE_THIRD_PARTY), [vidia](vidia/LICENSE_THIRD_PARTY). Test pictures of imagia are under [CC BY 4.0](imagia/LICENSE_CC_BY_4_TEST_FILES).
