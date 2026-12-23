#![cfg(all(
    feature = "engine_wasmi",
    feature = "graphics",
    feature = "memory_32",
    not(feature = "memory_64")
))]
#[path = "support/applications.rs"]
mod applications;
#[path = "support/localization.rs"]
mod localization;
#[path = "support/graphics.rs"]
mod support;

testing_support::instantiate_global_allocator!();

use core::{ffi::CStr, time::Duration};
use device::screen::Point;
use xila::{
    executable::{self, Standard},
    graphics::{
        Manager,
        input::{Key, State},
        lvgl,
    },
    task,
    virtual_file_system::File,
};

type Object = *mut lvgl::lv_obj_t;

const EXECUTABLE: &str = "/applications/executables/tile_merge";
const SCORE_FILE: &str = "/users/root/applications/tile_merge/data/best.score";

fn text(key: &str) -> String {
    localization::text("tile_merge", key)
}

unsafe fn find(root: Object, matches: &impl Fn(Object) -> bool) -> Option<Object> {
    unsafe {
        if matches(root) {
            return Some(root);
        }
        (0..lvgl::lv_obj_get_child_count(root) as i32)
            .find_map(|index| find(lvgl::lv_obj_get_child(root, index), matches))
    }
}

unsafe fn find_label(root: Object, expected: &str) -> Option<Object> {
    unsafe {
        find(root, &|object| {
            lvgl::lv_obj_has_class(object, &lvgl::lv_label_class)
                && CStr::from_ptr(lvgl::lv_label_get_text(object)).to_bytes() == expected.as_bytes()
        })
    }
}

unsafe fn value(label: Object) -> Option<u64> {
    unsafe { CStr::from_ptr(lvgl::lv_label_get_text(label)) }
        .to_str()
        .ok()?
        .parse()
        .ok()
}

unsafe fn counter(root: Object, title: &str) -> Option<u64> {
    let caption = unsafe { find_label(root, title)? };
    let column = unsafe { lvgl::lv_obj_get_parent(caption) };
    unsafe { value(lvgl::lv_obj_get_child(column, 1)) }
}

unsafe fn grid(root: Object) -> Option<Object> {
    unsafe {
        find(root, &|object| {
            lvgl::lv_obj_get_child_count(object) == 16
                && lvgl::lv_obj_has_flag(object, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_CLICKABLE)
        })
    }
}

unsafe fn board(root: Object) -> Option<[u64; 16]> {
    let grid = unsafe { grid(root)? };
    Some(core::array::from_fn(|index| unsafe {
        let tile = lvgl::lv_obj_get_child(grid, index as i32);
        value(lvgl::lv_obj_get_child(tile, 0)).unwrap_or_default()
    }))
}

unsafe fn center(object: Object) -> Point {
    let mut bounds = lvgl::lv_area_t::default();
    unsafe { lvgl::lv_obj_get_coords(object, &mut bounds) };
    Point::new(
        ((bounds.x1 + bounds.x2) / 2) as i16,
        ((bounds.y1 + bounds.y2) / 2) as i16,
    )
}

/// Waits until `inspect` returns a value. `expected` names that state in the
/// timeout message.
async fn wait_for<T>(
    manager: &Manager,
    expected: &str,
    inspect: impl Fn(Object) -> Option<T>,
) -> T {
    for _ in 0..400 {
        if let Some(result) = manager
            .with_lvgl(|access| {
                let Ok(window) = manager.get_window_identifier(access, 0) else {
                    return Ok(None);
                };
                let window = window as Object;
                unsafe { lvgl::lv_obj_update_layout(window) };
                Ok(inspect(window))
            })
            .await
            .unwrap()
        {
            return result;
        }
        task::sleep(Duration::from_millis(5)).await;
    }
    panic!("Tile Merge did not reach the expected state: {expected}");
}

async fn pump_input(manager: &Manager) {
    task::sleep(Duration::from_millis(50)).await;
    {
        let _lock = manager.synchronous_lock();
        unsafe { lvgl::lv_timer_handler() };
    }
    // Let the guest consume the input and finish its graphics calls.
    task::sleep(Duration::from_millis(50)).await;
}

async fn status(manager: &Manager, expected: &str) {
    wait_for(manager, &format!("status {expected:?}"), |root| unsafe {
        find_label(root, expected).map(|_| ())
    })
    .await;
}

async fn launch(standard: Standard<'static>) -> xila::task::JoinHandle<isize> {
    executable::execute(
        standard.context,
        "/applications/executables/wasm",
        vec!["--developer-mode".into(), EXECUTABLE.into()],
        standard,
        None,
    )
    .await
    .unwrap()
}

async fn close(manager: &Manager, guest: xila::task::JoinHandle<isize>) {
    manager
        .with_lvgl(|access| {
            let window = manager.get_window_identifier(access, 0)?;
            manager.send_window_close_request(access, window)
        })
        .await
        .unwrap();
    for _ in 0..400 {
        if guest.is_finished() {
            assert_eq!(guest.join().await, 0);
            return;
        }
        task::sleep(Duration::from_millis(5)).await;
    }
    panic!("Tile Merge did not close");
}

