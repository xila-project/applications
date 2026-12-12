fn main() {
    // The calculator parser's nesting limit needs 16 to 20 KiB of stack
    // (tested in executables/wasm/tests/calculator.rs), so it keeps 32 KiB.
    wasm_guest_build::run(64 * 1024, 32 * 1024);
}
