#![cfg(all(
    feature = "engine_wasmi",
    feature = "engine_wamr",
    not(feature = "memory_64"),
    target_os = "linux"
))]
#![allow(clippy::disallowed_types, reason = "host-only test")]

use core::{
    num::NonZeroU32,
    task::{Context, Poll},
};
use std::sync::Mutex;
use wasm::{Engine, WamrEngine, WasmExecutable, WasmiEngine};
use xila::{
    executable::{self, Standard},
    file_system::{
        AccessFlags, DirectBaseOperations, DirectCharacterDevice, MountOperations, Permissions,
        Size,
    },
    task::{self, signal::Signal},
    users::{GroupIdentifier, UserIdentifier},
    virtual_file_system::File,
};

testing_support::instantiate_global_allocator!();

static OUTPUT: Mutex<Vec<u8>> = Mutex::new(Vec::new());

struct OutputDevice;

impl MountOperations for OutputDevice {}
impl DirectCharacterDevice for OutputDevice {}

impl DirectBaseOperations for OutputDevice {
    fn read(
        &self,
        _: &mut Context<'_>,
        _: &mut [u8],
        _: Size,
    ) -> Poll<xila::io_error::Result<usize>> {
        Poll::Ready(Err(xila::io_error::Kind::Unsupported))
    }

    fn write(
        &self,
        _: &mut Context<'_>,
        buffer: &[u8],
        _: Size,
    ) -> Poll<xila::io_error::Result<usize>> {
        OUTPUT.lock().unwrap().extend_from_slice(buffer);
        Poll::Ready(Ok(buffer.len()))
    }
}

#[task::test]
async fn both_engines_write_output_exit_trap_and_stop() {
    let standard = testing::initialize(false, false).await;
    let context = standard.context;
    let manager = context.task_manager;
    let task = manager.get_current_task_identifier().await;
    let filesystem = context.virtual_file_system;
    filesystem
        .mount_character_device(task, "/output", OutputDevice)
        .await
        .unwrap();

    for (name, instructions) in [
        ("exit", "(call $exit (i32.const 23))"),
        ("trap", "unreachable"),
        ("stop", "(loop $forever (br $forever))"),
    ] {
        let source = wat::parse_str(format!(
            r#"(module
                (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
                (import "wasi_snapshot_preview1" "fd_write" (func $write (param i32 i32 i32 i32) (result i32)))
                (memory (export "memory") 1 1)
                (data (i32.const 8) "\20\00\00\00\05\00\00\00")
                (data (i32.const 32) "hello")
                (func (export "_start") (local $counter i32)
                    (loop $count
                        (local.set $counter (i32.add (local.get $counter) (i32.const 1)))
                        (br_if $count (i32.lt_u (local.get $counter) (i32.const 200))))
                    (if (call $write (i32.const 1) (i32.const 8) (i32.const 1) (i32.const 16))
                        (then (call $exit (i32.const 90))))
                    (if (i32.ne (i32.load (i32.const 16)) (i32.const 5))
                        (then (call $exit (i32.const 91))))
                    {instructions}))"#,
        ))
        .unwrap();
        File::write_to_path(filesystem, task, format!("/{name}.wasm").as_str(), &source)
            .await
            .unwrap();
    }

    let instruction_limit = NonZeroU32::new(32).unwrap();
    check_engine(
        &standard,
        WasmiEngine {
            instruction_limit,
            ..WasmiEngine::DEFAULT
        },
        "/wasmi",
    )
    .await;
    check_engine(
        &standard,
        WamrEngine {
            instruction_limit,
            ..WamrEngine::DEFAULT
        },
        "/wamr",
    )
    .await;
}

