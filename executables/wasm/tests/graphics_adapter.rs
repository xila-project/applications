#![cfg(all(feature = "engine_wasmi", feature = "graphics"))]
testing_support::instantiate_global_allocator!();
#[path = "support/graphics.rs"]
mod support;

use std::num::NonZeroU32;
use wasm::execution::run_with_arguments;
use wasm::{
    GlobalStore, WasiContext,
    graphics::{Function, GraphicsState, wasmi::add_to_linker},
};
use wasmi::{Config, Engine, Linker, Module, Store, TypedFunc, WasmParams};
use xila::task;

async fn invoke_guest<Parameters: WasmParams + Clone>(
    function: TypedFunc<Parameters, i32>,
    store: &mut Store<GlobalStore>,
    parameters: Parameters,
) -> i32 {
    run_with_arguments(
        store,
        function,
        parameters,
        NonZeroU32::new(100_000).unwrap(),
    )
    .await
    .unwrap()
}

async fn store(
    context: &'static xila::executable::ExecutableContext,
    engine: &Engine,
) -> Store<GlobalStore> {
    Store::new(
        engine,
        GlobalStore {
            resource_limits: Default::default(),
            control: Default::default(),
            context,
            pending: None,
            #[cfg(feature = "task_metrics")]
            task_metrics: Default::default(),
            graphics: GraphicsState::new(context.graphics_manager),
            wasi: WasiContext {
                files: Default::default(),
                next_fd: 3,
                arguments: vec![],
                environment: vec![],
                task: context.task_manager.get_current_task_identifier().await,
                prestats: Default::default(),
                exit_code: None,
            },
        },
    )
}

