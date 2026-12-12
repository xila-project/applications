#![cfg(all(feature = "engine_wasmi", feature = "graphics"))]
testing_support::instantiate_global_allocator!();
#[path = "support/graphics.rs"]
mod support;

use wasm::{
    graphics::{Function, GraphicsCall, GraphicsError, GraphicsState, dispatch},
    translation::{GuestMemory, GuestPointer, GuestValue, WasmUsize},
};
use xila::graphics::lvgl;
use xila::task;

fn call(
    state: &mut GraphicsState,
    memory: &mut GuestMemory<'_>,
    function: Function,
    arguments: &[WasmUsize],
) -> WasmUsize {
    let mut words = [0; 7];
    words[..arguments.len()].copy_from_slice(arguments);
    match dispatch(
        state,
        memory,
        GraphicsCall {
            function: function.id(),
            arguments: words,
            count: arguments.len() as u32,
            result: 1,
        },
    ) {
        Ok(()) => memory.read(GuestPointer::new(1)).unwrap_or(0),
        Err(GraphicsError::End) => 0,
        Err(error) => panic!("unexpected graphics error: {error:?}"),
    }
}

#[task::test]
async fn deleted_maps_are_reclaimed_with_generational_handles() {
    let _standard = testing::initialize(false, false).await;
    let manager = support::manager().await;
    let mut bytes = [0; 2048];
    bytes[1000..2000].fill(b'A');
    let mut memory = GuestMemory::new(&mut bytes);
    for i in 0..8 {
        memory
            .write(
                GuestPointer::new(400 + i * WasmUsize::SIZE as WasmUsize),
                1000 as WasmUsize,
            )
            .unwrap();
    }
    memory
        .write(
            GuestPointer::new(400 + 8 * WasmUsize::SIZE as WasmUsize),
            0 as WasmUsize,
        )
        .unwrap();
    for mode in ["explicit", "parent", "external"] {
        let mut state = GraphicsState::new(Some(manager));
        let root = call(&mut state, &mut memory, Function::WindowCreate, &[]);
        let root_pointer = manager
            .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
            .await
            .unwrap() as *mut lvgl::lv_obj_t;
        let mut previous = root;
        for _ in 0..16 {
            let parent = if mode == "parent" {
                call(&mut state, &mut memory, Function::ObjectCreate, &[root])
            } else {
                root
            };
            let matrix = call(
                &mut state,
                &mut memory,
                Function::ButtonmatrixCreate,
                &[parent],
            );
            assert_ne!(matrix, previous);
            previous = matrix;
            call(
                &mut state,
                &mut memory,
                Function::ButtonmatrixSetMap,
                &[matrix, 400],
            );
            let with_map = testing_support::MemoryManager::thread_allocations();
            if mode == "external" {
                let _lock = manager.synchronous_lock();
                unsafe { lvgl::lv_obj_delete(lvgl::lv_obj_get_child(root_pointer, 0)) };
            } else {
                call(
                    &mut state,
                    &mut memory,
                    Function::ObjectDelete,
                    &[if mode == "parent" { parent } else { matrix }],
                );
            }
            // The free observer reclaims external deletions synchronously.
            call(&mut state, &mut memory, Function::Percentage, &[100]);
            let reclaimed = -testing_support::MemoryManager::thread_allocations()
                .since(with_map)
                .net_bytes();
            // Slots are reused with new generations, so deleting the matrix frees
            // its eight 1000-byte strings, their NULs, the sentinel, and native widget storage.
            assert!(
                reclaimed >= 8009,
                "{mode} deletion reclaimed only {reclaimed} bytes"
            );
            for _ in 0..128 {
                call(
                    &mut state,
                    &mut memory,
                    Function::WindowPopEvent,
                    &[root, 1, 101, 32, 200],
                );
                if memory.read(GuestPointer::<u32>::new(105)) == Some(0) {
                    break;
                }
            }
        }
        drop(state);
        assert_eq!(
            manager
                .with_lvgl(|lvgl| manager.get_window_count(lvgl))
                .await
                .unwrap(),
            0
        );
    }
}
