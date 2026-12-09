#![cfg(all(
    feature = "engine_wasmi",
    feature = "engine_wamr",
    not(feature = "memory_64"),
    target_os = "linux"
))]

use core::num::NonZeroU32;
use wasm::{WamrEngine, WasmExecutable, WasmiEngine};
use xila::{executable, task, virtual_file_system::File};

testing_support::instantiate_global_allocator!();

#[task::test]
async fn both_engines_resume_the_same_guest() {
    let standard = testing::initialize(false, false).await;
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    let source = wat::parse_str(
        r#"(module
            (import "wasi_snapshot_preview1" "proc_exit" (func $exit (param i32)))
            (func (export "_start") (local $counter i32)
                (loop $count
                    (local.set $counter (i32.add (local.get $counter) (i32.const 1)))
                    (br_if $count (i32.lt_u (local.get $counter) (i32.const 200))))
                (call $exit (i32.const 23))))"#,
    )
    .unwrap();
    File::write_to_path(context.virtual_file_system, task, "/parity.wasm", &source)
        .await
        .unwrap();

    let instruction_limit = NonZeroU32::new(32).unwrap();
    let wasmi = WasmExecutable::new(WasmiEngine {
        instruction_limit,
        ..WasmiEngine::DEFAULT
    });
    let wamr = WasmExecutable::new(WamrEngine {
        instruction_limit,
        ..WamrEngine::DEFAULT
    });
    wasmi.mount(context, task, "/wasmi").await.unwrap();
    wamr.mount(context, task, "/wamr").await.unwrap();

    for path in ["/wasmi", "/wamr"] {
        let handle = executable::execute(
            context,
            path,
            vec!["--developer-mode".into(), "/parity.wasm".into()],
            standard.duplicate().await.unwrap(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(handle.join().await, -23, "{path}");
    }
}
