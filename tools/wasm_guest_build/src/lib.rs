use serde::Deserialize;
use std::{env, fs, path::PathBuf};

#[derive(Deserialize)]
struct ShortcutIcon {
    name: String,
    icon_string: String,
    icon_color: [u8; 3],
}

/// Sets the memory limits of a Wasm guest, from its own `build.rs`. Cargo reruns
/// it when this crate changes.
pub fn link(maximum_memory_bytes: usize, stack_size_bytes: usize) {
    assert!(
        stack_size_bytes > 0 && stack_size_bytes.is_multiple_of(16),
        "stack size ({stack_size_bytes} bytes) must be a nonzero multiple of 16"
    );
    assert!(
        stack_size_bytes < maximum_memory_bytes,
        "stack size ({stack_size_bytes} bytes) must be smaller than maximum memory ({maximum_memory_bytes} bytes)"
    );

    if env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        // Use 1-byte linear memory pages (custom page sizes proposal) so the initial memory is
        // exactly what the module needs instead of a multiple of 64 KiB.
        println!("cargo:rustc-link-arg-bins=--page-size=1");
        println!("cargo:rustc-link-arg-bins=--max-memory={maximum_memory_bytes}");
        // The stack is placed first in linear memory, so an overflow traps instead of corrupting
        // static data. Each guest sets its stack size in its own build script.
        println!("cargo:rustc-link-arg-bins=-zstack-size={stack_size_bytes}");
    }
}

/// Shared build script of the Wasm guest applications with a window. It sets the
/// memory limits and generates the constants of the shortcut.
pub fn run(maximum_memory_bytes: usize, stack_size_bytes: usize) {
    link(maximum_memory_bytes, stack_size_bytes);

    let shortcut =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("shortcuts/main.json");
    println!("cargo:rerun-if-changed={}", shortcut.display());
    let contents =
        fs::read(&shortcut).unwrap_or_else(|error| panic!("{}: {error}", shortcut.display()));
    let ShortcutIcon {
        name,
        icon_string,
        icon_color: [red, green, blue],
    } = serde_json::from_slice(&contents)
        .unwrap_or_else(|error| panic!("{}: {error}", shortcut.display()));
    assert!(
        !icon_string.as_bytes().contains(&0) && !name.as_bytes().contains(&0),
        "{}: shortcut text must not contain a NUL byte",
        shortcut.display()
    );

    let generated = format!(
        "const APPLICATION_NAME: &core::ffi::CStr = c{name:?};\n\
         const ICON_TEXT: &core::ffi::CStr = c{icon_string:?};\n\
         const ICON_COLOR: wasm::Color = wasm::Color {{ red: {red}, green: {green}, blue: {blue} }};\n"
    );
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("shortcut_icon.rs");
    fs::write(&output, generated).unwrap_or_else(|error| panic!("{}: {error}", output.display()));
}
