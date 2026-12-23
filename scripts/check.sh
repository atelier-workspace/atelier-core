#!/usr/bin/env bash
#
# Runs every check that must pass before a commit in atelier-core:
#
#   1. formatting   (cargo fmt)
#   2. lints        (cargo clippy, warnings are errors)
#   3. tests        (unit, integration, property and doc tests)
#   4. boundary     (the core must never depend on a UI library, see ADR 0002,
#                    nor on the network, which lives in atelier-sync, ADR 0083)
#   5. modules      (which module of the core may use which, scripts/module-boundaries.txt)
#   6. script tests (the check of a release branch, scripts/check-release.sh)
#
# Usage, from anywhere in the repository:
#
#   scripts/check.sh
#
# The script stops at the first failure and exits with a non-zero code, so GitHub
# runs it too (.github/workflows/ci.yml).

# -e: stop on the first failing command. -u: error on undefined variables.
# -o pipefail: a pipeline fails if any command in it fails.
set -euo pipefail

# Always run from the repository root, whatever the current directory.
cd "$(dirname "$0")/.."

step() { printf '\n\033[1m==> %s\033[0m\n' "$1"; }

step "Formatting"
cargo fmt --all --check

step "Lints"
cargo clippy --workspace --all-targets -- -D warnings

step "Tests"
cargo test --workspace

step "Boundary: the core must not depend on a UI library"
# `cargo tree` lists every dependency, direct or indirect. None of them may be
# a UI framework: the core must stay usable by any app (desktop, mobile…).
if cargo tree --workspace --edges normal,build --prefix none | grep -qE '^(gpui|gtk4?|winit) '; then
    echo "error: a crate depends on a UI library. The core must stay UI-free (ADR 0002)."
    exit 1
fi
echo "ok: no UI dependency"

step "Boundary: the network stays out of the core"
# The core makes and applies the changes; atelier-sync carries them (ADR 0083).
if cargo tree -p atelier-core --edges normal,build --prefix none | grep -qE '^(iroh|tokio|mdns-sd) '; then
    echo "error: atelier-core depends on network code. It belongs in atelier-sync (ADR 0083)."
    exit 1
fi
echo "ok: no network in the core"

step "Modules: no new dependency between the core's modules"
# The table is scripts/module-boundaries.txt; the tests are for the check itself.
python3 scripts/test-check-boundaries.py
python3 scripts/check-boundaries.py

step "Script tests"
scripts/test-check-release.sh

step "All checks passed"
