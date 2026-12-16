//! Cargo build script for `selandia-sys`.
//!
//! Emits native linker directives for `pam` (`libpam`), `ddcutil` (`libddcutil` VCP 0x10),
//! and `pulse` (`libpulse` PipeWire/PulseAudio runtime), tracking `build.rs` for rebuilds.
//! Owns only link-time library declarations; contains no host-specific paths or runtime probing.

fn main() {
    println!("cargo:rustc-link-lib=pam");
    println!("cargo:rustc-link-lib=ddcutil");
    println!("cargo:rustc-link-lib=pulse");
    println!("cargo:rerun-if-changed=build.rs");
}
