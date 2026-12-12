#![cfg(feature = "engine_wasmi")]
testing_support::instantiate_global_allocator!();

use xila::task;
use xila::{
    executable::{self, Standard},
    file_system::AccessFlags,
    virtual_file_system::File,
};

async fn execute(standard: &Standard<'static>, arguments: Vec<String>) -> isize {
    executable::execute(
        standard.context,
        "/applications/executables/wasm",
        arguments,
        standard.duplicate().await.unwrap(),
        None,
    )
    .await
    .unwrap()
    .join()
    .await
}

#[task::test]
async fn wasm_runs_only_start_and_rejects_legacy_install_mode() {
    let standard = testing::initialize(false, false).await;
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    wasm::WasmExecutable::new(wasm::WasmiEngine::DEFAULT)
        .mount(context, task, "/applications/executables/wasm")
        .await
        .unwrap();

    // __install may exist in an old third-party binary, but must never run.
    let binary = wat::parse_str(
        r#"(module
          (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
          (func (export "_start") i32.const 0 call $exit)
          (func (export "__install") i32.const 7 call $exit))"#,
    )
    .unwrap();
    let path = "/applications/executables/start-only-fixture.wasm";
    File::write_to_path(context.virtual_file_system, task, path, &binary)
        .await
        .unwrap();

    assert_eq!(
        execute(&standard, vec!["--developer-mode".into(), path.into()]).await,
        0
    );
    assert_eq!(
        execute(
            &standard,
            vec!["--developer-mode".into(), "--install".into(), path.into()]
        )
        .await,
        -1
    );
}

/// A released guest traps on panic without a message of its own, so the
/// runner's report is the only diagnostic.
#[task::test]
async fn wasm_reports_a_guest_trap_on_standard_error() {
    let standard = testing::initialize(false, false).await;
    let context = standard.context;
    let virtual_file_system = context.virtual_file_system;
    let task = context.task_manager.get_current_task_identifier().await;
    wasm::WasmExecutable::new(wasm::WasmiEngine::DEFAULT)
        .mount(context, task, "/applications/executables/wasm")
        .await
        .unwrap();

    let binary = wat::parse_str(r#"(module (func (export "_start") unreachable))"#).unwrap();
    let path = "/applications/executables/trap-fixture.wasm";
    File::write_to_path(virtual_file_system, task, path, &binary)
        .await
        .unwrap();

    let errors = "/trap-fixture-errors";
    File::write_to_path(virtual_file_system, task, errors, b"")
        .await
        .unwrap();
    let mut streams = standard.duplicate().await.unwrap();
    let error_file = File::open(virtual_file_system, task, errors, AccessFlags::Write.into())
        .await
        .unwrap();
    core::mem::replace(&mut streams.standard_error, error_file)
        .close(virtual_file_system)
        .await
        .unwrap();

    assert_eq!(
        execute(&streams, vec!["--developer-mode".into(), path.into()]).await,
        -1
    );
    // The file system commits the report when the last handle closes.
    streams.close(virtual_file_system).await.unwrap();

    let mut report = Vec::new();
    File::read_from_path(virtual_file_system, task, errors, &mut report)
        .await
        .unwrap();
    let report = String::from_utf8(report).unwrap();
    assert!(report.contains("UnreachableCodeReached"), "{report:?}");
}

/// Runs `text` with both translation modes and several slice sizes, and
/// checks the exit code of the guest.
async fn run_in_small_slices(name: &str, text: String, exit_code: isize) {
    let standard = testing::initialize(false, false).await;
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    wasm::WasmExecutable::new(wasm::WasmiEngine::DEFAULT)
        .mount(context, task, "/applications/executables/wasm")
        .await
        .unwrap();

    let binary = wat::parse_str(text).unwrap();
    let path = format!("/applications/executables/{name}.wasm");
    File::write_to_path(context.virtual_file_system, task, path.as_str(), &binary)
        .await
        .unwrap();

    for translation in ["eager", "lazy"] {
        for limit in ["1", "10", "100000"] {
            let arguments = vec![
                "--developer-mode".into(),
                "--translation".into(),
                translation.into(),
                "--instruction-limit".into(),
                limit.into(),
                path.clone(),
            ];
            assert_eq!(
                execute(&standard, arguments).await,
                // `executable::execute` reports a guest's exit code negated.
                -exit_code,
                "{name}: {translation} translation with a slice of {limit} instructions"
            );
        }
    }
}

/// A guest whose entry point changes state, then calls a function far larger
/// than one execution slice. With lazy translation that callee is translated
/// mid-run: the slice ends inside the translation, and the guest must resume
/// after the refuel with the state it had.
#[task::test]
async fn lazy_translation_of_a_large_callee_survives_small_slices() {
    let body = "i32.const 1 drop ".repeat(4000);
    run_in_small_slices(
        "large-callee-fixture",
        format!(
            r#"(module
              (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
              (global $seen (mut i32) (i32.const 0))
              (func $large (result i32) {body} i32.const 5)
              (func (export "_start")
                (global.set $seen (i32.add (global.get $seen) (i32.const 1)))
                (call $large)
                (global.get $seen)
                i32.add
                call $exit))"#
        ),
        6,
    )
    .await;
}

/// A guest whose entry function is itself far larger than one execution
/// slice. Its translation is the first thing that runs, before the guest has
/// a call to pause.
#[task::test]
async fn lazy_translation_of_a_large_entry_function_survives_small_slices() {
    let body = "i32.const 1 drop ".repeat(4000);
    run_in_small_slices(
        "large-entry-fixture",
        format!(
            r#"(module
              (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
              (func (export "_start") {body} i32.const 7 call $exit))"#
        ),
        7,
    )
    .await;
}
