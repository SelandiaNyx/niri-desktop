fn main() {
    println!("cargo:rustc-link-lib=pam");
    println!("cargo:rustc-link-lib=ddcutil");
    println!("cargo:rustc-link-lib=pulse");
    println!("cargo:rerun-if-changed=build.rs");
}