async fn check_engine(standard: &Standard<'static>, engine: impl Engine, path: &str) {
    let context = standard.context;
    let manager = context.task_manager;
    let task = manager.get_current_task_identifier().await;
    let filesystem = context.virtual_file_system;
    let runner = WasmExecutable::new(engine);
    runner.mount(context, task, path).await.unwrap();

    let mut error_output = Vec::new();
    for (name, status) in [("exit", -23), ("trap", -1), ("stop", -1)] {
        let mut streams = standard.duplicate().await.unwrap();
        OUTPUT.lock().unwrap().clear();
        File::write_to_path(filesystem, task, "/error", b"")
            .await
            .unwrap();
        streams.standard_out = File::open(filesystem, task, "/output", AccessFlags::Write.into())
            .await
            .unwrap();
        streams.standard_error = File::open(filesystem, task, "/error", AccessFlags::Write.into())
            .await
            .unwrap();
        let arguments = vec!["--developer-mode".into(), format!("/{name}.wasm")];

        if name == "stop" {
            let (handle, guest) = manager
                .spawn(task, "Parity guest", None, move |_| async move {
                    runner.execute(streams, arguments, Default::default()).await
                })
                .await
                .unwrap();
            // Wait for output so the signal reaches a guest that has started.
            embassy_time::with_timeout(embassy_time::Duration::from_secs(5), async {
                loop {
                    if !OUTPUT.lock().unwrap().is_empty() || handle.is_finished() {
                        break;
                    }
                    xila::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            assert!(!handle.is_finished(), "{path} exited before the interrupt");
            manager.send_signal(guest, Signal::Interrupt).unwrap();
            let result =
                embassy_time::with_timeout(embassy_time::Duration::from_secs(5), handle.join())
                    .await
                    .unwrap();
            assert_eq!(result.unwrap_err().get(), 1, "{path} {name}");
        } else {
            let handle = executable::execute(context, path, arguments, streams, None)
                .await
                .unwrap();
            assert_eq!(handle.join().await, status, "{path} {name}");
        }
        assert_eq!(*OUTPUT.lock().unwrap(), b"hello", "{path} {name}");

        File::read_from_path(filesystem, task, "/error", &mut error_output)
            .await
            .unwrap();
        if name == "trap" {
            let error = String::from_utf8_lossy(&error_output);
            assert!(
                error.to_ascii_lowercase().contains("unreachable"),
                "{path}: {error}"
            );
        } else {
            assert!(error_output.is_empty(), "{path} {name}");
        }
    }
}

#[task::test]
async fn both_engines_enforce_file_permissions_for_an_ordinary_user() {
    let standard = testing::initialize(false, false).await;
    let context = standard.context;
    let manager = context.task_manager;
    let parent = manager.get_current_task_identifier().await;
    manager.set_user(parent, UserIdentifier::ROOT).unwrap();
    manager.set_group(parent, GroupIdentifier::ROOT).unwrap();
    let filesystem = context.virtual_file_system;

    filesystem
        .create_directory(parent, &"/files")
        .await
        .unwrap();
    for (path, mode) in [
        ("/files", 0o755),
        ("/files/public", 0o644),
        ("/files/private", 0o600),
    ] {
        if path != "/files" {
            File::write_to_path(filesystem, parent, path, b"data")
                .await
                .unwrap();
        }
        filesystem
            .set_permissions(parent, path, Permissions::from_octal(mode).unwrap())
            .await
            .unwrap();
    }

    // Descriptor 3 is the preopened root. The requested right is FD_READ (2).
    // Pass a nonzero address for the returned descriptor. For the public
    // file, report an open failure as 20 plus its WASI error number.
    // Compare the exact read length and bytes, and then require EACCES (2).
    let source = wat::parse_str(
        r#"(module
            (import "wasi_snapshot_preview1" "path_open" (func $open (param i32 i32 i32 i32 i32 i64 i64 i32 i32) (result i32)))
            (import "wasi_snapshot_preview1" "fd_read" (func $read (param i32 i32 i32 i32) (result i32)))
            (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
            (memory (export "memory") 1 1)
            (data (i32.const 16) "files/public")
            (data (i32.const 32) "files/private")
            (data (i32.const 48) "\80\00\00\00\08\00\00\00")
            (func (export "_start") (local $status i32)
                (local.set $status
                    (call $open (i32.const 3) (i32.const 0) (i32.const 16) (i32.const 12)
                          (i32.const 0) (i64.const 2) (i64.const 0) (i32.const 0) (i32.const 8)))
                (if (local.get $status)
                    (then (call $exit (i32.add (i32.const 20) (local.get $status)))))
                (if (call $read (i32.load (i32.const 8)) (i32.const 48) (i32.const 1) (i32.const 4))
                    (then (call $exit (i32.const 11))))
                (if (i32.ne (i32.load (i32.const 4)) (i32.const 4))
                    (then (call $exit (i32.const 12))))
                (if (i32.ne (i32.load (i32.const 128)) (i32.const 0x61746164))
                    (then (call $exit (i32.const 13))))
                (if (i32.ne
                        (call $open (i32.const 3) (i32.const 0) (i32.const 32) (i32.const 13)
                            (i32.const 0) (i64.const 2) (i64.const 0) (i32.const 0) (i32.const 8))
                        (i32.const 2))
                    (then (call $exit (i32.const 14))))))"#,
    )
    .unwrap();
    let guest = "/permissions.wasm";
    File::write_to_path(filesystem, parent, guest, &source)
        .await
        .unwrap();
    filesystem
        .set_permissions(parent, guest, Permissions::from_octal(0o644).unwrap())
        .await
        .unwrap();
    WasmExecutable::new(WasmiEngine::DEFAULT)
        .mount(context, parent, "/wasmi")
        .await
        .unwrap();
    WasmExecutable::new(WamrEngine::DEFAULT)
        .mount(context, parent, "/wamr")
        .await
        .unwrap();

    let user = UserIdentifier::new(99);
    let group = GroupIdentifier::new(99);
    context
        .users_manager
        .add_group(group, "guest", &[])
        .await
        .unwrap();
    context
        .users_manager
        .add_user(user, "guest", group, "/users/guest")
        .await
        .unwrap();
    let (handle, _) = manager
        .spawn(parent, "Ordinary user", None, move |task| async move {
            manager.set_user(task, user).unwrap();
            manager.set_group(task, group).unwrap();
            for path in ["/wasmi", "/wamr"] {
                let arguments = vec!["--developer-mode".into(), guest.into()];
                let handle = executable::execute(
                    context,
                    path,
                    arguments,
                    standard.duplicate().await.unwrap(),
                    None,
                )
                .await
                .unwrap();
                assert_eq!(handle.join().await, 0, "{path} file permissions");
            }
        })
        .await
        .unwrap();
    embassy_time::with_timeout(embassy_time::Duration::from_secs(5), handle.join())
        .await
        .expect("Guest file permission checks timed out");
}
