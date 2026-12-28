# TODO

## CI

- Verify: no workflow has run on a runner yet, above all the tests on Windows and macOS and the publishing in `nightly.yml`.
- `PAT_REPOSITORY` and `HAVE_PAT_REPOSITORY_TOKEN` have to be set in the repository, until then Nightly binaries are only artifacts.

## Shared code

- Fixes of the vendored rav1d made in one project and missing in the other, see "TODO decision" in [DECISIONS.md](DECISIONS.md).

## Publishing

- The packages of `audia-cli` and `vidia-cli` contain no README and no licence files, unlike `imagia-cli`.
