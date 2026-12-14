fn main() {
    // The guest holds the tokenizer (about 10 KB), the story text, one logits buffer (2 KiB)
    // and one block of the model file at a time: the model itself stays in the device.
    wasm_guest_build::run(160 * 1024, 32 * 1024);
}
