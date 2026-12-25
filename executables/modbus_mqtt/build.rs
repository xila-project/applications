fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // The largest configuration needs 56,547 bytes in the released module, and
    // 67,086 bytes in a build with panic messages.
    wasm_guest_build::link(68 * 1024, 16 * 1024);
}
