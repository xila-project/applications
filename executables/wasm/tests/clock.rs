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

use core::{ffi::CStr, future::poll_fn, task::Poll, time::Duration};
use xila::graphics::{Manager, lvgl};
use xila::task;

fn text(key: &str) -> String {
    localization::text("clock", key)
}

unsafe fn find_label(root: *mut lvgl::lv_obj_t, text: &str, contains: bool) -> *mut lvgl::lv_obj_t {
    unsafe {
        if lvgl::lv_obj_has_class(root, &lvgl::lv_label_class) {
            let label = CStr::from_ptr(lvgl::lv_label_get_text(root)).to_bytes();
            if if contains {
                label
                    .windows(text.len())
                    .any(|window| window == text.as_bytes())
            } else {
                label == text.as_bytes()
            } {
                return root;
            }
        }
        for index in 0..lvgl::lv_obj_get_child_count(root) {
            let found = find_label(lvgl::lv_obj_get_child(root, index as i32), text, contains);
            if !found.is_null() {
                return found;
            }
        }
        core::ptr::null_mut()
    }
}

async fn wait_label(manager: &Manager, text: &str, contains: bool) {
    for _ in 0..1000 {
        if manager
            .with_lvgl(|lvgl| manager.get_window_count(lvgl))
            .await
            .unwrap()
            != 0
        {
            let root = manager
                .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
                .await
                .unwrap() as *mut lvgl::lv_obj_t;
            let found = {
                let _lock = manager.synchronous_lock();
                unsafe { !find_label(root, text, contains).is_null() }
            };
            if found {
                return;
            }
        }
        xila::task::sleep(Duration::from_millis(10)).await;
    }
    panic!("Clock did not display {text:?}");
}

/// Depth-first search for the first object of `class`.
unsafe fn find_class(
    root: *mut lvgl::lv_obj_t,
    class: *const lvgl::lv_obj_class_t,
    found: &mut Vec<*mut lvgl::lv_obj_t>,
) {
    unsafe {
        if lvgl::lv_obj_has_class(root, class) {
            found.push(root);
        }
        for index in 0..lvgl::lv_obj_get_child_count(root) {
            find_class(lvgl::lv_obj_get_child(root, index as i32), class, found);
        }
    }
}

/// Activates tab `index` and returns its page.
unsafe fn open_tab(root: *mut lvgl::lv_obj_t, index: i32) -> *mut lvgl::lv_obj_t {
    unsafe {
        let mut tabviews = Vec::new();
        find_class(root, &lvgl::lv_tabview_class, &mut tabviews);
        assert_eq!(tabviews.len(), 1);
        let tabs = tabviews[0];
        assert_eq!(lvgl::lv_tabview_get_tab_count(tabs), 5);
        lvgl::lv_tabview_set_active(tabs, index as u32, false);
        lvgl::lv_obj_get_child(lvgl::lv_tabview_get_content(tabs), index)
    }
}

/// Selects roller values in a tab's picker, in on-screen order.
async fn set_rollers(manager: &Manager, tab: i32, values: &[u32]) {
    let root = manager
        .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
        .await
        .unwrap() as *mut lvgl::lv_obj_t;
    let _lock = manager.synchronous_lock();
    unsafe {
        let page = open_tab(root, tab);
        let mut rollers = Vec::new();
        find_class(page, &lvgl::lv_roller_class, &mut rollers);
        assert_eq!(rollers.len(), values.len());
        for (roller, value) in rollers.into_iter().zip(values) {
            lvgl::lv_roller_set_selected(roller, *value, false);
        }
    }
}

/// The Gregorian year in UTC of a Unix time in seconds.
fn year_at(seconds: u64) -> u64 {
    let mut days = seconds / 86_400;
    let mut year = 1970_u64;
    loop {
        let leap =
            year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
        let length = if leap { 366 } else { 365 };
        if days < length {
            return year;
        }
        days -= length;
        year += 1;
    }
}

fn current_year() -> u64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    year_at(now.as_secs())
}

#[test]
fn year_changes_at_the_first_of_january() {
    for (seconds, year) in [
        (0, 1970),
        (1_798_761_599, 2026),
        (1_798_761_600, 2027),
        (1_861_919_999, 2028),
        (1_861_920_000, 2029),
    ] {
        assert_eq!(year_at(seconds), year);
    }
}

