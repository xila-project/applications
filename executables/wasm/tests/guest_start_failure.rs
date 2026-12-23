#![cfg(all(feature = "engine_wasmi", feature = "graphics"))]
//! A guest that cannot open its interface reports the graphics error and exits
//! with status 1. A panic would end a released guest in a trap without a
//! message (documentation/decisions/0036).
//!
//! The runner has no graphics here, so the first graphics call of each guest
//! fails, as it does when the host has not enough memory.

#[path = "support/applications.rs"]
mod applications;
testing_support::instantiate_global_allocator!();

use xila::{executable, file_system::AccessFlags, task, virtual_file_system::File};

/// Starts `guest` without graphics and checks its report on standard error.
async fn check_report(guest: &str, expected: &str) {
    let mut streams = testing::initialize(false, false).await;
    let context = streams.context;
    let virtual_file_system = context.virtual_file_system;
    let task = context.task_manager.get_current_task_identifier().await;
    wasm::WasmExecutable::new(wasm::WasmiEngine::DEFAULT)
        .mount(context, task, "/applications/executables/wasm")
        .await
        .unwrap();
    let path = "/applications/executables/guest.wasm";
    testing::load_file(
        virtual_file_system,
        applications::build(guest).unwrap(),
        path,
    )
    .await
    .unwrap();

    let errors = "/guest-errors";
    File::write_to_path(virtual_file_system, task, errors, b"")
        .await
        .unwrap();
    let error_file = File::open(virtual_file_system, task, errors, AccessFlags::Write.into())
        .await
        .unwrap();
    core::mem::replace(&mut streams.standard_error, error_file)
        .close(virtual_file_system)
        .await
        .unwrap();

    let status = executable::execute(
        context,
        "/applications/executables/wasm",
        vec!["--developer-mode".into(), path.into()],
        streams,
        None,
    )
    .await
    .unwrap()
    .join()
    .await;

    let mut report = Vec::new();
    File::read_from_path(virtual_file_system, task, errors, &mut report)
        .await
        .unwrap();
    let report = String::from_utf8(report).unwrap();
    assert!(report.starts_with(expected), "{report:?}");
    assert!(!report.contains("TrapCode"), "{report:?}");
    // `executable::execute` reports a guest's exit code negated.
    assert_eq!(status, -1);
}

#[task::test]
async fn calculator_reports_a_failed_start() {
    check_report("xila-calculator", "Calculator graphics error: ").await;
}

#[task::test]
async fn synth_reports_a_failed_start() {
    check_report("xila-synth", "Synth graphics error: ").await;
}

#[task::test]
async fn weather_reports_a_failed_start() {
    check_report("xila-weather", "Weather graphics error: ").await;
}
