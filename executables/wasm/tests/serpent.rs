//! The real Serpent guest runs in the native host: it starts on a direction,
//! moves, pauses, eats food that the test steers to, grows, restarts and saves
//! the best score. The first game plays its tones on a playback device. The
//! second launch finds no free stream, so it covers the silent fallback.
#![cfg(all(
    feature = "engine_wasmi",
    feature = "graphics",
    feature = "memory_32",
    not(feature = "memory_64")
))]
#[path = "support/applications.rs"]
mod applications;
testing_support::instantiate_global_allocator!();
#[path = "support/localization.rs"]
mod localization;
#[path = "support/playback.rs"]
mod playback;
#[path = "support/graphics.rs"]
mod support;

use core::{
    future::{Future, poll_fn},
    task::Poll,
    time::Duration,
};
use xila::task;
use xila::{
    graphics::{Manager, lvgl},
    virtual_file_system::File,
};

const WIDTH: i32 = 32;
const HEIGHT: i32 = 20;
const BORDER: i32 = 2;
const BEST_SCORE_PATH: &str = "/users/root/applications/serpent/data/best_score.bin";

/// Search descendants by a predicate.
unsafe fn find(
    root: *mut lvgl::lv_obj_t,
    predicate: &impl Fn(*mut lvgl::lv_obj_t) -> bool,
) -> *mut lvgl::lv_obj_t {
    unsafe {
        if predicate(root) {
            return root;
        }
        for index in 0..lvgl::lv_obj_get_child_count(root) {
            let found = find(lvgl::lv_obj_get_child(root, index as i32), predicate);
            if !found.is_null() {
                return found;
            }
        }
        core::ptr::null_mut()
    }
}

unsafe fn collect(
    root: *mut lvgl::lv_obj_t,
    predicate: &impl Fn(*mut lvgl::lv_obj_t) -> bool,
    output: &mut Vec<*mut lvgl::lv_obj_t>,
) {
    unsafe {
        if predicate(root) {
            output.push(root);
        }
        for index in 0..lvgl::lv_obj_get_child_count(root) {
            collect(
                lvgl::lv_obj_get_child(root, index as i32),
                predicate,
                output,
            );
        }
    }
}

unsafe fn label(root: *mut lvgl::lv_obj_t, text: &str) -> *mut lvgl::lv_obj_t {
    unsafe {
        find(root, &|object| {
            lvgl::lv_obj_has_class(object, &lvgl::lv_label_class)
                && core::ffi::CStr::from_ptr(lvgl::lv_label_get_text(object)).to_string_lossy()
                    == text
        })
    }
}

async fn window_root(manager: &Manager) -> *mut lvgl::lv_obj_t {
    manager
        .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
        .await
        .unwrap() as *mut lvgl::lv_obj_t
}

async fn window_count(manager: &Manager) -> usize {
    manager
        .with_lvgl(|lvgl| manager.get_window_count(lvgl))
        .await
        .unwrap() as usize
}

/// Wait until a label shows exactly `expected`.
async fn wait_for_text(manager: &Manager, expected: &str) {
    for _ in 0..1000 {
        if window_count(manager).await > 0 {
            let root = window_root(manager).await;
            let _lock = manager.synchronous_lock();
            if unsafe { !label(root, expected).is_null() } {
                return;
            }
        }
        xila::task::sleep(Duration::from_millis(10)).await;
    }
    panic!("Serpent did not show {expected:?}");
}

async fn status(manager: &Manager, expected: &str) {
    wait_for_text(manager, &localization::text("serpent", expected)).await;
}

fn score_text(score: u32, best: u32) -> String {
    localization::text("serpent", "status.score")
        .replace("{score}", &score.to_string())
        .replace("{best}", &best.to_string())
}

/// Click the button that holds a label with `text`.
async fn click(manager: &Manager, text: &str) {
    let root = window_root(manager).await;
    let _lock = manager.synchronous_lock();
    unsafe {
        let label = label(root, text);
        assert!(!label.is_null(), "missing control {text}");
        let button = lvgl::lv_obj_get_parent(label);
        assert!(lvgl::lv_obj_has_class(button, &lvgl::lv_button_class));
        lvgl::lv_obj_send_event(
            button,
            lvgl::lv_event_code_t_LV_EVENT_CLICKED,
            core::ptr::null_mut(),
        );
    }
}

