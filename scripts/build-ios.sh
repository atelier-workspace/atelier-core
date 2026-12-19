#!/usr/bin/env bash
#
# Builds the core for the iPad app (ADR 0093): `atelier-ffi` for a real
# iPad and for the simulator (Apple silicon), wrapped in one XCFramework,
# and the Swift bindings generated from the compiled library ("library
# mode"). The iPad app (`atelier-ipad`) links the XCFramework and compiles
# the Swift file.
#
# Needs Xcode (not only the Command Line Tools) and the two Rust targets:
#
#   rustup target add aarch64-apple-ios aarch64-apple-ios-sim
#
# Usage, from anywhere in the repository:
#
#   scripts/build-ios.sh                # release build, into target/ios/
#   OUT=/some/folder scripts/build-ios.sh
#   PROFILE=dev scripts/build-ios.sh    # a debug build (faster, larger)
#
# What it writes, in $OUT (target/ios by default):
#
#   AtelierFFI.xcframework/   the static library, device and simulator,
#                             with the C header and its module map
#   Swift/atelier_ffi.swift   the Swift side, to compile into the app
#
# Not part of check.sh: the core's checks never need Xcode.

set -euo pipefail
cd "$(dirname "$0")/.."

# `xcode-select` may point to the Command Line Tools, which have no iOS
# SDK: use Xcode's own tools unless told otherwise.
export DEVELOPER_DIR="${DEVELOPER_DIR:-/Applications/Xcode.app/Contents/Developer}"
# The oldest iPadOS the app supports (a settable PKStroke.id): the C code
# (SQLCipher) is built for it.
export IPHONEOS_DEPLOYMENT_TARGET="${IPHONEOS_DEPLOYMENT_TARGET:-27.0}"

PROFILE="${PROFILE:-release}"
OUT="${OUT:-target/ios}"
TARGETS=(aarch64-apple-ios aarch64-apple-ios-sim)
case "$PROFILE" in
    release) PROFILE_FOLDER=release ;;
    dev) PROFILE_FOLDER=debug ;;
    *) echo "error: PROFILE must be release or dev" >&2; exit 1 ;;
esac

step() { printf '\n\033[1m==> %s\033[0m\n' "$1"; }

if [ ! -d "$DEVELOPER_DIR" ]; then
    echo "error: no Xcode at $DEVELOPER_DIR (set DEVELOPER_DIR)" >&2
    exit 1
fi
installed_targets="$(rustup target list --installed)"
for target in "${TARGETS[@]}"; do
    if ! grep -qx "$target" <<<"$installed_targets"; then
        echo "error: the Rust target $target is missing: rustup target add $target" >&2
        exit 1
    fi
done

for target in "${TARGETS[@]}"; do
    step "atelier-ffi for $target ($PROFILE)"
    cargo build --profile "$PROFILE" --lib -p atelier-ffi --target "$target"
done

DEVICE_LIBRARY="target/aarch64-apple-ios/$PROFILE_FOLDER/libatelier_ffi.a"
SIMULATOR_LIBRARY="target/aarch64-apple-ios-sim/$PROFILE_FOLDER/libatelier_ffi.a"
GENERATED="$OUT/generated"
HEADERS="$OUT/headers"

step "Swift bindings"
rm -rf "$GENERATED"
# The generator runs on the Mac and reads the exported API from the iOS
# library: the core isn't built a third time for the Mac.
cargo run --quiet -p uniffi-bindgen -- generate \
    --library "$SIMULATOR_LIBRARY" --language swift --out-dir "$GENERATED"

step "XCFramework"
# The C header and its module map go in a folder named after the module:
# Xcode copies the XCFramework's headers into the build's include folder,
# and Swift finds `import atelier_ffiFFI` through
# include/atelier_ffiFFI/module.modulemap.
rm -rf "$HEADERS" "$OUT/AtelierFFI.xcframework" "$OUT/Swift"
mkdir -p "$HEADERS/atelier_ffiFFI" "$OUT/Swift"
cp "$GENERATED/atelier_ffiFFI.h" "$HEADERS/atelier_ffiFFI/"
cp "$GENERATED/atelier_ffiFFI.modulemap" "$HEADERS/atelier_ffiFFI/module.modulemap"
cp "$GENERATED/atelier_ffi.swift" "$OUT/Swift/"
xcodebuild -create-xcframework \
    -library "$DEVICE_LIBRARY" -headers "$HEADERS" \
    -library "$SIMULATOR_LIBRARY" -headers "$HEADERS" \
    -output "$OUT/AtelierFFI.xcframework" >/dev/null
rm -rf "$HEADERS" "$GENERATED"

step "Done"
du -sh "$OUT/AtelierFFI.xcframework" "$OUT/Swift/atelier_ffi.swift"
