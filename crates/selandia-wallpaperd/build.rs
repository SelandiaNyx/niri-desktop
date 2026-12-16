//! Cargo build script for `selandia-wallpaperd`.
//!
//! Emits native linker directives for `mpv`, `EGL`, `GLESv2`, `wayland-egl`, `gdk_pixbuf-2.0`,
//! `gobject-2.0`, and `glib-2.0`, tracking `build.rs` for rebuilds.
//! Owns only static link declarations; performs no host-specific probing or runtime side effects.

fn main() {
    println!("cargo:rustc-link-lib=mpv");
    println!("cargo:rustc-link-lib=EGL");
    println!("cargo:rustc-link-lib=GLESv2");
    println!("cargo:rustc-link-lib=wayland-egl");
    println!("cargo:rustc-link-lib=gdk_pixbuf-2.0");
    println!("cargo:rustc-link-lib=gobject-2.0");
    println!("cargo:rustc-link-lib=glib-2.0");
    println!("cargo:rerun-if-changed=build.rs");
}
