//! Cargo build script for `selandia-sys`.
//!
//! Emits native linker directives for `pam` (`libpam`) and `pulse` (`libpulse` PipeWire/PulseAudio
//! runtime), tracking `build.rs` for rebuilds. External monitor DDC/CI brightness uses the on-demand
//! `ddcutil` CLI fallback (zero `libddcutil.so.*` SONAME coupling).
//! Owns only link-time library declarations; contains no host-specific paths or runtime probing.

fn main() {
    println!("cargo:rustc-link-lib=pam");
    println!("cargo:rustc-link-lib=pulse");
    println!("cargo:rerun-if-changed=build.rs");
}