struct Scene {
    /// Cells of the segments, in no particular order.
    segments: Vec<(i32, i32)>,
    food: (i32, i32),
}

/// Read the cells of the segment objects and of the food object. The segments
/// are the visible LED objects. The food is the empty label that the field holds.
async fn scene(manager: &Manager) -> Scene {
    let root = window_root(manager).await;
    let _lock = manager.synchronous_lock();
    unsafe {
        // Coordinates follow the style changes only after a layout pass.
        lvgl::lv_obj_update_layout(root);
        let mut leds = Vec::new();
        collect(
            root,
            &|object| lvgl::lv_obj_has_class(object, &lvgl::lv_led_class),
            &mut leds,
        );
        assert!(!leds.is_empty());
        let field = lvgl::lv_obj_get_parent(leds[0]);
        // A hidden object is a spare of an earlier game, not a segment.
        leds.retain(|&object| {
            !lvgl::lv_obj_has_flag(object, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN)
        });
        let content_width = lvgl::lv_obj_get_width(field) - 2 * BORDER;
        let cell = content_width / WIDTH;
        assert!(cell >= 1);
        assert_eq!(lvgl::lv_obj_get_height(field) - 2 * BORDER, cell * HEIGHT);
        let to_cell = |object: *mut lvgl::lv_obj_t| {
            (
                lvgl::lv_obj_get_x(object) / cell,
                lvgl::lv_obj_get_y(object) / cell,
            )
        };
        let food = find(field, &|object| {
            object != field
                && lvgl::lv_obj_has_class(object, &lvgl::lv_label_class)
                && lvgl::lv_obj_get_parent(object) == field
        });
        assert!(!food.is_null(), "the field holds the food object");
        Scene {
            segments: leds.into_iter().map(to_cell).collect(),
            food: to_cell(food),
        }
    }
}

/// Whether a hidden object exists, which is a spare segment of an earlier game.
async fn hidden_segments(manager: &Manager) -> usize {
    let root = window_root(manager).await;
    let _lock = manager.synchronous_lock();
    unsafe {
        let mut leds = Vec::new();
        collect(
            root,
            &|object| {
                lvgl::lv_obj_has_class(object, &lvgl::lv_led_class)
                    && lvgl::lv_obj_has_flag(object, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN)
            },
            &mut leds,
        );
        leds.len()
    }
}

async fn wait_for_scene(manager: &Manager, accept: impl Fn(&Scene) -> bool) -> Scene {
    for _ in 0..1000 {
        let current = scene(manager).await;
        if accept(&current) {
            return current;
        }
        xila::task::sleep(Duration::from_millis(10)).await;
    }
    panic!("the scene did not reach the expected state");
}

/// Steers the line toward the food with the on-screen buttons.
struct Pilot {
    previous: Vec<(i32, i32)>,
    direction: (i32, i32),
    head: (i32, i32),
    clicked: bool,
}

impl Pilot {
    /// Read the scene, update the head and the direction, and click the
    /// button for the next direction. Returns the scene.
    async fn steer(&mut self, manager: &Manager) -> Scene {
        let current = scene(manager).await;
        let moved: Vec<_> = current
            .segments
            .iter()
            .copied()
            .filter(|cell| !self.previous.contains(cell))
            .collect();
        if let [new_head] = moved[..] {
            self.direction = (new_head.0 - self.head.0, new_head.1 - self.head.1);
            self.head = new_head;
            self.previous = current.segments.clone();
        }
        let (dx, dy) = (current.food.0 - self.head.0, current.food.1 - self.head.1);
        let want = if dx != 0 && dx.signum() != -self.direction.0 {
            (dx.signum(), 0)
        } else if dy != 0 && dy.signum() != -self.direction.1 {
            (0, dy.signum())
        } else if self.direction.0 != 0 {
            (0, if self.head.1 >= 10 { -1 } else { 1 })
        } else {
            (if self.head.0 >= 16 { -1 } else { 1 }, 0)
        };
        if want != self.direction || !self.clicked {
            let button = match want {
                // Arrow symbols of the built-in symbol font.
                (0, -1) => "\u{F077}",
                (0, 1) => "\u{F078}",
                (-1, 0) => "\u{F053}",
                _ => "\u{F054}",
            };
            click(manager, button).await;
            self.clicked = true;
        }
        xila::task::sleep(Duration::from_millis(15)).await;
        current
    }
}

