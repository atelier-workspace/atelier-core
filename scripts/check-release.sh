#!/usr/bin/env bash
#
# Checks that a release branch of the core has everything its release needs
# (ADR 0111), and says at once everything that is missing:
#
#   1. the branch is `release/X.Y.Z`, and Cargo.toml has that version;
#   2. the golden workspace of the version is committed (ADR 0037);
#   3. a patch (Z above 0) keeps the saved format and the exchange between
#      devices of `vX.Y.0`: every app of the same X.Y opens the same
#      workspaces and syncs;
#   4. every commit of the branch is back in `proto`, on GitHub.
#
# GitHub runs it at each push on a release branch (`.github/workflows/ci.yml`),
# with `scripts/check.sh` for the code itself.
# `scripts/test-check-release.sh` tests it.
#
# Usage, from anywhere in the repository, with `origin/proto` and the tags
# up to date (`git fetch --tags`):
#
#   scripts/check-release.sh [branch]        # the current one by default

# -e: stop on the first failing command. -u: error on undefined variables.
# -o pipefail: a pipeline fails if any command in it fails.
set -euo pipefail

# Always run from the repository root, whatever the current directory.
cd "$(dirname "$0")/.."

branch="${1:-$(git branch --show-current)}"
if ! [[ "${branch}" =~ ^release/([0-9]+\.[0-9]+)\.([0-9]+)$ ]]; then
    echo "error: '${branch}' isn't a release branch (release/X.Y.Z)." >&2
    exit 1
fi
version="${branch#release/}"
minor="${BASH_REMATCH[1]}"
patch="${BASH_REMATCH[2]}"

missing=0
ok() { echo "ok: $1"; }
missing() {
    echo "missing: $1" >&2
    missing=$((missing + 1))
}

cargo_version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
if [[ "${cargo_version}" == "${version}" ]]; then
    ok "version ${version}"
else
    missing "Cargo.toml says ${cargo_version}, the branch ${version}."
fi

golden="tests/fixtures/workspaces/v${version}"
committed="$(git ls-tree --name-only HEAD "${golden}/")"
golden_is_whole=true
for file in workspace.db keys phrase.txt expected.txt; do
    grep -qxF "${golden}/${file}" <<< "${committed}" || golden_is_whole=false
done
if [[ "${golden_is_whole}" == true ]]; then
    ok "golden workspace ${golden}/"
else
    missing "the golden workspace ${golden}/. Make it, then commit it:
    cargo run --example make_golden_workspace -- ${version}
    ATELIER_BLESS=1 cargo test --test golden"
fi

# constant_in <commit> <file> <name>: the number of a constant of the code.
constant_in() {
    git show "$1:$2" | sed -n "s/^\(pub \)\{0,1\}const $3: u[0-9]* = \([0-9]*\);.*/\2/p"
}

# same_as_first <what> <file> <constant>: a patch keeps the one of vX.Y.0.
same_as_first() {
    local before now
    before="$(constant_in "v${minor}.0" "$2" "$3")"
    now="$(constant_in HEAD "$2" "$3")"
    if [[ -z "${before}" || -z "${now}" ]]; then
        missing "$3 can't be read in $2: this check must follow the code."
    elif [[ "${before}" == "${now}" ]]; then
        ok "$1 of ${minor}.0 (${now})"
    else
        missing "a patch can't change $1: ${before} in v${minor}.0, ${now} here. It waits for the next X.Y.0."
    fi
}

if [[ "${patch}" != 0 ]]; then
    if git rev-parse --verify --quiet "refs/tags/v${minor}.0" > /dev/null; then
        same_as_first "the saved format" src/storage/sqlite.rs SCHEMA_VERSION
        same_as_first "the exchange between devices" atelier-sync/src/connection.rs EXCHANGE_VERSION
    else
        missing "the tag v${minor}.0, the version this patch repairs."
    fi
fi

left_out="$(git rev-list --count refs/remotes/origin/proto..HEAD)"
if [[ "${left_out}" == 0 ]]; then
    ok "every commit is back in proto"
else
    missing "${left_out} commit(s) in 'origin/proto': merge '${branch}' into 'proto' and push it."
fi

if ((missing > 0)); then
    echo "${version} isn't ready: ${missing} thing(s) missing." >&2
    exit 1
fi
echo "${version} is ready."
