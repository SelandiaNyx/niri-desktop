//! Cargo build script for `selandia-lock`.
//!
//! Emits native linker directives for `xkbcommon` (Wayland keymap/scancode input) and
//! `pangocairo-1.0` (SHM/offscreen lockscreen rendering).
//! Owns only static link declarations; performs no host-specific probing or runtime side effects.

fn main() {
    println!("cargo:rustc-link-lib=xkbcommon");
    println!("cargo:rustc-link-lib=pangocairo-1.0");
}