/// Press the field and move the pointer up by four cells, as a finger does.
async fn swipe_up(manager: &Manager) {
    manager
        .with_lvgl(|lvgl| {
            let root = manager.get_window_identifier(lvgl, 0)? as *mut lvgl::lv_obj_t;
            unsafe {
                lvgl::lv_obj_update_layout(root);
                let led = find(root, &|object| {
                    lvgl::lv_obj_has_class(object, &lvgl::lv_led_class)
                });
                let field = lvgl::lv_obj_get_parent(led);
                let cell = (lvgl::lv_obj_get_width(field) - 2 * BORDER) / WIDTH;
                let mut area = lvgl::lv_area_t::default();
                lvgl::lv_obj_get_content_coords(field, &mut area);
                let input = lvgl::lv_indev_create();
                lvgl::lv_indev_set_type(input, lvgl::lv_indev_type_t_LV_INDEV_TYPE_POINTER);
                let x = (area.x1 + area.x2) / 2;
                let y = (area.y1 + area.y2) / 2;
                (*input).pointer.act_point = lvgl::lv_point_t { x, y };
                lvgl::lv_obj_send_event(
                    field,
                    lvgl::lv_event_code_t_LV_EVENT_PRESSED,
                    input.cast(),
                );
                (*input).pointer.act_point.y = y - 4 * cell;
                lvgl::lv_obj_send_event(
                    field,
                    lvgl::lv_event_code_t_LV_EVENT_PRESSING,
                    input.cast(),
                );
                lvgl::lv_obj_send_event(
                    field,
                    lvgl::lv_event_code_t_LV_EVENT_RELEASED,
                    input.cast(),
                );
                lvgl::lv_indev_delete(input);
            }
            Ok(())
        })
        .await
        .unwrap();
}

async fn read(
    vfs: &'static xila::virtual_file_system::VirtualFileSystem,
    task: xila::task::TaskIdentifier,
    path: &str,
) -> Vec<u8> {
    let mut bytes = Vec::new();
    File::read_from_path(vfs, task, path, &mut bytes)
        .await
        .unwrap();
    bytes
}

fn encode_best(best: u32) -> Vec<u8> {
    let mut bytes = b"SRPT".to_vec();
    bytes.extend_from_slice(&best.to_le_bytes());
    bytes
}

