set export
set shell := ["bash", "-euo", "pipefail", "-c"]

# Recipes of a single project: `just audia corpus`, `just imagia bench-fast`, `just vidia play VIDEO`, or the same without the name of the project inside its directory.
mod audia
mod imagia
mod vidia

# Long recipes run through it, so their duration lands in tmp/logs/timings.tsv.
timed := justfile_directory() / "scripts/timed.sh"

PROJECTS := "audia imagia vidia"

# Crates outside of the workspace that are checked as well.
STANDALONE := "audia/bench imagia/bench imagia/bench/popular imagia/verify vidia/player"

default:
    @just --list --list-submodules

## fix
# `fix` formats and autofixes, the last step before a commit. `fix-noformat` is for the edit loop: no formatter, so lines already read stay where they are and the build cache survives. `lint` only checks, exactly like CI.

# nightly fmt + clippy --fix + nightly fmt + stable fmt
[group('fix')]
fix:
    "{{ timed }}" fix "{{ just_executable() }}" _fix

# clippy --fix without any formatter
[group('fix')]
fix-noformat:
    cargo clippy --workspace --fix --allow-dirty --allow-staged --all-features --all-targets

# format, clippy and Python checks with warnings as errors, changes nothing
[group('fix')]
lint:
    "{{ timed }}" lint "{{ just_executable() }}" _lint

[private]
_fix: && _format
    uv run ruff check --fix
    cargo clippy --workspace --fix --allow-dirty --allow-staged --all-features --all-targets
    for crate in ${STANDALONE}; do cargo clippy --manifest-path "${crate}/Cargo.toml" --fix --allow-dirty --allow-staged --all-targets; done

[private]
_format:
    uv run ruff format
    cargo +nightly fmt --all
    for crate in ${STANDALONE}; do cargo +nightly fmt --manifest-path "${crate}/Cargo.toml"; done
    # Stable has the last word; it warns about the nightly-only options of .rustfmt.toml, harmless noise.
    cargo fmt --all 2>/dev/null
    for crate in ${STANDALONE}; do cargo fmt --manifest-path "${crate}/Cargo.toml" 2>/dev/null; done

[private]
_lint: lint-python
    cargo fmt --all -- --check
    for crate in ${STANDALONE}; do cargo fmt --manifest-path "${crate}/Cargo.toml" -- --check; done
    # own target directory, so that it does not wait for the build lock of a test run started at the same time
    CARGO_TARGET_DIR=target/lint cargo clippy --workspace --all-targets --all-features -- -D warnings
    for crate in ${STANDALONE}; do CARGO_TARGET_DIR="target/lint-${crate//\//-}" cargo clippy --manifest-path "${crate}/Cargo.toml" --all-targets -- -D warnings; done

[group('fix')]
lint-python:
    uv run ruff format --check
    uv run ruff check
    uv run pyrefly check

## test

# tests of all projects; `just vidia test` for one of them
[group('test')]
test:
    for project in ${PROJECTS}; do "{{ just_executable() }}" "${project}" test; done

## run

# program of a project in debug: just run vidia check video.mp4
[group('run')]
[no-cd]
[positional-arguments]
run project *args:
    @shift && cargo run -p "{{ project }}-cli" --bin "{{ project }}" -- "$@"

# the same in release
[group('run')]
[no-cd]
[positional-arguments]
runr project *args:
    @shift && cargo run --release -p "{{ project }}-cli" --bin "{{ project }}" -- "$@"

# AddressSanitizer on nightly (needs: nightly + rust-src + llvm-tools-preview, see `doctor`)
[group('run')]
[no-cd]
[positional-arguments]
runs project *args:
    #!/usr/bin/env bash
    set -euo pipefail
    shift
    export RUST_BACKTRACE=1
    ASAN_SYMBOLIZER_PATH="$(command -v llvm-symbolizer)"
    export ASAN_SYMBOLIZER_PATH
    export ASAN_OPTIONS="symbolize=1:detect_leaks=0"
    RUSTFLAGS="-Zsanitizer=address" cargo +nightly run --target x86_64-unknown-linux-gnu -p "{{ project }}-cli" --bin "{{ project }}" -- "$@"

## release

