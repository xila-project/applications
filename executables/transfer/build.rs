//! Rust target of this build, for the answer to `Describe`.

use std::env;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!(
        "cargo:rustc-env=XILA_TARGET={}",
        env::var("TARGET").unwrap()
    );
}