#[task::test]
async fn wasmi_adapter_uses_context_and_checked_exports() {
    let standard = testing::initialize(false, false).await;
    let manager = support::manager().await;
    let context = support::context(&standard, Some(manager));
    let engine = Engine::new(Config::default().consume_fuel(true));
    let mut linker = Linker::new(&engine);
    add_to_linker(&mut linker).unwrap();
    let word = if cfg!(feature = "memory_64") {
        "i64"
    } else {
        "i32"
    };
    let import = format!(
        r#"(import "host" "xila_graphics_call_retry" (func $call (param i32 {word} {word} {word} {word} {word} {word} {word} i32 {word}) (result i32)))"#
    );
    for export in [
        "",
        "(global (export \"memory\") i32 (i32.const 1))",
        "(memory (export \"memory\") 1)",
    ] {
        let wasm = wat::parse_str(format!(r#"(module {import} {export}
            (func (export "test") (result i32)
                i32.const {} {word}.const 0 {word}.const 0 {word}.const 0 {word}.const 0
                {word}.const 0 {word}.const 0 {word}.const 0 i32.const 0 {word}.const 1 call $call))"#, Function::WindowCreate.id())).unwrap();
        let module = Module::new(&engine, &wasm[..]).unwrap();
        let mut store = store(context, &engine).await;
        let instance = linker.instantiate_and_start(&mut store, &module).unwrap();
        let result = instance.get_typed_func::<(), i32>(&store, "test").unwrap();
        let result = invoke_guest(result, &mut store, ()).await;
        assert_eq!(result, if export.starts_with("(memory") { 0 } else { 2 });
        drop(store);
        assert_eq!(
            manager
                .with_lvgl(|lvgl| manager.get_window_count(lvgl))
                .await
                .unwrap(),
            0
        );
    }
    let missing = support::context(&standard, None);
    let wasm = wat::parse_str(format!(r#"(module {import} (memory (export "memory") 1)
        (func (export "test") (result i32) i32.const {} {word}.const 0 {word}.const 0
        {word}.const 0 {word}.const 0 {word}.const 0 {word}.const 0 {word}.const 0 i32.const 0 {word}.const 1 call $call))"#,Function::WindowCreate.id())).unwrap();
    let module = Module::new(&engine, &wasm[..]).unwrap();
    let mut store = store(missing, &engine).await;
    let instance = linker.instantiate_and_start(&mut store, &module).unwrap();
    let test = instance.get_typed_func::<(), i32>(&store, "test").unwrap();
    assert_eq!(invoke_guest(test, &mut store, ()).await, 3);
    // A manually supplied graphics state cannot override the VM's capability.
    store.data_mut().graphics = GraphicsState::new(Some(manager));
    assert_eq!(invoke_guest(test, &mut store, ()).await, 3);
    store.data_mut().graphics = GraphicsState::new(None);

    let wasm = wat::parse_str(format!(r#"(module {import} (memory (export "memory") 1)
        (func (export "invoke") (param i32 {word} {word} {word} {word} {word} {word} {word} i32 {word}) (result i32)
            local.get 0 local.get 1 local.get 2 local.get 3 local.get 4 local.get 5 local.get 6 local.get 7 local.get 8 local.get 9 call $call)
        (func (export "grow") (result i32) i32.const 1 memory.grow))"#)).unwrap();
    let module = Module::new(&engine, &wasm[..]).unwrap();
    let mut store = self::store(context, &engine).await;
    let instance = linker.instantiate_and_start(&mut store, &module).unwrap();
    let invoke = instance
        .get_typed_func::<(
            i32,
            wasm::translation::WasmUsize,
            wasm::translation::WasmUsize,
            wasm::translation::WasmUsize,
            wasm::translation::WasmUsize,
            wasm::translation::WasmUsize,
            wasm::translation::WasmUsize,
            wasm::translation::WasmUsize,
            i32,
            wasm::translation::WasmUsize,
        ), i32>(&store, "invoke")
        .unwrap();
    let memory = instance.get_memory(&store, "memory").unwrap();
    assert_eq!(
        invoke_guest(
            invoke,
            &mut store,
            (
                Function::WindowCreate.id() as i32,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                800
            )
        )
        .await,
        0
    );
    let root = {
        use wasm::translation::{GuestMemory, GuestPointer, WasmUsize};
        GuestMemory::new(memory.data_mut(&mut store))
            .read::<WasmUsize>(GuestPointer::new(800))
            .unwrap()
    };
    assert_eq!(
        invoke_guest(
            invoke,
            &mut store,
            (
                Function::LabelCreate.id() as i32,
                root,
                0,
                0,
                0,
                0,
                0,
                0,
                1,
                800
            )
        )
        .await,
        0
    );
    let label = {
        use wasm::translation::{GuestMemory, GuestPointer, WasmUsize};
        GuestMemory::new(memory.data_mut(&mut store))
            .read::<WasmUsize>(GuestPointer::new(800))
            .unwrap()
    };
    assert_eq!(
        invoke_guest(
            invoke,
            &mut store,
            (
                Function::ButtonmatrixCreate.id() as i32,
                root,
                0,
                0,
                0,
                0,
                0,
                0,
                1,
                800
            )
        )
        .await,
        0
    );
    let matrix = {
        use wasm::translation::{GuestMemory, GuestPointer, WasmUsize};
        GuestMemory::new(memory.data_mut(&mut store))
            .read::<WasmUsize>(GuestPointer::new(800))
            .unwrap()
    };
    {
        use wasm::translation::{GuestMemory, GuestPointer, GuestValue, WasmUsize};
        let mut view = GuestMemory::new(memory.data_mut(&mut store));
        view.write(GuestPointer::new(300), 301 as WasmUsize)
            .unwrap();
        // Use a disjoint table; the string itself remains byte encoded.
        view.write(GuestPointer::new(400), 600 as WasmUsize)
            .unwrap();
        view.write(
            GuestPointer::new(400 + WasmUsize::SIZE as WasmUsize),
            0 as WasmUsize,
        )
        .unwrap();
        for (i, b) in b"Test\0".iter().enumerate() {
            view.write(GuestPointer::new(600 + i as WasmUsize), *b)
                .unwrap();
        }
    }
    assert_eq!(
        invoke_guest(
            invoke,
            &mut store,
            (
                Function::LabelSetText.id() as i32,
                label,
                600,
                0,
                0,
                0,
                0,
                0,
                2,
                0
            )
        )
        .await,
        0
    );
    assert_eq!(
        invoke_guest(
            invoke,
            &mut store,
            (
                Function::ButtonmatrixSetMap.id() as i32,
                matrix,
                400,
                0,
                0,
                0,
                0,
                0,
                2,
                0
            )
        )
        .await,
        0
    );
    assert_eq!(
        instance
            .get_typed_func::<(), i32>(&store, "grow")
            .unwrap()
            .call(&mut store, ())
            .unwrap(),
        1
    );
    memory.data_mut(&mut store)[600..605].fill(0xff);
    {
        use xila::graphics::lvgl;
        let root = manager
            .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
            .await
            .unwrap() as *mut lvgl::lv_obj_t;
        let _lock = manager.synchronous_lock();
        unsafe {
            let label = lvgl::lv_obj_get_child(root, 0);
            assert_eq!(
                core::ffi::CStr::from_ptr(lvgl::lv_label_get_text(label)).to_bytes(),
                b"Test"
            );
            let matrix = lvgl::lv_obj_get_child(root, 1);
            assert_eq!(
                core::ffi::CStr::from_ptr(*lvgl::lv_buttonmatrix_get_map(matrix)).to_bytes(),
                b"Test"
            );
        }
    }
    // GraphicsState::new has no filesystem context; the Wasmi boundary must
    // capture the trusted guest's task/VFS rather than the graphics worker.
    memory.data_mut(&mut store)[700..702].copy_from_slice(b"/\0");
    assert_eq!(
        invoke_guest(
            invoke,
            &mut store,
            (
                Function::FilePickerCreate.id() as i32,
                root,
                2,
                700,
                0,
                0,
                0,
                0,
                3,
                800
            )
        )
        .await,
        0
    );
    let picker = {
        use wasm::translation::{GuestMemory, GuestPointer, WasmUsize};
        GuestMemory::new(memory.data_mut(&mut store))
            .read::<WasmUsize>(GuestPointer::new(800))
            .unwrap()
    };
    assert_eq!(
        invoke_guest(
            invoke,
            &mut store,
            (
                Function::FilePickerGetStatus.id() as i32,
                picker,
                0,
                0,
                0,
                0,
                0,
                0,
                1,
                820
            )
        )
        .await,
        0
    );
    assert_eq!(&memory.data(&store)[820..824], &[0, 0, 0, 0]);
    drop(store);
    assert_eq!(
        manager
            .with_lvgl(|lvgl| manager.get_window_count(lvgl))
            .await
            .unwrap(),
        0
    );
}

async fn exercise_contended_graphics_call(cancel: bool) {
    use portable_atomic::{AtomicBool, Ordering};
    use portable_atomic_util::Arc;
    use std::{sync::mpsc, time::Duration};

    let standard = testing::initialize(false, false).await;
    let manager = support::manager().await;
    let context = support::context(&standard, Some(manager));
    let engine = Engine::new(Config::default().consume_fuel(true));
    let mut store = store(context, &engine).await;
    let mut linker = Linker::new(&engine);
    add_to_linker(&mut linker).unwrap();

    let (locked, lock_acquired) = mpsc::channel();
    let (release, released) = mpsc::channel();
    // The timeout lets this test finish if a synchronous guest import stalls the executor.
    let holder = std::thread::spawn(move || {
        let _guard = manager.synchronous_lock();
        locked.send(()).unwrap();
        released.recv_timeout(Duration::from_secs(2))
    });
    lock_acquired.recv_timeout(Duration::from_secs(2)).unwrap();

    let entered = Arc::new(AtomicBool::new(false));
    let entered_by_guest = entered.clone();
    linker
        .func_wrap("test", "enter", move || {
            entered_by_guest.store(true, Ordering::Release);
        })
        .unwrap();
    let progressed = Arc::new(AtomicBool::new(false));
    let progressed_by_task = progressed.clone();
    let release_from_task = release.clone();
    let control = store.data().control.clone();
    let (ticker, _) = context
        .task_manager
        .spawn(
            store.data().wasi.task,
            "Release graphics",
            None,
            move |_| async move {
                while !entered.load(Ordering::Acquire) {
                    task::yield_now().await;
                }
                progressed_by_task.store(true, Ordering::Release);
                if cancel {
                    control.request_stop();
                } else {
                    let _ = release_from_task.send(());
                }
            },
        )
        .await
        .unwrap();
    linker
        .func_wrap("test", "progressed", move || -> i32 {
            i32::from(progressed.load(Ordering::Acquire))
        })
        .unwrap();

    let word = if cfg!(feature = "memory_64") {
        "i64"
    } else {
        "i32"
    };
    let bytes = wat::parse_str(format!(r#"(module
        (import "test" "enter" (func $enter))
        (import "test" "progressed" (func $progressed (result i32)))
        (import "host" "xila_graphics_call_retry" (func $graphics (param i32 {word} {word} {word} {word} {word} {word} {word} i32 {word}) (result i32)))
        (memory (export "memory") 1)
        (func (export "test") (result i32)
            call $enter
            i32.const {} {word}.const 0 {word}.const 0 {word}.const 0 {word}.const 0
            {word}.const 0 {word}.const 0 {word}.const 0 i32.const 0 {word}.const 8
            call $graphics
            if unreachable end
            call $progressed))"#, Function::WindowCreate.id())).unwrap();
    let module = Module::new(&engine, &bytes[..]).unwrap();
    let instance = linker.instantiate_and_start(&mut store, &module).unwrap();
    let test = instance.get_typed_func::<(), i32>(&store, "test").unwrap();
    let result = run_with_arguments(&mut store, test, (), NonZeroU32::new(100_000).unwrap()).await;
    let _ = release.send(());
    ticker.join().await;
    assert_eq!(holder.join().unwrap(), Ok(()));
    assert!(store.data().pending.is_none());
    if cancel {
        assert_eq!(format!("{:?}", result.unwrap_err()), "Interrupted");
        let memory = instance.get_memory(&store, "memory").unwrap();
        assert_eq!(&memory.data(&store)[8..16], &[0; 8]);
    } else {
        assert_eq!(result.unwrap(), 1);
    }
}

#[task::test]
async fn a_guest_waiting_for_graphics_allows_another_task_to_run() {
    exercise_contended_graphics_call(false).await;
}

#[task::test]
async fn cancellation_discards_a_guest_call_waiting_for_graphics() {
    exercise_contended_graphics_call(true).await;
}

#[cfg(not(feature = "memory_64"))]
#[task::test]
async fn memory32_guest_uses_the_frozen_graphics_contract() {
    use xila::graphics::lvgl;

    let standard = testing::initialize(false, false).await;
    let manager = support::manager().await;
    let context = support::context(&standard, Some(manager));
    let engine = Engine::new(Config::default().consume_fuel(true));
    let mut linker = Linker::new(&engine);
    add_to_linker(&mut linker).unwrap();
    let module = Module::new(
        &engine,
        wat::parse_str(
            r#"(module
                (import "host" "xila_graphics_call_retry"
                    (func $call (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32) (result i32)))
                (memory (export "memory") 1)
                (data (i32.const 128) "test\00")
                (func (export "discover") (param i32) (result i32)
                    i32.const 0xf032 i32.const 16 local.get 0 i32.const 4
                    i32.const 0 i32.const 0 i32.const 0 i32.const 0 i32.const 3 i32.const 0 call $call)
                (func (export "window") (result i32)
                    i32.const 1037 i32.const 0 i32.const 0 i32.const 0
                    i32.const 0 i32.const 0 i32.const 0 i32.const 0 i32.const 0 i32.const 8 call $call)
                (func (export "textarea") (result i32)
                    i32.const 994 i32.const 8 i32.load i32.const 0 i32.const 0
                    i32.const 0 i32.const 0 i32.const 0 i32.const 0 i32.const 1 i32.const 12 call $call)
                (func (export "set_text") (result i32)
                    i32.const 1025 i32.const 12 i32.load i32.const 128 i32.const 0
                    i32.const 0 i32.const 0 i32.const 0 i32.const 0 i32.const 2 i32.const 0 call $call)
                (func (export "read_text") (param i32) (result i32)
                    i32.const 1035 i32.const 12 i32.load i32.const 16 local.get 0
                    i32.const 4 i32.const 0 i32.const 0 i32.const 0 i32.const 4 i32.const 0 call $call)
                (func (export "pop") (param i32) (result i32)
                    i32.const 0xf033 i32.const 8 i32.load i32.const 1 i32.const 16
                    local.get 0 i32.const 4 i32.const 0 i32.const 0 i32.const 5 i32.const 0 call $call))"#,
        )
        .unwrap(),
    )
    .unwrap();
    let mut store = store(context, &engine).await;
    let instance = linker.instantiate_and_start(&mut store, &module).unwrap();
    let memory = instance.get_memory(&store, "memory").unwrap();
    memory.data_mut(&mut store)[4..56].fill(0xa5);

    let discover = instance
        .get_typed_func::<u32, i32>(&store, "discover")
        .unwrap();
    store.set_fuel(100_000).unwrap();
    assert_eq!(discover.call(&mut store, 15).unwrap(), 9);
    assert_eq!(&memory.data(&store)[4..8], &16u32.to_le_bytes());
    assert_eq!(&memory.data(&store)[16..32], &[0xa5; 16]);
    // Discovery completes even when the display lock is busy or no display is present.
    let guard = manager.synchronous_lock();
    assert_eq!(discover.call(&mut store, 16).unwrap(), 0);
    store.data_mut().graphics = GraphicsState::new(None);
    assert_eq!(discover.call(&mut store, 16).unwrap(), 0);
    store.data_mut().graphics = GraphicsState::new(Some(manager));
    drop(guard);
    let bytes = memory.data(&store);
    assert_eq!(&bytes[16..24], &[16, 0, 0, 0, 1, 0, 1, 0]);
    assert_eq!(u64::from_le_bytes(bytes[24..32].try_into().unwrap()) & 1, 1);

    for name in ["window", "textarea", "set_text"] {
        let function = instance.get_typed_func::<(), i32>(&store, name).unwrap();
        assert_eq!(invoke_guest(function, &mut store, ()).await, 0, "{name}");
    }
    let read = instance
        .get_typed_func::<u32, i32>(&store, "read_text")
        .unwrap();
    memory.data_mut(&mut store)[16..56].fill(0xa5);
    assert_eq!(invoke_guest(read, &mut store, 4).await, 9);
    assert_eq!(&memory.data(&store)[4..8], &5u32.to_le_bytes());
    assert_eq!(&memory.data(&store)[16..24], &[0xa5; 8]);
    assert_eq!(invoke_guest(read, &mut store, 8).await, 0);
    assert_eq!(&memory.data(&store)[16..24], b"test\0\xa5\xa5\xa5");

    let pop = instance.get_typed_func::<u32, i32>(&store, "pop").unwrap();
    loop {
        match invoke_guest(pop, &mut store, 40).await {
            0 => (),
            10 => break,
            status => panic!("unexpected event status {status}"),
        }
    }
    let window = manager
        .with_lvgl(|access| manager.get_window_identifier(access, 0))
        .await
        .unwrap() as *mut lvgl::lv_obj_t;
    manager
        .lock_function_sync(|| {
            unsafe {
                let textarea = lvgl::lv_obj_get_child(window, 0);
                lvgl::lv_obj_add_flag(textarea, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_EVENT_BUBBLE);
                let mut key = u32::from(b'A');
                lvgl::lv_obj_send_event(
                    textarea,
                    lvgl::lv_event_code_t_LV_EVENT_KEY,
                    (&raw mut key).cast(),
                );
            }
            Ok(())
        })
        .unwrap();

    memory.data_mut(&mut store)[16..56].fill(0xa5);
    assert_eq!(invoke_guest(pop, &mut store, 31).await, 9);
    assert_eq!(&memory.data(&store)[4..8], &32u32.to_le_bytes());
    assert_eq!(&memory.data(&store)[16..56], &[0xa5; 40]);
    assert_eq!(invoke_guest(pop, &mut store, 40).await, 0);
    // LVGL queues the textarea insert notification before the key event.
    let bytes = memory.data(&store);
    assert_eq!(&bytes[16..24], &[32, 0, 1, 1, 40, 0, 0, 0]);
    assert_eq!(invoke_guest(pop, &mut store, 40).await, 0);
    let bytes = memory.data(&store);
    assert_eq!(&bytes[16..24], &[32, 0, 1, 1, 39, 0, 0, 0]);
    assert_eq!(invoke_guest(pop, &mut store, 40).await, 0);
    let bytes = memory.data(&store);
    assert_eq!(&bytes[16..24], &[32, 0, 1, 3, 21, 0, 0, 0]);
    assert_eq!(&bytes[24..28], &bytes[12..16]);
    assert_eq!(&bytes[28..32], &0x100u32.to_le_bytes());
    assert_eq!(&bytes[32..48], &[0; 16]);
    assert_eq!(&bytes[48..56], &[0xa5; 8]);

    memory.data_mut(&mut store)[4..8].fill(0xa5);
    memory.data_mut(&mut store)[16..56].fill(0xa5);
    assert_eq!(invoke_guest(pop, &mut store, 40).await, 10);
    assert_eq!(&memory.data(&store)[4..8], &[0xa5; 4]);
    assert_eq!(&memory.data(&store)[16..56], &[0xa5; 40]);
}

#[task::test]
async fn window_wait_event_wakes_on_events_timeouts_and_cancellation() {
    use core::time::Duration;

    let standard = testing::initialize(false, false).await;
    let manager = support::manager().await;
    let context = support::context(&standard, Some(manager));
    let engine = Engine::new(Config::default().consume_fuel(true));
    let mut linker = Linker::new(&engine);
    add_to_linker(&mut linker).unwrap();
    let (word, extend) = if cfg!(feature = "memory_64") {
        ("i64", "i64.extend_i32_u")
    } else {
        ("i32", "")
    };
    let import = format!(
        r#"(import "host" "xila_graphics_call_retry" (func $call (param i32 {word} {word} {word} {word} {word} {word} {word} i32 {word}) (result i32)))"#
    );
    let wasm = wat::parse_str(format!(
        r#"(module {import} (memory (export "memory") 1)
        (func (export "create_window") (result i32)
            i32.const {create} {word}.const 0 {word}.const 0 {word}.const 0 {word}.const 0
            {word}.const 0 {word}.const 0 {word}.const 0 i32.const 0 {word}.const 16 call $call)
        (func (export "pop") (result i32)
            i32.const {pop} (i32.load (i32.const 16)) {extend}
            {word}.const 1 {word}.const 64 {word}.const 40 {word}.const 32
            {word}.const 0 {word}.const 0 i32.const 5 {word}.const 0 call $call)
        (func (export "wait") (param i32) (result i32)
            i32.const {wait} (i32.load (i32.const 16)) {extend}
            local.get 0 {extend}
            {word}.const 0 {word}.const 0 {word}.const 0 {word}.const 0 {word}.const 0
            i32.const 2 {word}.const 0 call $call))"#,
        create = Function::WindowCreate.id(),
        pop = Function::WindowPopEvent.id(),
        wait = Function::WindowWaitEvent.id(),
    ))
    .unwrap();
    let module = Module::new(&engine, &wasm[..]).unwrap();

    // 1. Immediate timeout, bounded timeout, and window event wakeup without holding the lock.
    let mut store_one = self::store(context, &engine).await;
    let instance = linker
        .instantiate_and_start(&mut store_one, &module)
        .unwrap();
    let create_window = instance
        .get_typed_func::<(), i32>(&store_one, "create_window")
        .unwrap();
    let pop = instance
        .get_typed_func::<(), i32>(&store_one, "pop")
        .unwrap();
    let wait = instance
        .get_typed_func::<u32, i32>(&store_one, "wait")
        .unwrap();
    assert_eq!(invoke_guest(create_window, &mut store_one, ()).await, 0);
    while invoke_guest(pop, &mut store_one, ()).await == 0 {}
    assert_eq!(invoke_guest(wait, &mut store_one, 0).await, 10);
    assert_eq!(invoke_guest(wait, &mut store_one, 250).await, 10);

    let root = manager
        .with_lvgl(|access| manager.get_window_identifier(access, 0))
        .await
        .unwrap();
    let spawner = context
        .task_manager
        .get_spawner(context.task_manager.get_current_task_identifier().await)
        .unwrap();
    let current = context.task_manager.get_current_task_identifier().await;
    let (sender_handle, _) = context
        .task_manager
        .spawn(
            current,
            "Event sender",
            Some(spawner),
            move |_| async move {
                // Let the desktop shutdown timer expire before sending an event.
                task::sleep(Duration::from_millis(150)).await;
                // The graphics lock must remain available while the guest waits.
                manager
                    .with_lvgl(|access| manager.send_window_close_request(access, root))
                    .await
                    .unwrap();
            },
        )
        .await
        .unwrap();
    assert_eq!(invoke_guest(wait, &mut store_one, 2_000).await, 0);
    sender_handle.join().await;
    assert_eq!(invoke_guest(pop, &mut store_one, ()).await, 0);
    drop(store_one);

    // 2. ExecutionControl::request_stop wakes an indefinite wait.
    let mut store_two = self::store(context, &engine).await;
    let instance_two = linker
        .instantiate_and_start(&mut store_two, &module)
        .unwrap();
    let create_two = instance_two
        .get_typed_func::<(), i32>(&store_two, "create_window")
        .unwrap();
    let pop_two = instance_two
        .get_typed_func::<(), i32>(&store_two, "pop")
        .unwrap();
    let wait_two = instance_two
        .get_typed_func::<u32, i32>(&store_two, "wait")
        .unwrap();
    assert_eq!(invoke_guest(create_two, &mut store_two, ()).await, 0);
    while invoke_guest(pop_two, &mut store_two, ()).await == 0 {}
    let control = store_two.data().control.clone();
    let (stop_handle, _) = context
        .task_manager
        .spawn(
            current,
            "Stop controller",
            Some(spawner),
            move |_| async move {
                task::sleep(Duration::from_millis(10)).await;
                control.request_stop();
            },
        )
        .await
        .unwrap();
    let result = run_with_arguments(
        &mut store_two,
        wait_two,
        u32::MAX,
        NonZeroU32::new(100_000).unwrap(),
    )
    .await;
    assert_eq!(format!("{:?}", result.unwrap_err()), "Interrupted");
    stop_handle.join().await;
    drop(store_two);

    // 3. Task signal wakes an indefinite wait.
    let mut store_three = self::store(context, &engine).await;
    let instance_three = linker
        .instantiate_and_start(&mut store_three, &module)
        .unwrap();
    let create_three = instance_three
        .get_typed_func::<(), i32>(&store_three, "create_window")
        .unwrap();
    let pop_three = instance_three
        .get_typed_func::<(), i32>(&store_three, "pop")
        .unwrap();
    let wait_three = instance_three
        .get_typed_func::<u32, i32>(&store_three, "wait")
        .unwrap();
    assert_eq!(invoke_guest(create_three, &mut store_three, ()).await, 0);
    while invoke_guest(pop_three, &mut store_three, ()).await == 0 {}
    let task_manager = context.task_manager;
    let (signal_handle, _) = context
        .task_manager
        .spawn(
            current,
            "Signal sender",
            Some(spawner),
            move |_| async move {
                task::sleep(Duration::from_millis(10)).await;
                task_manager
                    .send_signal(current, xila::task::signal::Signal::Termination)
                    .unwrap();
            },
        )
        .await
        .unwrap();
    let result = run_with_arguments(
        &mut store_three,
        wait_three,
        u32::MAX,
        NonZeroU32::new(100_000).unwrap(),
    )
    .await;
    assert_eq!(format!("{:?}", result.unwrap_err()), "Interrupted");
    signal_handle.join().await;
    let _ = context.task_manager.pop_signal(current);
}

#[task::test]
async fn request_shutdown_interrupts_an_indefinite_window_wait() {
    use core::time::Duration;

    struct ShutdownGuard;
    impl ShutdownGuard {
        fn new() -> Self {
            wasm::clear_shutdown_request();
            Self
        }
    }
    impl Drop for ShutdownGuard {
        fn drop(&mut self) {
            wasm::clear_shutdown_request();
        }
    }

    let _guard = ShutdownGuard::new();
    let standard = testing::initialize(false, false).await;
    let manager = support::manager().await;
    let context = support::context(&standard, Some(manager));
    let engine = Engine::new(Config::default().consume_fuel(true));
    let mut linker = Linker::new(&engine);
    add_to_linker(&mut linker).unwrap();
    let (word, extend) = if cfg!(feature = "memory_64") {
        ("i64", "i64.extend_i32_u")
    } else {
        ("i32", "")
    };
    let import = format!(
        r#"(import "host" "xila_graphics_call_retry" (func $call (param i32 {word} {word} {word} {word} {word} {word} {word} i32 {word}) (result i32)))"#
    );
    let wasm = wat::parse_str(format!(
        r#"(module {import} (memory (export "memory") 1)
        (func (export "create_window") (result i32)
            i32.const {create} {word}.const 0 {word}.const 0 {word}.const 0 {word}.const 0
            {word}.const 0 {word}.const 0 {word}.const 0 i32.const 0 {word}.const 16 call $call)
        (func (export "pop") (result i32)
            i32.const {pop} (i32.load (i32.const 16)) {extend}
            {word}.const 1 {word}.const 64 {word}.const 40 {word}.const 32
            {word}.const 0 {word}.const 0 i32.const 5 {word}.const 0 call $call)
        (func (export "wait") (param i32) (result i32)
            i32.const {wait} (i32.load (i32.const 16)) {extend}
            local.get 0 {extend}
            {word}.const 0 {word}.const 0 {word}.const 0 {word}.const 0 {word}.const 0
            i32.const 2 {word}.const 0 call $call))"#,
        create = Function::WindowCreate.id(),
        pop = Function::WindowPopEvent.id(),
        wait = Function::WindowWaitEvent.id(),
    ))
    .unwrap();
    let module = Module::new(&engine, &wasm[..]).unwrap();
    let mut store = self::store(context, &engine).await;
    let instance = linker.instantiate_and_start(&mut store, &module).unwrap();
    let create_window = instance
        .get_typed_func::<(), i32>(&store, "create_window")
        .unwrap();
    let pop = instance.get_typed_func::<(), i32>(&store, "pop").unwrap();
    let wait = instance.get_typed_func::<u32, i32>(&store, "wait").unwrap();
    assert_eq!(invoke_guest(create_window, &mut store, ()).await, 0);
    while invoke_guest(pop, &mut store, ()).await == 0 {}

    let current = context.task_manager.get_current_task_identifier().await;
    let spawner = context.task_manager.get_spawner(current).unwrap();
    let (shutdown_handle, _) = context
        .task_manager
        .spawn(
            current,
            "Request shutdown",
            Some(spawner),
            move |_| async move {
                task::sleep(Duration::from_millis(20)).await;
                wasm::request_shutdown();
            },
        )
        .await
        .unwrap();

    let result = run_with_arguments(
        &mut store,
        wait,
        u32::MAX,
        NonZeroU32::new(100_000).unwrap(),
    )
    .await;
    assert_eq!(format!("{:?}", result.unwrap_err()), "Interrupted");
    shutdown_handle.join().await;
}