/// Waits for the Republican date of today as the main date of the Clock tab. The Republican year
/// changes in September.
async fn wait_republican_date(manager: &Manager) {
    let years = [current_year() - 1792, current_year() - 1791].map(|year| format!(" {year}, "));
    for _ in 0..1000 {
        let root = manager
            .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
            .await
            .unwrap() as *mut lvgl::lv_obj_t;
        let visible = {
            let _lock = manager.synchronous_lock();
            years.iter().any(|year| unsafe {
                let label = find_label(open_tab(root, 0), year, true);
                !label.is_null()
                    && !lvgl::lv_obj_has_flag(label, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN)
            })
        };
        if visible {
            return;
        }
        xila::task::sleep(Duration::from_millis(10)).await;
    }
    panic!("Clock did not show the Republican date");
}

/// Turns on the last switch of a tab.
async fn turn_on_last_switch(manager: &Manager, tab: i32) {
    let root = manager
        .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
        .await
        .unwrap() as *mut lvgl::lv_obj_t;
    let _lock = manager.synchronous_lock();
    unsafe {
        let mut switches = Vec::new();
        find_class(open_tab(root, tab), &lvgl::lv_switch_class, &mut switches);
        let switch = *switches.last().unwrap();
        lvgl::lv_obj_add_state(switch, lvgl::lv_state_t_LV_STATE_CHECKED);
        lvgl::lv_obj_send_event(
            switch,
            lvgl::lv_event_code_t_LV_EVENT_VALUE_CHANGED,
            core::ptr::null_mut(),
        );
    }
}

/// Waits until a tab has `count` rollers.
async fn wait_rollers(manager: &Manager, tab: i32, count: usize) {
    for _ in 0..1000 {
        let root = manager
            .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
            .await
            .unwrap() as *mut lvgl::lv_obj_t;
        let found = {
            let _lock = manager.synchronous_lock();
            let mut rollers = Vec::new();
            unsafe { find_class(open_tab(root, tab), &lvgl::lv_roller_class, &mut rollers) };
            rollers.len()
        };
        if found == count {
            return;
        }
        xila::task::sleep(Duration::from_millis(10)).await;
    }
    panic!("tab {tab} did not get {count} rollers");
}

/// Activates the Clock tab and waits until the Date tab has no rollers.
async fn wait_date_rollers_gone(manager: &Manager) {
    let root = manager
        .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
        .await
        .unwrap() as *mut lvgl::lv_obj_t;
    for _ in 0..1000 {
        let count = {
            let _lock = manager.synchronous_lock();
            let mut rollers = Vec::new();
            unsafe {
                open_tab(root, 0);
                let mut tabviews = Vec::new();
                find_class(root, &lvgl::lv_tabview_class, &mut tabviews);
                let content = lvgl::lv_tabview_get_content(tabviews[0]);
                let page = lvgl::lv_obj_get_child(content, 1);
                find_class(page, &lvgl::lv_roller_class, &mut rollers);
            }
            rollers.len()
        };
        if count == 0 {
            return;
        }
        xila::task::sleep(Duration::from_millis(10)).await;
    }
    panic!("the Date tab kept its rollers");
}

/// Sets the clock of the guest to `seconds` since 1970.
fn set_clock(context: &xila::executable::ExecutableContext, seconds: i64) {
    context
        .time_manager
        .set_realtime(xila::time::RealtimeSample {
            timestamp: xila::time::Timestamp::new(seconds, 0).unwrap(),
            source: xila::time::ClockSource::Manual,
            resolution: Duration::from_nanos(1),
            accuracy: None,
        })
        .unwrap();
}

async fn wait_first_roller(manager: &Manager, tab: i32, value: u32) {
    for _ in 0..1000 {
        if first_roller(manager, tab).await == value {
            return;
        }
        xila::task::sleep(Duration::from_millis(10)).await;
    }
    panic!("the first roller of tab {tab} did not show {value}");
}

/// Reads the selected value of a tab's first roller.
async fn first_roller(manager: &Manager, tab: i32) -> u32 {
    let root = manager
        .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
        .await
        .unwrap() as *mut lvgl::lv_obj_t;
    let _lock = manager.synchronous_lock();
    unsafe {
        let page = open_tab(root, tab);
        let mut rollers = Vec::new();
        find_class(page, &lvgl::lv_roller_class, &mut rollers);
        lvgl::lv_roller_get_selected(rollers[0])
    }
}

