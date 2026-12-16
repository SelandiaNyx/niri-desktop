//! Cargo build script for `selandia-greeter`.
//!
//! Emits the native linker directive for `pangocairo-1.0` used by the SHM/offscreen greeter renderer
//! and tracks `build.rs` for rebuilds.
//! Owns only static link flags; performs no host-specific path probing or runtime side effects.

fn main() {
    println!("cargo:rustc-link-lib=pangocairo-1.0");
    println!("cargo:rerun-if-changed=build.rs");
}
