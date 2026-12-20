//! Cargo build script for `selandia-stage`.
//!
//! Emits native linker directives strictly for `EGL`, `GLESv2`, and `wayland-egl`.
//! Optional runtime libraries (`libgbm.so.1`, `libpipewire-0.3.so.0`, `libpng16.so.16`,
//! `libwebp.so.7`) are loaded lazily via `dlopen` in `src/ffi/` so `selandia-stage` builds
//! and degrades gracefully on minimal Arch systems without hard-linking GTK, mpv, or pixbuf.

fn main() {
    println!("cargo:rustc-link-lib=EGL");
    println!("cargo:rustc-link-lib=GLESv2");
    println!("cargo:rustc-link-lib=wayland-egl");
    println!("cargo:rerun-if-changed=build.rs");
}
