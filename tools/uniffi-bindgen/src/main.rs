//! The UniFFI bindings generator, run on the Mac by `scripts/build-ios.sh`
//! to write the Swift side of `atelier-ffi` from the compiled library
//! (ADR 0093).

fn main() {
    uniffi::uniffi_bindgen_main()
}
