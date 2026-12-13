fn main() {
    println!("cargo:rustc-link-lib=pangocairo-1.0");
    println!("cargo:rerun-if-changed=build.rs");
}