# Cross-compiled programs of all projects in binaries/: Linux against an old glibc (cargo-zigbuild) and Windows (mingw-w64), see `doctor`/`setup`
[group('release')]
binaries:
    "{{ timed }}" binaries "{{ just_executable() }}" _binaries

[private]
_binaries:
    rm -rf binaries
    mkdir binaries
    cargo zigbuild --release --target x86_64-unknown-linux-gnu.2.28 -p audia-cli -p imagia-cli -p vidia-cli
    cargo build --release --target x86_64-pc-windows-gnu -p audia-cli -p imagia-cli -p vidia-cli
    for project in ${PROJECTS}; do cp "target/x86_64-unknown-linux-gnu/release/${project}" "binaries/linux_${project}"; cp "target/x86_64-pc-windows-gnu/release/${project}.exe" "binaries/windows_${project}.exe"; done

## install

# programs of the given projects (audia imagia vidia fixer, all by default; `fixer` is `mmfix`): one `cargo build --release` first, then a copy into ~/.cargo/bin; another folder: `INSTALL_DIR=~/.local/bin just install`
[group('install')]
install *projects:
    "{{ timed }}" install scripts/install.sh {{ projects }}

# the whole flow with one command: samples of many formats, every damage, repair, tables and logs in ./mmfix_all (extra arguments as in `mmfix all --help`, e.g. `just verify --kinds video --jobs 4`)
[group('test')]
verify *args:
    "{{ timed }}" verify cargo run --release -p mmfix -- all {{ args }}

# `mmfix`: damages audio, image and video files and repairs them with all three libraries, e.g. `just mmfix check video.mp4`
[group('run')]
mmfix *args:
    cargo run --release -p mmfix -- {{ args }}

# Bumps only incompatible (major) version requirements, compatible ones are left to `cargo update` (needs cargo-edit). The zune crates are pinned to a git revision and zenjpeg follows them.
[group('install')]
upgrade:
    cargo upgrade --compatible ignore --incompatible allow
    cargo update
    for crate in ${STANDALONE}; do cargo upgrade --compatible ignore --incompatible allow --exclude zune-jpeg --exclude zune-core --exclude zenjpeg --manifest-path "${crate}/Cargo.toml"; cargo update --manifest-path "${crate}/Cargo.toml"; done

## profiling
# perf permissions (one-time): echo '-1' | sudo tee /proc/sys/kernel/perf_event_paranoid

[group('profiling')]
samply project *args:
    cargo build -p {{ project }}-cli --profile rdebug
    samply record target/rdebug/{{ project }} {{ args }}

[group('profiling')]
heaptrack project *args:
    cargo build -p {{ project }}-cli --profile rdebug
    mkdir -p tmp
    heaptrack -o tmp/heaptrack target/rdebug/{{ project }} {{ args }}

[group('profiling')]
hotspot project *args:
    mkdir -p tmp
    cargo build -p {{ project }}-cli --profile rdebug
    perf record -o tmp/perf.data --call-graph dwarf,8192 --aio -z --sample-cpu target/rdebug/{{ project }} {{ args }}
    hotspot tmp/perf.data

## setup
# doctor = read-only check of the tools these recipes need; setup = installs what is missing on the level of Rust and cargo, never with sudo.

