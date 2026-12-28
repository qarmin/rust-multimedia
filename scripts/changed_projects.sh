#!/usr/bin/env bash
# Usage: scripts/changed_projects.sh [BASE]
# Prints "<project>=true|false" for each project: whether something it is built or tested from differs between BASE and HEAD. Without BASE all of them are true.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

declare -A changed=([audia]=false [imagia]=false [vidia]=false)

mark_all() {
    for project in "${!changed[@]}"; do changed[${project}]=true; done
}

if (($# == 0)); then
    mark_all
else
    files="$(git diff --name-only --no-renames "$1" HEAD)"
    while IFS= read -r file; do
        case "${file}" in
            "") ;;
            audia/*) changed[audia]=true ;;
            # vidia is built with imagia, but not with its tests and tools
            imagia/src/* | imagia/vendor/* | imagia/Cargo.toml) changed[imagia]=true changed[vidia]=true ;;
            imagia/*) changed[imagia]=true ;;
            vidia/*) changed[vidia]=true ;;
            docs/* | LICENSE* | README.md | CLAUDE.md | AGENTS.md | CHANGELOG.md | .gitignore) ;;
            # shared files: Cargo.toml, Cargo.lock, clippy.toml, workflows, ...
            *) mark_all ;;
        esac
    done <<<"${files}"
fi

for project in audia imagia vidia; do echo "${project}=${changed[${project}]}"; done
