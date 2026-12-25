fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    wasm_guest_build::link(64 * 1024, 16 * 1024);
}