# read-only health check
[group('setup')]
doctor:
    #!/usr/bin/env bash
    set -uo pipefail
    fail=0
    # Shows the version (first line of the tool's output), not just OK/MISSING: "present" can still mean too old to work.
    check() {
        local name="$1"; shift
        local out
        if out="$("$@" 2>&1)"; then
            printf "  [OK]      %-32s %s\n" "${name}" "$(head -n1 <<<"${out}")"
        else
            printf "  [MISSING] %s\n" "${name}"
            fail=$((fail + 1))
        fi
    }
    info() {
        local name="$1"; shift
        local out
        if out="$("$@" 2>&1)"; then
            printf "  [OK]      %-32s %s\n" "${name}" "$(head -n1 <<<"${out}")"
        else
            printf "  [-]       %s (optional)\n" "${name}"
        fi
    }

    echo "Rust toolchain:"
    check "rustc"              rustc --version
    check "cargo"              cargo --version
    check "nightly toolchain"  rustup run nightly rustc --version
    check "rustfmt (nightly)"  rustup run nightly cargo fmt --version
    check "clippy"             cargo clippy --version
    check "uv"                 uv --version
    check "cargo-nextest"      cargo-nextest nextest --version
    check "cargo-edit (cargo upgrade)" cargo upgrade --version

    echo ""
    echo "Optional tools (needed only by specific recipes):"
    info "cargo-fuzz (for 'just fuzz')"     cargo-fuzz --version
    info "cargo-hack (for 'just imagia check-features')" cargo-hack hack --version
    info "samply"                          samply --version
    info "heaptrack"                       heaptrack --version
    info "perf"                            perf --version
    info "llvm-symbolizer (for 'just runs')" bash -c "command -v llvm-symbolizer"
    info "nightly: rust-src (for 'just runs')" bash -c "rustup component list --toolchain nightly --installed | grep -q rust-src"
    info "nightly: llvm-tools-preview (for 'just runs')" bash -c "rustup component list --toolchain nightly --installed | grep -q llvm-tools"

    echo ""
    info "target thumbv7em-none-eabihf (for 'just features')" bash -c "rustup target list --installed | grep -q thumbv7em-none-eabihf"
    info "target wasm32-unknown-unknown (for 'just features')" bash -c "rustup target list --installed | grep -q wasm32-unknown-unknown"

    echo ""
    echo "Cross-compilation (for 'just binaries'):"
    info "cargo-zigbuild"                       cargo-zigbuild --version
    info "zig"                                  zig version
    info "target x86_64-unknown-linux-gnu"      bash -c "rustup target list --installed | grep -q x86_64-unknown-linux-gnu"
    info "target x86_64-pc-windows-gnu"         bash -c "rustup target list --installed | grep -q x86_64-pc-windows-gnu"
    info "mingw-w64 (x86_64-w64-mingw32-gcc)"   bash -c "command -v x86_64-w64-mingw32-gcc"

    echo ""
    if ((fail == 0)); then
        echo "All good."
    else
        echo "${fail} required tools are missing - run 'just setup' to install them."
        exit 1
    fi

# installs whatever `doctor` flagged as missing
[group('setup')]
setup:
    #!/usr/bin/env bash
    set -euo pipefail
    # Installs nightly only when missing - updating it is `rustup update`'s job, not setup's.
    rustup toolchain list | grep -q '^nightly' || rustup toolchain install nightly --profile minimal
    rustup component add rustfmt rust-src llvm-tools-preview --toolchain nightly
    rustup component add clippy
    command -v cargo-upgrade >/dev/null 2>&1 || cargo install cargo-edit --locked

    command -v cargo-nextest >/dev/null 2>&1 || cargo install cargo-nextest --locked
    command -v cargo-hack >/dev/null 2>&1 || cargo install cargo-hack --locked
    command -v cargo-fuzz >/dev/null 2>&1 || cargo install cargo-fuzz --locked

    rustup target add x86_64-unknown-linux-gnu
    rustup target add x86_64-pc-windows-gnu
    rustup target add thumbv7em-none-eabihf
    rustup target add wasm32-unknown-unknown
    command -v cargo-zigbuild >/dev/null 2>&1 || cargo install cargo-zigbuild --locked

    # No sudo needed: unpacks straight into ~/.cargo, which is already on PATH. Pinned to x86_64-linux - bump the version or adjust the tarball name for other platforms.
    if ! command -v zig >/dev/null 2>&1; then
        zig_version="0.16.0"
        zig_home="${HOME}/.cargo/zig-x86_64-linux-${zig_version}"
        mkdir -p "${HOME}/.cargo/bin"
        if [[ ! -x "${zig_home}/zig" ]]; then
            curl -fsSL "https://ziglang.org/download/${zig_version}/zig-x86_64-linux-${zig_version}.tar.xz" \
                | tar -C "${HOME}/.cargo" -xJf -
        fi
        ln -sf "${zig_home}/zig" "${HOME}/.cargo/bin/zig"
    fi

    if ! command -v x86_64-w64-mingw32-gcc >/dev/null 2>&1; then
        echo "mingw-w64 not found - install it: sudo apt install gcc-mingw-w64-x86-64"
    fi

    echo "Done - run 'just doctor' to verify."

# Python tools of the scripts
[group('setup')]
sync:
    uv sync --locked
