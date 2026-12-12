//! Records the Rust target triple of the build.
//!
//! The installer compares it with the target of a native package. Cargo
//! provides the triple to build scripts only.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let target = std::env::var("TARGET").expect("Cargo sets TARGET for build scripts");
    println!("cargo:rustc-env=XILA_PACKAGE_RUNNING_TARGET={target}");
}
