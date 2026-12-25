use std::path::Path;

use graphics_bindgen::{enumeration, guest, guest_constants, registry::GraphicsRegistry};
use quote::quote;

use crate::utilities::file::write_generated_rust;

pub fn generate(output_path: &Path, registry: &GraphicsRegistry<'_>, bindings: &str) {
    let calls = guest::calls(registry);
    let enumeration = enumeration::generate_calls(registry.calls());
    let constants = guest_constants::generate(bindings).expect("invalid guest constants");
    let enumeration_path = output_path.join("enumeration.generated.rs");
    write_generated_rust(&enumeration_path, quote! { #enumeration #constants });

    let types_path = output_path.join("types.generated.rs");
    std::fs::write(&types_path, guest::TYPES_SOURCE).expect("failed to write guest types");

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

    #[cfg(feature = "c_bindings")]
    generate_c(output_path, &enumeration_path, &types_path, &calls);
}

#[cfg(feature = "c_bindings")]
fn generate_c(
    output_path: &Path,
    enumeration_path: &Path,
    types_path: &Path,
    calls: &[guest::GuestCall],
) {
    let functions = calls.iter().map(|call| {
        let function = call.c_function();
        let variant = &call.variant;
        let mut parameters: Vec<_> = call
            .inputs
            .iter()
            .map(|input| {
                let (name, ty) = (&input.name, &input.ty);
                quote! { #name: #ty }
            })
            .collect();
        let words = call.inputs.iter().map(|input| {
            let name = &input.name;
            match input.word {
                guest::Word::Bytes => quote! { as_usize(#name) },
                guest::Word::Number if input.ty == syn::parse_quote!(usize) => quote! { #name },
                guest::Word::Number => quote! { #name as usize },
            }
        });
        let result = match &call.output {
            Some(ty) => {
                parameters.push(quote! { __result_pointer: *mut #ty });
                quote! { __result_pointer.cast() }
            }
            None => quote! { core::ptr::null_mut() },
        };
        quote! {
            #[unsafe(no_mangle)]
            pub extern "C" fn #function(#(#parameters),*) -> i32 {
                unsafe { call_raw(FunctionCall::#variant, &[#(#words),*], #result) }
            }
        }
    });
    let functions_path = output_path.join("c_functions.generated.rs");
    write_generated_rust(
        &functions_path,
        quote! {
            use crate::prelude::*;
            use super::prelude::call_raw;
            #(#functions)*
        },
    );

    let configuration = cbindgen::Config {
        language: cbindgen::Language::C,
        include_guard: Some("__XILA_GRAPHICS_GENERATED_H_INCLUDED".into()),
        sys_includes: vec!["stdarg.h".into(), "stdbool.h".into(), "stdint.h".into()],
        includes: vec!["xila_task_metrics.h".into()],
        no_includes: true,
        export: cbindgen::ExportConfig {
            prefix: Some(guest::C_PREFIX.into()),
            include: ["EventCode", "AbiInformation", "EventRecord"]
                .map(str::to_owned)
                .into(),
            ..Default::default()
        },
        enumeration: cbindgen::EnumConfig {
            rename_variants: cbindgen::RenameRule::QualifiedScreamingSnakeCase,
            ..Default::default()
        },
        ..Default::default()
    };

    cbindgen::Builder::new()
        // Read the generated sources directly so host features stay disabled.
        .with_src(functions_path)
        .with_src(enumeration_path)
        .with_src(output_path.join("event_code.rs"))
        .with_src(types_path)
        .with_src(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/guest/graphics/prelude.rs"))
        .with_config(configuration)
        .generate()
        .expect("failed to generate xila_graphics.h")
        .write_to_file(output_path.join("xila_graphics.h"));

    generate_task_metrics_header(output_path);

    println!("cargo:rerun-if-env-changed=XILA_CHECK_WASM_GRAPHICS_HEADER");
    if std::env::var_os("XILA_CHECK_WASM_GRAPHICS_HEADER").is_some() {
        let test = "tests/graphics_header.c";
        println!("cargo:rerun-if-changed={test}");
        for target in ["--target=wasm32", "--target=wasm64"] {
            let status = std::process::Command::new("clang")
                .args([
                    target,
                    "-ffreestanding",
                    "-std=c11",
                    "-Werror",
                    "-fsyntax-only",
                    "-I",
                ])
                .arg(output_path)
                .arg(test)
                .status()
                .expect("failed to run Clang for the Wasm guest header check");
            assert!(
                status.success(),
                "Wasm guest header check failed for {target}"
            );
        }
    }
}

#[cfg(feature = "c_bindings")]
fn generate_task_metrics_header(output_path: &Path) {
    let source = output_path.join("task_metrics_records.rs");
    std::fs::write(&source, xila_task_metrics::C_BINDINGS_SOURCE)
        .expect("failed to write the task metrics record source");
    let declarations = "build/task_metrics.h";
    println!("cargo:rerun-if-changed={declarations}");
    let configuration = cbindgen::Config {
        language: cbindgen::Language::C,
        include_guard: Some("XILA_TASK_METRICS_H_INCLUDED".into()),
        no_includes: true,
        sys_includes: vec!["stddef.h".into(), "stdint.h".into()],
        export: cbindgen::ExportConfig {
            prefix: Some("XilaTaskMetrics".into()),
            include: vec![
                "SnapshotHeader".into(),
                "ExecutorRecord".into(),
                "TaskRecord".into(),
            ],
            ..Default::default()
        },
        ..Default::default()
    };
    let bindings = cbindgen::Builder::new()
        .with_src(source)
        .with_config(configuration)
        .generate()
        .expect("failed to generate task metrics records");
    let mut header = Vec::new();
    bindings.write(&mut header);
    // Keep the import and layout checks inside the generated include guard.
    let header = String::from_utf8(header).expect("invalid C header encoding");
    let end = header
        .rfind("#endif")
        .expect("missing C header include guard");
    let declarations = std::fs::read_to_string(declarations)
        .expect("failed to read the task metrics declarations");
    std::fs::write(
        output_path.join("xila_task_metrics.h"),
        format!("{}\n{declarations}\n{}", &header[..end], &header[end..]),
    )
    .expect("failed to write xila_task_metrics.h");
}
