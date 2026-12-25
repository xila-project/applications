//! Runs a guest and its server at the same time, on the loopback interface.

use core::time::Duration;
use embassy_futures::{
    join::join,
    select::{Either, select},
};
use xila::{
    executable::{self, Standard, build_crate},
    task::{self, TaskIdentifier},
};

const RUNNER: &str = "/applications/executables/wasm";
pub const GUEST: &str = "/guest.wasm";

/// Prepares an environment with the runner and the guest of `package`. The
/// caller mounts the network and its devices.
pub async fn prepare(package: &str) -> (Standard<'static>, TaskIdentifier) {
    let standard = testing::initialize(false, true).await;
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    let module = build_crate(package).unwrap();
    testing::load_file(context.virtual_file_system, module, GUEST)
        .await
        .unwrap();
    wasm::WasmExecutable::new(wasm::WasmiEngine::DEFAULT)
        .mount(context, task, RUNNER)
        .await
        .unwrap();
    (standard, task)
}

/// Runs the guest to its end. Returns its status.
async fn run_guest(standard: Standard<'static>, guest_arguments: &[&str]) -> isize {
    let context = standard.context;
    let arguments = ["--developer-mode", GUEST, "--"]
        .iter()
        .chain(guest_arguments)
        .map(|argument| String::from(*argument))
        .collect();
    executable::execute(context, RUNNER, arguments, standard, None)
        .await
        .unwrap()
        .join()
        .await
}

async fn with_limit<T>(future: impl Future<Output = T>) -> T {
    match select(future, task::sleep(Duration::from_secs(20))).await {
        Either::First(output) => output,
        Either::Second(()) => panic!("the test timed out"),
    }
}

/// Runs the guest and `server` to their ends. Returns the status of the guest.
pub async fn run(
    standard: Standard<'static>,
    guest_arguments: &[&str],
    server: impl Future<Output = ()>,
) -> isize {
    with_limit(join(run_guest(standard, guest_arguments), server))
        .await
        .0
}

/// Runs a guest that has no end, until `server` ends.
#[allow(dead_code, reason = "only the test of a service uses it")]
pub async fn run_until(
    standard: Standard<'static>,
    guest_arguments: &[&str],
    server: impl Future<Output = ()>,
) {
    let guest = run_guest(standard, guest_arguments);
    if let Either::First(status) = with_limit(select(guest, server)).await {
        panic!("the guest ended with the status {status}");
    }
}
