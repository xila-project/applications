use std::path::Path;

use graphics_bindgen::{enumeration, guest, guest_constants, registry::GraphicsRegistry};
use quote::quote;

use crate::utilities::file::write_generated_rust;

pub fn generate(output_path: &Path, registry: &GraphicsRegistry<'_>, bindings: &str) {
    let calls = guest::calls(registry);
    let enumeration = enumeration::generate_calls(registry.calls());
    let constants = guest_constants::generate(bindings).expect("invalid guest constants");
    write_generated_rust(
        &output_path.join("enumeration.generated.rs"),
        quote! { #enumeration #constants },
    );

    std::fs::write(output_path.join("types.generated.rs"), guest::TYPES_SOURCE)
        .expect("failed to write guest types");

    // Core's safety comments also name the native transport.
    const NATIVE_SAFETY: &str =
        "Pointers must be valid for the call, and the call must run in a native process.";
    const WASM_SAFETY: &str = "Pointers must be valid for the call.";
    let functions = guest::rust_functions(&calls).to_string();
    assert!(
        functions.contains(NATIVE_SAFETY),
        "Core safety comment wording changed; update NATIVE_SAFETY in build/guest.rs"
    );
    let functions = functions.replace(NATIVE_SAFETY, WASM_SAFETY);
    write_generated_rust(
        &output_path.join("functions.generated.rs"),
        format!("use crate::prelude::*; use super::prelude::call; {functions}"),
    );
}