#[task::test]
async fn real_guest_accepts_swipes_and_keys_and_keeps_its_best_score() {
    let mut standard = testing::initialize(false, false).await;
    let manager = support::manager().await;
    standard.context = support::context(&standard, Some(manager));
    let context = standard.context;
    let task = context.task_manager.get_current_task_identifier().await;
    let vfs = context.virtual_file_system;
    let binary = applications::build("xila-tile-merge").unwrap();
    testing::load_file(vfs, binary, EXECUTABLE).await.unwrap();
    wasm::WasmExecutable::new(wasm::WasmiEngine::DEFAULT)
        .mount(context, task, "/applications/executables/wasm")
        .await
        .unwrap();

    let guest = launch(standard.duplicate().await.unwrap()).await;
    let ready = text("status.ready");
    let confirm = text("status.confirm_restart");
    let score_title = text("scores.current");
    let best_title = text("scores.best");
    let restart_title = text("controls.restart");
    status(manager, &ready).await;
    let (initial, point) = wait_for(manager, "a first board", |root| unsafe {
        let grid = grid(root)?;
        let mut grid_bounds = lvgl::lv_area_t::default();
        let mut window_bounds = lvgl::lv_area_t::default();
        lvgl::lv_obj_get_coords(grid, &mut grid_bounds);
        lvgl::lv_obj_get_content_coords(root, &mut window_bounds);
        assert!(grid_bounds.x1 >= window_bounds.x1 && grid_bounds.x2 <= window_bounds.x2);
        assert!(grid_bounds.y1 >= window_bounds.y1 && grid_bounds.y2 <= window_bounds.y2);
        assert!(grid_bounds.y2 - grid_bounds.y1 >= 100);
        assert_eq!(
            grid_bounds.x2 - grid_bounds.x1,
            grid_bounds.y2 - grid_bounds.y1
        );
        assert_eq!(counter(root, &best_title), Some(0));
        Some((board(root)?, center(grid)))
    })
    .await;
    assert_eq!(initial.iter().filter(|&&tile| tile != 0).count(), 2);

    // A 2 beside a 4 at the left edge cannot move left. One of the two directions
    // always moves a board of two tiles.
    let left = (0..16).any(|index| {
        let tile = initial[index];
        tile != 0 && index % 4 != 0 && [0, tile].contains(&initial[index - 1])
    });
    manager.inject_pointer_move(point).await.unwrap();
    manager.inject_pointer_button(State::Pressed).await.unwrap();
    pump_input(manager).await;
    manager
        .inject_pointer_move(Point::new(
            if left { point.x - 25 } else { point.x + 25 },
            point.y,
        ))
        .await
        .unwrap();
    manager
        .inject_pointer_button(State::Released)
        .await
        .unwrap();
    pump_input(manager).await;
    let after_swipe = wait_for(manager, "a board that the swipe moved", |root| {
        let current = unsafe { board(root)? };
        (current != initial).then_some(current)
    })
    .await;
    manager
        .inject_key_press(if left { Key::Right } else { Key::Left })
        .await
        .unwrap();
    pump_input(manager).await;
    wait_for(manager, "a board that the arrow key moved", |root| unsafe {
        (board(root)? != after_swipe).then_some(())
    })
    .await;

    // Move around the edges until two tiles merge. Each input is processed
    // before the next so focus and event delivery match normal play.
    let mut best = 0;
    for key in [Key::Up, Key::Left, Key::Down, Key::Right]
        .into_iter()
        .cycle()
        .take(32)
    {
        manager.inject_key_press(key).await.unwrap();
        pump_input(manager).await;
        best = wait_for(manager, "a best score after a move", |root| unsafe {
            counter(root, &best_title)
        })
        .await;
        if best > 0 {
            break;
        }
    }
    assert!(best >= 4, "a merge must increase the best score");

    let (before_restart, restart) = wait_for(manager, "the restart button", |root| unsafe {
        let button = lvgl::lv_obj_get_parent(find_label(root, &restart_title)?);
        Some((board(root)?, center(button)))
    })
    .await;
    manager.inject_pointer_click(restart).await.unwrap();
    pump_input(manager).await;
    status(manager, &confirm).await;
    assert_eq!(
        wait_for(manager, "a board during the confirmation", |root| unsafe {
            board(root)
        })
        .await,
        before_restart
    );
    manager.inject_pointer_click(restart).await.unwrap();
    pump_input(manager).await;
    status(manager, &ready).await;
    wait_for(manager, "a new board", |root| unsafe {
        let cells = board(root)?;
        assert_eq!(cells.iter().filter(|&&tile| tile != 0).count(), 2);
        assert_eq!(counter(root, &score_title), Some(0));
        assert_eq!(counter(root, &best_title), Some(best));
        Some(())
    })
    .await;
    close(manager, guest).await;

    let mut bytes = Vec::new();
    File::read_from_path(vfs, task, SCORE_FILE, &mut bytes)
        .await
        .unwrap();
    assert_eq!(&bytes[..4], b"XTM1");
    assert_eq!(u64::from_le_bytes(bytes[4..].try_into().unwrap()), best);

    let guest = launch(standard).await;
    status(manager, &ready).await;
    assert_eq!(
        wait_for(manager, "the kept best score", |root| unsafe {
            counter(root, &best_title)
        })
        .await,
        best
    );
    close(manager, guest).await;
}
