//! Cargo build script for `niridesk-backdrop`.
//!
//! Emits the native linker directive for `pangocairo-1.0` used by `text_and_badges.rs`
//! (zero GTK4/GDK4/libadwaita linkage).

fn main() {
    println!("cargo:rustc-link-lib=pangocairo-1.0");
}