#[task::test]
async fn real_serpent_guest_moves_pauses_eats_restarts_and_saves_the_best_score() {
    let mut standard = testing::initialize(false, false).await;
    let manager = support::manager().await;
    let context = support::context(&standard, Some(manager));
    standard.context = context;
    let task = context.task_manager.get_current_task_identifier().await;
    let vfs = context.virtual_file_system;
    vfs.ensure_user_application_directories(task, xila::users::UserIdentifier::ROOT, "serpent")
        .await
        .unwrap();
    let binary = applications::build("xila-serpent").unwrap();
    testing::load_file(vfs, binary, "/applications/executables/serpent")
        .await
        .unwrap();
    wasm::WasmExecutable::new(wasm::WasmiEngine::DEFAULT)
        .mount(context, task, "/applications/executables/wasm")
        .await
        .unwrap();
    let audio = playback::mount(context, task).await;
    let second_standard = standard.duplicate().await.unwrap();
    let handle = xila::executable::execute(
        context,
        "/applications/executables/wasm",
        vec![
            "--developer-mode".into(),
            "/applications/executables/serpent".into(),
            "--".into(),
            "--measure".into(),
        ],
        standard,
        None,
    )
    .await
    .unwrap();

    // The game waits for the first direction. No best score file exists yet.
    status(manager, "status.ready").await;
    wait_for_text(manager, &score_text(0, 0)).await;
    let start = scene(manager).await;
    assert_eq!(start.segments.len(), 3);
    assert!(start.segments.iter().all(|&(_, y)| y == 10));
    let mut columns: Vec<i32> = start.segments.iter().map(|&(x, _)| x).collect();
    columns.sort_unstable();
    assert_eq!(columns, [14, 15, 16]);
    assert!(!start.segments.contains(&start.food));
    xila::task::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        scene(manager).await.segments,
        start.segments,
        "the line waits for the first direction"
    );

    // Steer toward the food with the on-screen buttons. The head is the cell
    // that a segment object takes at each move.
    let mut pilot = Pilot {
        previous: start.segments.clone(),
        direction: (1, 0),
        head: (16, 10),
        clicked: false,
    };
    while pilot.head == (16, 10) {
        pilot.steer(manager).await;
    }

    // Pause stops the movement, and Resume restarts it. The line is still near
    // the middle of the field, so the next step cannot end the game.
    click(manager, &localization::text("serpent", "controls.pause")).await;
    status(manager, "status.paused").await;
    xila::task::sleep(Duration::from_millis(100)).await;
    let paused = scene(manager).await.segments;
    xila::task::sleep(Duration::from_millis(600)).await;
    assert_eq!(scene(manager).await.segments, paused);
    click(manager, &localization::text("serpent", "controls.resume")).await;
    wait_for_scene(manager, |current| current.segments != paused).await;

    // Keep steering until the line eats.
    let grown = loop {
        let current = pilot.steer(manager).await;
        if current.segments.len() == 4 {
            break current;
        }
    };
    assert_eq!(grown.segments.len(), 4, "the line grows when it eats");
    playback::hear(audio).await;
    wait_for_text(manager, &score_text(1, 1)).await;

    // Let the line run into a wall: the game ends and shows its message. The
    // line may eat more food on the way, so the final score is read from the
    // best score file, which the game writes when it ends.
    status(manager, "status.game_over").await;
    let best = u32::from_le_bytes(
        read(vfs, task, BEST_SCORE_PATH).await[4..8]
            .try_into()
            .unwrap(),
    );
    assert!(best >= 1);
    assert_eq!(read(vfs, task, BEST_SCORE_PATH).await, encode_best(best));
    wait_for_text(manager, &score_text(best, best)).await;
    let over = scene(manager).await.segments;
    xila::task::sleep(Duration::from_millis(500)).await;
    assert_eq!(scene(manager).await.segments, over, "a finished game stops");

    // Restart reuses the objects: the new game shows three segments, and the
    // other objects of the earlier game stay hidden for reuse.
    click(manager, &localization::text("serpent", "controls.restart")).await;
    status(manager, "status.ready").await;
    wait_for_text(manager, &score_text(0, best)).await;
    let restarted = scene(manager).await;
    assert_eq!(restarted.segments.len(), 3);
    assert_eq!(hidden_segments(manager).await, over.len() - 3);

    // A swipe on the field starts the new game: press, then move up by more
    // than two cells.
    let before = scene(manager).await;
    swipe_up(manager).await;
    let moved = wait_for_scene(manager, |current| current.segments != before.segments).await;
    let head_before = before.segments.iter().map(|&(_, y)| y).min().unwrap();
    assert_eq!(
        moved.segments.iter().map(|&(_, y)| y).min().unwrap(),
        head_before - 1
    );

    // Closing the window ends the guest with status 0.
    let root = window_root(manager).await;
    manager
        .with_lvgl(|lvgl| manager.send_window_close_request(lvgl, root as _))
        .await
        .unwrap();
    let mut join = core::pin::pin!(handle.join());
    for _ in 0..400 {
        if let Poll::Ready(exit) = poll_fn(|cx| Poll::Ready(join.as_mut().poll(cx))).await {
            assert_eq!(exit, 0);
            assert_eq!(window_count(manager).await, 0);
            // The guest released its stream, so the test can reserve each one.
            let _streams = playback::reserve_streams(audio);
            // A later launch loads the stored best score.
            let handle = xila::executable::execute(
                context,
                "/applications/executables/wasm",
                vec![
                    "--developer-mode".into(),
                    "/applications/executables/serpent".into(),
                ],
                second_standard,
                None,
            )
            .await
            .unwrap();
            wait_for_text(manager, &score_text(0, best)).await;
            let root = window_root(manager).await;
            manager
                .with_lvgl(|lvgl| manager.send_window_close_request(lvgl, root as _))
                .await
                .unwrap();
            assert_eq!(handle.join().await, 0);
            return;
        }
        xila::task::sleep(Duration::from_millis(5)).await;
    }
    panic!("Serpent did not close");
}
