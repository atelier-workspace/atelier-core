#!/usr/bin/env bash
#
# Tests `scripts/check-release.sh` on a throwaway repository that stands in
# for atelier-core, with its own "GitHub" (a bare repository beside it).
# `scripts/check.sh` runs it.
#
# Usage, from anywhere in the repository:
#
#   scripts/test-check-release.sh

# -e: stop on the first failing command. -u: error on undefined variables.
# -o pipefail: a pipeline fails if any command in it fails.
set -euo pipefail

cd "$(dirname "$0")/.."
check="$(pwd)/scripts/check-release.sh"

sandbox="$(mktemp -d)"
trap 'rm -rf "${sandbox}"' EXIT
core="${sandbox}/atelier-core"
said="${sandbox}/said.txt"
failures=0

# A fixed author and no personal settings, so the test works the same on
# every machine (CI has no git identity).
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.invalid
export GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.invalid

# commit <message>: commits everything on the current branch.
commit() {
    git -C "${core}" add .
    git -C "${core}" commit --quiet --allow-empty -m "$1"
}

# write_core <version> <layout> <exchange>: the files the check reads.
write_core() {
    mkdir -p "${core}/src/storage" "${core}/atelier-sync/src" "${core}/scripts"
    cp "${check}" "${core}/scripts/"
    printf '[package]\nversion = "%s"\n' "$1" > "${core}/Cargo.toml"
    echo "pub const SCHEMA_VERSION: u32 = $2;" > "${core}/src/storage/sqlite.rs"
    echo "const EXCHANGE_VERSION: u16 = $3;" > "${core}/atelier-sync/src/connection.rs"
}

make_golden() {
    local folder="${core}/tests/fixtures/workspaces/v$1" file
    mkdir -p "${folder}"
    for file in workspace.db keys phrase.txt expected.txt; do
        echo "${file}" > "${folder}/${file}"
    done
}

# Everything 0.2.0 needs, on its branch and back in `proto`; `v0.2.0` is
# tagged, for the patches to compare with.
start_release() {
    rm -rf "${core}" "${sandbox}/github.git"
    git init --quiet --bare "${sandbox}/github.git"
    git init --quiet "${core}"
    git -C "${core}" remote add origin "${sandbox}/github.git"
    git -C "${core}" checkout --quiet -b release/0.2.0
    write_core 0.2.0 26 3
    make_golden 0.2.0
    commit "0.2.0"
    git -C "${core}" tag v0.2.0
    share_with_proto
}

# The current branch is merged back into `proto`, on "GitHub".
share_with_proto() { git -C "${core}" push --quiet --force origin HEAD:refs/heads/proto; }

# expect <ok|refused> <words the script must say> <test name>
expect() {
    local outcome=refused
    "${core}/scripts/check-release.sh" > "${said}" 2>&1 && outcome=ok
    if [[ "${outcome}" == "$1" ]] && grep -qF -- "$2" "${said}"; then
        echo "ok: $3"
    else
        echo "FAILED: $3 (${outcome})" >&2
        sed 's/^/    /' "${said}" >&2
        failures=$((failures + 1))
    fi
}

start_release
expect ok "ready" "a release with everything passes"

git -C "${core}" checkout --quiet -b feat/something
expect refused "isn't a release branch" "another branch is no release"

start_release
git -C "${core}" checkout --quiet -b release/0.3.0
expect refused "Cargo.toml says 0.2.0" "the version must be the branch's"
expect refused "tests/fixtures/workspaces/v0.3.0" "everything missing is said at once"

start_release
commit "a fix"
expect refused "1 commit(s)" "a fix must be back in proto"

# A patch: the same formats as v0.2.0.
start_patch() {
    start_release
    git -C "${core}" checkout --quiet -b release/0.2.1
    write_core 0.2.1 "$1" "$2"
    make_golden 0.2.1
    commit "0.2.1"
    share_with_proto
}
start_patch 26 3
expect ok "ready" "a patch that keeps the formats passes"
start_patch 27 3
expect refused "saved format" "a patch can't change the saved format"
start_patch 26 4
expect refused "between devices" "a patch can't change the exchange between devices"
git -C "${core}" tag -d v0.2.0 > /dev/null
expect refused "v0.2.0" "a patch needs the version it repairs"

if ((failures > 0)); then
    echo "${failures} release check test(s) failed" >&2
    exit 1
fi
echo "All release check tests passed"
