#![cfg(all(
    feature = "engine_wasmi",
    feature = "engine_wamr",
    feature = "graphics",
    feature = "memory_32",
    not(feature = "memory_64")
))]
//! Starts the module of each WebAssembly package on both engines.
//!
//! The list comes from the manifests in `packaging/`, so a new package needs no
//! change here. A package keeps its import names after its build
//! (documentation/decisions/0091), so a module that this host cannot link must
//! fail before its release. Only `ci:test-released-guests` enables both engines.

#[path = "support/applications.rs"]
mod applications;
#[path = "support/graphics.rs"]
mod support;

testing_support::instantiate_global_allocator!();

use core::time::Duration;
use xila::{
    executable::{self, Standard},
    file_system::{AccessFlags, CreateFlags, Flags},
    graphics::{Manager, lvgl},
    task,
    virtual_file_system::File,
};

const RUNNERS: [&str; 2] = [
    "/applications/executables/wasmi",
    "/applications/executables/wamr",
];

/// The module of each WebAssembly package, and whether it opens a window. Only
/// a service has no icon: `tools/validate_manifests.py` checks this.
fn packages() -> Vec<(String, bool)> {
    let directory = concat!(env!("CARGO_MANIFEST_DIR"), "/../../packaging");
    let mut packages = Vec::new();
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        let source = std::fs::read_to_string(&path).unwrap();
        let manifest: serde_json::Value = serde_json::from_str(&source).unwrap();
        if manifest["target"]
            .as_str()
            .is_some_and(|target| target.starts_with("wasm32-"))
        {
            let module = path.file_stem().unwrap().to_str().unwrap().to_owned();
            packages.push((module, manifest["presentation"]["icon"].is_string()));
        }
    }
    packages.sort();
    assert!(!packages.is_empty(), "no WebAssembly package");
    packages
}

/// Starts the module at `path` and waits for its end. A module with a window
/// gets a close request when the window has content.
async fn start(
    standard: &Standard<'static>,
    manager: &Manager,
    runner: &str,
    path: &str,
    has_window: bool,
) -> Result<(), String> {
    let context = standard.context;
    let vfs = context.virtual_file_system;
    let task = context.task_manager.get_current_task_identifier().await;
    let errors = "/guest_errors";
    let flags = Flags::new(AccessFlags::Write, Some(CreateFlags::CREATE_TRUNCATE), None);
    let error_file = File::open(vfs, task, errors, flags).await.unwrap();
    let mut streams = standard.duplicate().await.unwrap();
    core::mem::replace(&mut streams.standard_error, error_file)
        .close(vfs)
        .await
        .unwrap();
    let guest = executable::execute(
        context,
        runner,
        vec!["--developer-mode".into(), path.into()],
        streams,
        None,
    )
    .await
    .unwrap();

    let mut is_shown = false;
    for _ in 0..4000 {
        if guest.is_finished() {
            let status = guest.join().await;
            let mut report = Vec::new();
            File::read_from_path(vfs, task, errors, &mut report)
                .await
                .unwrap();
            let report = String::from_utf8_lossy(&report);
            // A service without a configuration ends with its own message. The
            // messages of the runner have one of these two prefixes.
            let is_refused = report.starts_with("Error: ") || report.starts_with("wasm: ");
            let is_complete = !has_window || (is_shown && status == 0);
            return if is_refused || !is_complete {
                Err(format!(
                    "{runner} {path}: status {status}, window {is_shown}, {report:?}"
                ))
            } else {
                Ok(())
            };
        }
        if has_window && !is_shown {
            is_shown = manager
                .with_lvgl(|access| {
                    if manager.get_window_count(access)? == 0 {
                        return Ok(false);
                    }
                    let window = manager.get_window_identifier(access, 0)?;
                    // SAFETY: this session holds the graphics lock from the
                    // lookup to the last use of the window.
                    if unsafe { lvgl::lv_obj_get_child_count(window as *mut lvgl::lv_obj_t) } == 0 {
                        return Ok(false);
                    }
                    manager.send_window_close_request(access, window)?;
                    Ok(true)
                })
                .await
                .unwrap();
        }
        task::sleep(Duration::from_millis(5)).await;
    }
    Err(format!("{runner} {path}: no end, window {is_shown}"))
}

/// A module that imports one function with the type of `graphics_call`.
fn module_with_import(module: &str, name: &str) -> Vec<u8> {
    wat::parse_str(format!(
        r#"(module
          (import "{module}" "{name}"
            (func (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32) (result i32)))
          (memory (export "memory") 1)
          (func (export "_start")))"#
    ))
    .unwrap()
}

#[task::test]
async fn each_packaged_application_starts_on_both_engines() {
    let mut standard = testing::initialize(false, false).await;
    let manager = support::manager().await;
    standard.context = support::context(&standard, Some(manager));
    let context = standard.context;
    let vfs = context.virtual_file_system;
    let task = context.task_manager.get_current_task_identifier().await;
    wasm::WasmExecutable::new(wasm::WasmiEngine::DEFAULT)
        .mount(context, task, RUNNERS[0])
        .await
        .unwrap();
    wasm::WasmExecutable::new(wasm::WamrEngine::DEFAULT)
        .mount(context, task, RUNNERS[1])
        .await
        .unwrap();

    // The host refuses the import module of the packages before decision 0091.
    let path = "/applications/executables/imports.wasm";
    for (module, name, is_known) in [
        ("xila_v1", "graphics_call", true),
        ("host", "xila_graphics_call_retry", false),
    ] {
        File::write_to_path(vfs, task, path, &module_with_import(module, name))
            .await
            .unwrap();
        for runner in RUNNERS {
            let result = start(&standard, manager, runner, path, false).await;
            assert_eq!(result.is_ok(), is_known, "{module}: {result:?}");
        }
    }

    let mut failures = Vec::new();
    for (module, has_window) in packages() {
        let binary = applications::build(&format!("xila-{}", module.replace('_', "-"))).unwrap();
        let path = format!("/applications/executables/{module}.wasm");
        testing::load_file(vfs, binary, path.as_str())
            .await
            .unwrap();
        for runner in RUNNERS {
            failures.extend(
                start(&standard, manager, runner, &path, has_window)
                    .await
                    .err(),
            );
        }
        // The file system of the test does not have room for all the modules.
        vfs.remove(task, path.as_str()).await.unwrap();
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
