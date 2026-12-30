#!/usr/bin/env bash
# Builds the programs once, in one `cargo build --release` (shared dependencies are compiled once), and only then copies the
# binaries to INSTALL_DIR (default ~/.cargo/bin).
# Usage: [INSTALL_DIR=DIR] scripts/install.sh [audia|imagia|vidia|fixer ...] [-- cargo build arguments]
set -euo pipefail
cd "$(dirname "$0")/.."

# name:package:binary
PROGRAMS=(
    audia:audia-cli:audia
    imagia:imagia-cli:imagia
    vidia:vidia-cli:vidia
    fixer:mmfix:mmfix
)

wanted=()
while (($#)) && [[ "$1" != -- ]]; do
    wanted+=("$1")
    shift
done
[[ "${1:-}" == -- ]] && shift
if ((${#wanted[@]} == 0)); then
    for program in "${PROGRAMS[@]}"; do wanted+=("${program%%:*}"); done
fi

dest="${INSTALL_DIR:-${CARGO_HOME:-$HOME/.cargo}/bin}"
target="${CARGO_TARGET_DIR:-target}"

packages=()
binaries=()
for name in "${wanted[@]}"; do
    found=0
    for program in "${PROGRAMS[@]}"; do
        IFS=: read -r program_name package binary <<<"${program}"
        if [[ "${program_name}" == "${name}" ]]; then
            packages+=(-p "${package}")
            binaries+=("${binary}")
            found=1
        fi
    done
    if ((!found)); then
        echo "unknown program ${name}, known: audia imagia vidia fixer" >&2
        exit 2
    fi
done

cargo build --release --locked "${packages[@]}" "$@"

mkdir -p "${dest}"
for binary in "${binaries[@]}"; do
    install -m755 "${target}/release/${binary}" "${dest}/${binary}"
    echo "installed ${dest}/${binary}"
done