async fn click(manager: &Manager, tab: Option<i32>, text: &str) {
    click_label(manager, tab, text, false).await;
}

async fn click_label(manager: &Manager, tab: Option<i32>, text: &str, contains: bool) {
    let root = manager
        .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
        .await
        .unwrap() as *mut lvgl::lv_obj_t;
    let _lock = manager.synchronous_lock();
    unsafe {
        let parent = if let Some(index) = tab {
            open_tab(root, index)
        } else {
            root
        };
        let label = find_label(parent, text, contains);
        assert!(!label.is_null(), "missing Clock control {text:?}");
        let button = lvgl::lv_obj_get_parent(label);
        lvgl::lv_obj_send_event(
            button,
            lvgl::lv_event_code_t_LV_EVENT_CLICKED,
            core::ptr::null_mut(),
        );
    }
}

#[task::test]
async fn real_clock_guest_runs_stopwatch_timer_saves_alarm_and_closes() {
    let mut standard = testing::initialize(false, false).await;
    let manager = support::manager().await;
    let context = support::context(&standard, Some(manager));
    standard.context = context;
    let task = context.task_manager.get_current_task_identifier().await;
    let binary = applications::build("xila-clock").unwrap();
    testing::load_file(
        context.virtual_file_system,
        binary,
        "/applications/executables/clock",
    )
    .await
    .unwrap();
    wasm::WasmExecutable::new(wasm::WasmiEngine::DEFAULT)
        .mount(context, task, "/applications/executables/wasm")
        .await
        .unwrap();
    let audio = playback::mount(context, task).await;
    let streams = playback::reserve_streams(audio);
    // Launch as a login user; the launcher provisions their private app settings.
    let administrator = context
        .users_manager
        .get_user_identifier("administrator")
        .unwrap();
    context
        .virtual_file_system
        .ensure_user_home(task, administrator)
        .await
        .unwrap();
    context.task_manager.set_user(task, administrator).unwrap();
    let handle = xila::executable::execute(
        context,
        "/applications/executables/wasm",
        vec![
            "--developer-mode".into(),
            "/applications/executables/clock".into(),
        ],
        standard.duplicate().await.unwrap(),
        None,
    )
    .await
    .unwrap();
    wait_label(manager, &text("timer.controls.cancel"), true).await;
    click(manager, Some(3), &text("stopwatch.controls.toggle_pause")).await;
    xila::task::sleep(Duration::from_millis(300)).await;
    click(manager, Some(3), &text("stopwatch.controls.record_lap")).await;
    wait_label(manager, "1: ", true).await;
    click(manager, Some(3), &text("stopwatch.controls.toggle_pause")).await;

    // The Date tab creates its rollers when it becomes active: the day, the
    // month, the decade from the 1790s and the last digit of the year.
    wait_rollers(manager, 1, 4).await;
    // A selection of today follows the clock while the tab is open: 17 March
    // 2030, then the next day.
    set_clock(context, 1_900_000_000);
    wait_first_roller(manager, 1, 16).await;
    set_clock(context, 1_900_000_000 + 86_400);
    wait_first_roller(manager, 1, 17).await;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    set_clock(context, now.as_secs() as i64);
    set_rollers(manager, 1, &[21, 8, 0, 2]).await;
    let first_day = if text("tabs.clock") == "Horloge" {
        "1 Vendémiaire 1, Raisin"
    } else {
        "1 Vendemiaire 1, Raisin"
    };
    wait_label(manager, first_day, true).await;
    // 31 February 2023 moves back to 28 February.
    set_rollers(manager, 1, &[30, 1, 23, 3]).await;
    wait_label(manager, " 231, ", true).await;
    assert_eq!(first_roller(manager, 1).await, 27);
    // The rollers leave host memory with the tab and return with the day.
    wait_date_rollers_gone(manager).await;
    wait_rollers(manager, 1, 4).await;
    assert_eq!(first_roller(manager, 1).await, 27);
    // Go back to today. The Date tab shows its Republican date below the date.
    click(manager, Some(1), &text("clock.controls.today")).await;
    wait_label(manager, &format!(" {}\n", current_year()), true).await;
    // The switch of the Clock tab selects the calendar for each date.
    turn_on_last_switch(manager, 0).await;
    wait_republican_date(manager).await;
    // The same rollers now select by Republican day, month, decade and digit of
    // the year. The sixth complementary day of the sextile year III.
    wait_rollers(manager, 1, 4).await;
    set_rollers(manager, 1, &[5, 12, 0, 3]).await;
    wait_label(manager, " 1795\n", true).await;
    // The year II has five complementary days.
    set_rollers(manager, 1, &[5, 12, 0, 2]).await;
    wait_label(manager, " 1794\n", true).await;
    assert_eq!(first_roller(manager, 1).await, 4);
    wait_date_rollers_gone(manager).await;

    // Select a one-second countdown on the hour, minute and second rollers.
    set_rollers(manager, 4, &[0, 0, 1]).await;
    click(manager, Some(4), &text("timer.controls.start")).await;
    // The alert banner shows catalog messages without their trailing space.
    wait_label(manager, text("alerts.timer_finished").trim(), true).await;
    click(manager, None, &text("alerts.dismiss")).await;
    // The first alert was silent, because it found no free stream. The next
    // alert opens the device and plays the tone.
    drop(streams);
    click(manager, Some(4), &text("timer.controls.start")).await;
    playback::hear(audio).await;
    click(manager, None, &text("alerts.dismiss")).await;

    // The switch saved the first record, so the alarm goes to the other slot.
    // Keep the saved occurrence well ahead of now, including around midnight.
    let current_hour = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        / 3600
        % 24;
    let alarm_hour = (current_hour + 12) % 24;
    set_rollers(manager, 2, &[alarm_hour as u32, 0]).await;
    click(manager, Some(2), &text("alarm.controls.save_and_enable")).await;
    wait_label(
        manager,
        &format!("{}{alarm_hour:02}:00\n", text("alarm.status.enabled")),
        true,
    )
    .await;
    // Clock shows a change before writing it, so wait for the record.
    // New accounts record a home named after the user.
    let settings = "/users/administrator/applications/clock/configuration/settings.0";
    let mut saved = Vec::new();
    for attempt in 0.. {
        saved.clear();
        match xila::virtual_file_system::File::read_from_path(
            context.virtual_file_system,
            task,
            settings,
            &mut saved,
        )
        .await
        {
            Ok(_) if saved.len() == 38 => break,
            _ if attempt < 200 => xila::task::sleep(Duration::from_millis(10)).await,
            result => panic!("settings were not saved: {result:?}, {} bytes", saved.len()),
        }
    }
    assert_eq!(saved.len(), 38, "real WASI persistence record");

    close_and_join(manager, handle).await;
    let reopened = xila::executable::execute(
        context,
        "/applications/executables/wasm",
        vec![
            "--developer-mode".into(),
            "/applications/executables/clock".into(),
        ],
        standard,
        None,
    )
    .await
    .unwrap();
    wait_label(manager, &text("timer.controls.cancel"), true).await;
    wait_republican_date(manager).await;
    // No save action: the new guest must load the existing enabled alarm,
    // both in its status and in the hour picker.
    open_alarm_tab(manager).await;
    wait_label(
        manager,
        &format!("{}{alarm_hour:02}:00\n", text("alarm.status.enabled")),
        true,
    )
    .await;
    assert_eq!(first_roller(manager, 2).await, alarm_hour as u32);
    close_and_join(manager, reopened).await;
}

async fn open_alarm_tab(manager: &Manager) {
    let root = manager
        .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
        .await
        .unwrap() as *mut lvgl::lv_obj_t;
    let _lock = manager.synchronous_lock();
    unsafe {
        open_tab(root, 2);
    }
}

async fn close_and_join(manager: &Manager, handle: xila::task::JoinHandle<isize>) {
    let root = manager
        .with_lvgl(|lvgl| manager.get_window_identifier(lvgl, 0))
        .await
        .unwrap();
    manager
        .with_lvgl(|lvgl| manager.send_window_close_request(lvgl, root))
        .await
        .unwrap();
    let mut join = core::pin::pin!(handle.join());
    for _ in 0..1000 {
        if let Poll::Ready(status) =
            poll_fn(|context| Poll::Ready(join.as_mut().poll(context))).await
        {
            assert_eq!(status, 0);
            assert_eq!(
                manager
                    .with_lvgl(|lvgl| manager.get_window_count(lvgl))
                    .await
                    .unwrap(),
                0
            );
            return;
        }
        xila::task::sleep(Duration::from_millis(10)).await;
    }
    panic!("Clock did not exit on close request");
}
