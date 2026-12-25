//! Runs a guest and its server at the same time, on the loopback interface.

use core::time::Duration;
use embassy_futures::{
    join::join,
    select::{Either, select},
};
use xila::{
    executable::{self, Standard, build_crate},
    file_system::StateFlags,
    task::{self, TaskIdentifier},
    virtual_file_system::File,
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

/// Replaces the standard error of the guest with a pipe. Returns its reader.
#[allow(dead_code, reason = "only the test of a service uses it")]
pub async fn read_errors(standard: &mut Standard<'static>) -> File<'static> {
    let file_system = standard.context.virtual_file_system;
    let pipe = File::create_unnamed_pipe(file_system, 4096, StateFlags::empty());
    let (reader, writer) = pipe.await.unwrap();
    core::mem::replace(&mut standard.standard_error, writer)
        .close(file_system)
        .await
        .unwrap();
    reader
}

/// Reads the standard error of a service until it contains `text`.
#[allow(dead_code, reason = "only the test of a service uses it")]
pub async fn expect_error(errors: &mut File<'static>, text: &str) {
    let mut messages = Vec::new();
    while !String::from_utf8_lossy(&messages).contains(text) {
        let mut buffer = [0; 256];
        let count = errors.read(&mut buffer).await.unwrap();
        assert_ne!(count, 0, "the service closed its standard error");
        messages.extend_from_slice(&buffer[..count]);
    }
}
