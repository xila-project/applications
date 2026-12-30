//! The C headers of the guest API are generated from the declaration that
//! generates the call table of the host, and committed so that a C program
//! needs no Rust. This test generates them again and fails when a committed
//! file differs. `XILA_UPDATE_HEADER=1` writes them.
#![cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]

use graphics_bindgen::{EVENT_CODE_SOURCE, abi, enumeration, guest, guest_constants};
use quote::ToTokens;
use std::{fs, path::Path};

/// The C types, constants and records of `sources`, then `declarations`.
fn header(
    name: &str,
    sources: &[&str],
    prefix: &str,
    constant_prefix: &str,
    include: Vec<String>,
    declarations: String,
) -> String {
    let directory = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    fs::create_dir_all(&directory).unwrap();
    let mut builder = cbindgen::Builder::new().with_config(cbindgen::Config {
        language: cbindgen::Language::C,
        cpp_compat: true,
        pragma_once: true,
        header: Some("/* Generated from the host interface of Xila. Do not edit. */".into()),
        trailer: Some(declarations),
        no_includes: true,
        sys_includes: ["stdbool.h", "stddef.h", "stdint.h"].map(Into::into).into(),
        usize_is_size_t: true,
        export: cbindgen::ExportConfig {
            prefix: Some(prefix.into()),
            rename: guest::c_constant_names(constant_prefix, sources),
            renaming_overrides_prefixing: true,
            include,
            exclude: vec!["xila_graphics_call".into()],
            ..Default::default()
        },
        enumeration: cbindgen::EnumConfig {
            rename_variants: cbindgen::RenameRule::QualifiedScreamingSnakeCase,
            ..Default::default()
        },
        ..Default::default()
    });
    for (index, source) in sources.iter().enumerate() {
        let path = directory.join(format!("{index}.rs"));
        fs::write(&path, source).unwrap();
        builder = builder.with_src(path);
    }
    let mut output = Vec::new();
    builder.generate().unwrap().write(&mut output);
    String::from_utf8(output).unwrap()
}

fn graphics() -> String {
    let bindings = lvgl_rust_sys::_bindgen_raw_src();
    let catalog = abi::catalog(bindings).unwrap();
    let registry = abi::registry(&catalog).unwrap();
    let calls = guest::calls(&registry);
    // The last token of a guest type is its name, also behind a pointer.
    let types = calls
        .iter()
        .flat_map(|call| {
            call.inputs
                .iter()
                .map(|input| &input.ty)
                .chain(&call.output)
        })
        .map(|ty| ty.to_token_stream().into_iter().last().unwrap().to_string());
    let include = ["FunctionCall", "EventCode", "AbiInformation", "EventRecord"]
        .map(String::from)
        .into_iter()
        .chain(types)
        .collect();
    header(
        "graphics",
        &[
            guest::TYPES_SOURCE,
            &enumeration::generate_calls(registry.calls()).to_string(),
            &guest_constants::generate(bindings).unwrap().to_string(),
            EVENT_CODE_SOURCE,
            include_str!("../src/guest/graphics/prelude.rs"),
        ],
        guest::C_PREFIX,
        guest::C_CONSTANT_PREFIX,
        include,
        include_str!("c_headers/graphics.h").to_string()
            + &guest::c_definitions(&calls, "NULL")
                .replace("\nint32_t xila_", "\nstatic inline int32_t xila_"),
    )
}

fn task_metrics() -> String {
    header(
        "task_metrics",
        &[xila_task_metrics::C_BINDINGS_SOURCE],
        "XilaTaskMetrics",
        "XILA_TASK_METRICS_",
        ["SnapshotHeader", "ExecutorRecord", "TaskRecord"]
            .map(String::from)
            .into(),
        include_str!("c_headers/task_metrics.h").to_string(),
    )
}

#[test]
fn committed_headers_are_current() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("include");
    for (name, generated) in [
        ("xila/graphics.h", graphics()),
        ("xila/task_metrics.h", task_metrics()),
    ] {
        let committed = directory.join(name);
        if std::env::var_os("XILA_UPDATE_HEADER").is_some() {
            fs::write(&committed, &generated).unwrap();
        }
        assert!(
            fs::read_to_string(&committed).is_ok_and(|text| text == generated),
            "{} differs from the host; write it with XILA_UPDATE_HEADER=1",
            committed.display()
        );
    }
}
