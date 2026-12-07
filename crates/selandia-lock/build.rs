fn main() {
    println!("cargo:rustc-link-lib=xkbcommon");
    println!("cargo:rustc-link-lib=pangocairo-1.0");
}
