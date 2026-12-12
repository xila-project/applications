#![cfg(feature = "engine_wasmi")]
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[cfg(feature = "engine_wasmi")]
use xila::task;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[cfg(feature = "engine_wasmi")]
#[task::test]
#[ignore = "The guest's stdin test requires interactive input"]
async fn main() {
    testing_support::instantiate_global_allocator!();

    extern crate alloc;

    use command_line_shell::ShellExecutable;

    use xila::executable::{build_crate, mount_executables};
    use xila::file_system::Path;
    use xila::log;
    use xila::virtual_file_system::File;

    let standard = testing::initialize(false, false).await;
    let context = standard.context;
    let virtual_file_system = context.virtual_file_system;
    let task = context.task_manager.get_current_task_identifier().await;

    let binary_path = build_crate("xila-wasm-wasm-test").unwrap();
    testing::load_file(virtual_file_system, binary_path, "/test_wasm.wasm")
        .await
        .unwrap();

    wasm::WasmExecutable::new(wasm::WasmiEngine::DEFAULT)
        .mount(context, task, "/applications/executables/wasm")
        .await
        .unwrap();
    mount_executables!(
        context,
        virtual_file_system,
        task,
        &[(
            "/applications/executables/command_line_shell",
            ShellExecutable
        ),]
    )
    .await
    .unwrap();

    log::information!("Executing Wasmi test...");

    let result = executable::execute(
        context,
        "/applications/executables/wasm",
        vec![
            "--developer-mode".to_string(),
            "/test_wasm.wasm".to_string(),
        ],
        standard,
        None,
    )
    .await
    .unwrap()
    .join()
    .await;

    assert!(result == 0);

    let mut contents = Vec::new();
    File::read_from_path(
        virtual_file_system,
        task,
        &Path::new("/test.txt"),
        &mut contents,
    )
    .await
    .unwrap();
    assert_eq!(contents, b"Hello World from WASM!");
}
