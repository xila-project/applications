#![cfg(all(
    feature = "session-lock",
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]

//! After the screen turned off, no input reaches the session until the password
//! of its account is correct.

testing_support::instantiate_global_allocator!();

mod support;

use core::{
    ptr::{NonNull, null_mut},
    task::{Context, Poll},
};
use device::screen::{
    BRIGHTNESS_FULL, GET_BRIGHTNESS, GET_RESOLUTION, Point, SET_BRIGHTNESS, SET_DRAWING_AREA,
    WAS_RESIZED,
};
use graphical_shell::ShellExecutable;
use std::sync::Mutex;
use support::{observe_unchanged, wait_for, wait_for_graphics};
use xila::{
    executable::{self, mount_executables},
    file_system::{
        ControlCommand, ControlCommandIdentifier, DirectBaseOperations, DirectCharacterDevice,
        MountOperations, Size,
    },
    graphics::{
        self, ScreenState, Window,
        appearance::ScreenIdle,
        input::{Key, State},
        lvgl,
        modal_dialog::{Dialog, DialogOptions, DialogStatus},
    },
    io_error::{Kind, Result},
    shared::AnyByLayout,
    task,
};

type Object = *mut lvgl::lv_obj_t;

/// A screen with brightness control, which thus can turn off.
struct Screen(Mutex<u8>);

static SCREEN: Screen = Screen(Mutex::new(BRIGHTNESS_FULL));

impl MountOperations for Screen {}
impl DirectCharacterDevice for Screen {}
impl DirectBaseOperations for Screen {
    fn read(&self, _: &mut Context<'_>, _: &mut [u8], _: Size) -> Poll<Result<usize>> {
        Poll::Ready(Err(Kind::Unsupported))
    }

    fn write(&self, _: &mut Context<'_>, bytes: &[u8], _: Size) -> Poll<Result<usize>> {
        Poll::Ready(Ok(bytes.len()))
    }

    fn control(
        &self,
        _: &mut Context<'_>,
        command: ControlCommandIdentifier,
        input: &AnyByLayout,
        output: &mut AnyByLayout,
    ) -> Poll<Result<()>> {
        Poll::Ready(match command {
            GET_RESOLUTION::IDENTIFIER => GET_RESOLUTION::cast_output(output)
                .map(|resolution| *resolution = Point::new(320, 240)),
            WAS_RESIZED::IDENTIFIER => WAS_RESIZED::cast_output(output).map(|resized| *resized = 0),
            SET_DRAWING_AREA::IDENTIFIER => Ok(()),
            GET_BRIGHTNESS::IDENTIFIER => {
                GET_BRIGHTNESS::cast_output(output).map(|level| *level = *self.0.lock().unwrap())
            }
            SET_BRIGHTNESS::IDENTIFIER => {
                SET_BRIGHTNESS::cast_input(input).map(|level| *self.0.lock().unwrap() = *level)
            }
            _ => Err(Kind::Unsupported),
        })
    }
}

static CLICKS: Mutex<u32> = Mutex::new(0);

unsafe extern "C" fn count_click(_: *mut lvgl::lv_event_t) {
    *CLICKS.lock().unwrap() += 1;
}

/// What the display draws while the session is locked.
struct Watch {
    /// The address of the window of the form, or 0 when nothing is watched.
    form: usize,
    renders: u32,
    /// The drawn objects other than the status bar and the form.
    others: u32,
}

static WATCH: Mutex<Watch> = Mutex::new(Watch {
    form: 0,
    renders: 0,
    others: 0,
});

unsafe extern "C" fn watch_render(_: *mut lvgl::lv_event_t) {
    let mut watch = WATCH.lock().unwrap();
    if watch.form == 0 {
        return;
    }
    watch.renders += 1;
    // SAFETY: LVGL sends the event under the graphics lock.
    unsafe {
        let screen = lvgl::lv_screen_active();
        for index in 1..lvgl::lv_obj_get_child_count(screen) as i32 {
            let child = lvgl::lv_obj_get_child(screen, index);
            if child as usize != watch.form
                && !lvgl::lv_obj_has_flag(child, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN)
            {
                watch.others += 1;
            }
        }
    }
}

fn with_lock<T>(manager: &graphics::Manager, read: impl FnOnce() -> T) -> T {
    manager.lock_function_sync(|| Ok(read())).unwrap()
}

/// Whether the object and each of its parents are visible.
fn shown(manager: &graphics::Manager, mut object: Object) -> bool {
    // SAFETY: the test keeps the object live, and the lock covers the read.
    with_lock(manager, || unsafe {
        while !object.is_null()
            && !lvgl::lv_obj_has_flag(object, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN)
        {
            object = lvgl::lv_obj_get_parent(object);
        }
        object.is_null()
    })
}

fn centre(manager: &graphics::Manager, object: Object) -> Point {
    // SAFETY: the test keeps the object live, and the lock covers the read.
    with_lock(manager, || unsafe {
        lvgl::lv_obj_update_layout(object);
        let mut area = lvgl::lv_area_t::default();
        lvgl::lv_obj_get_coords(object, &mut area);
        Point::new(
            ((area.x1 + area.x2) / 2) as i16,
            ((area.y1 + area.y2) / 2) as i16,
        )
    })
}

/// The widgets of the login form or of the lock form in `window`.
#[derive(Clone, Copy)]
struct Form {
    window: Object,
    user_name: Object,
    password: Object,
    button: Object,
    error: Object,
}

impl Form {
    /// # Safety
    ///
    /// The caller holds the graphics lock and `window` is live.
    unsafe fn find(window: Object) -> Option<Self> {
        // SAFETY: guaranteed by the caller.
        unsafe {
            let card = lvgl::lv_obj_get_child(window, 0);
            if card.is_null() {
                return None;
            }
            let child = |index, class| {
                let child = lvgl::lv_obj_get_child_by_type(card, index, class);
                (!child.is_null()).then_some(child)
            };
            Some(Self {
                window,
                user_name: child(0, &raw const lvgl::lv_textarea_class)?,
                password: child(1, &raw const lvgl::lv_textarea_class)?,
                button: child(0, &raw const lvgl::lv_button_class)?,
                error: child(0, &raw const lvgl::lv_label_class)?,
            })
        }
    }

    /// The form of the lock: the only visible object below the status bar.
    async fn wait_for_lock(manager: &graphics::Manager) -> Self {
        wait_for_graphics(manager, "the form of the lock", || {
            // SAFETY: wait_for_graphics holds the lock over the live screen.
            unsafe {
                let screen = lvgl::lv_screen_active();
                let mut visible = (1..lvgl::lv_obj_get_child_count(screen) as i32)
                    .map(|index| lvgl::lv_obj_get_child(screen, index))
                    .filter(|&child| {
                        !lvgl::lv_obj_has_flag(child, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN)
                    });
                let form = Self::find(visible.next()?)?;
                assert!(visible.next().is_none(), "The lock shows only its form");
                Some(form)
            }
        })
        .await
    }

    fn set_password(self, manager: &graphics::Manager, password: &str) {
        let password = std::ffi::CString::new(password).unwrap();
        // SAFETY: the form is live under the lock.
        with_lock(manager, || unsafe {
            lvgl::lv_textarea_set_text(self.password, password.as_ptr());
        });
    }

    fn password_length(self, manager: &graphics::Manager) -> usize {
        // SAFETY: the form is live under the lock.
        with_lock(manager, || unsafe {
            core::ffi::CStr::from_ptr(lvgl::lv_textarea_get_text(self.password)).count_bytes()
        })
    }

    /// Whether the shell read each event of the window of the form.
    fn has_no_event(self, manager: &graphics::Manager) -> bool {
        let window = NonNull::new(self.window.cast()).unwrap();
        // SAFETY: the form is live under the lock.
        with_lock(manager, || unsafe { Window::peek_event(window).is_none() })
    }

    async fn click(self, manager: &graphics::Manager) {
        let target = centre(manager, self.button);
        manager.inject_pointer_click(target).await.unwrap();
    }
}

async fn set_screen_off_time(manager: &graphics::Manager, off_seconds: u16) {
    let mut guard = manager.lock().await;
    manager.set_screen_idle(
        &mut guard,
        ScreenIdle {
            dim_seconds: 0,
            off_seconds,
        },
    );
}

/// Leave the screen without input until it turns off.
async fn turn_screen_off(manager: &graphics::Manager) {
    set_screen_off_time(manager, 1).await;
    wait_for("the screen to turn off", async || {
        (manager.get_screen_state() == ScreenState::Off).then_some(())
    })
    .await;
}

/// Wake the screen with a key, then keep it on.
async fn wake_screen(manager: &graphics::Manager) {
    manager.inject_key_press(Key::Home).await.unwrap();
    wait_for("the screen to wake", async || {
        (manager.get_screen_state() == ScreenState::Awake).then_some(())
    })
    .await;
    set_screen_off_time(manager, 0).await;
}

async fn dialog_status(manager: &graphics::Manager, dialog: &Dialog) -> DialogStatus {
    manager
        .with_lvgl(|session| Ok(dialog.get_status(session)))
        .await
        .unwrap()
}

#[task::test]
async fn only_the_password_opens_the_session_after_the_screen_turned_off() {
    let standard = testing::initialize(false, false).await;
    let context = standard.context;
    let task_manager = context.task_manager;
    let file_system = context.virtual_file_system;
    let current_task = task_manager.get_current_task_identifier().await;
    // The first boot assistant has its own tests: mark it as closed.
    #[cfg(feature = "first-boot-assistant")]
    xila::virtual_file_system::File::write_to_path(
        file_system,
        current_task,
        settings::FIRST_BOOT_MARKER_PATH,
        b"done",
    )
    .await
    .unwrap();

    let time = Box::leak(Box::new(
        xila::time::Manager::new(&testing_support::TimeDevice).unwrap(),
    ));
    let manager: &'static graphics::Manager = Box::leak(Box::new(
        graphics::initialize_with_input_devices(time, &SCREEN, &[], 1024, true).await,
    ));
    graphics::set_ffi_manager(manager);
    manager.enable_on_screen_keyboard().await;
    // SAFETY: the callback uses only static data, and the display stays live.
    with_lock(manager, || unsafe {
        lvgl::lv_display_add_event_cb(
            lvgl::lv_display_get_default(),
            Some(watch_render),
            lvgl::lv_event_code_t_LV_EVENT_RENDER_START,
            null_mut(),
        );
    });
    task_manager
        .spawn(current_task, "Graphics", None, |_| {
            manager.r#loop(task::Manager::sleep)
        })
        .await
        .unwrap();

    mount_executables!(
        context,
        file_system,
        current_task,
        &[(
            &"/applications/executables/graphical_shell",
            ShellExecutable
        )]
    )
    .await
    .unwrap();
    for directory in [
        "/configuration/shared",
        "/configuration/shared/applications",
        "/configuration/shared/applications/shortcuts",
        "/applications/bundles",
    ] {
        match file_system.create_directory(current_task, &directory).await {
            Ok(()) | Err(Kind::AlreadyExists) => {}
            Err(error) => panic!("Could not create {directory}: {error:?}"),
        }
    }
    let _shell = executable::execute(
        context,
        "/applications/executables/graphical_shell",
        vec![],
        standard,
        None,
    )
    .await
    .unwrap();

    let login = wait_for_graphics(manager, "the login screen", || {
        // SAFETY: wait_for_graphics holds the lock over the live screen.
        unsafe {
            let body = lvgl::lv_obj_get_child(lvgl::lv_screen_active(), 1);
            let window = (!body.is_null()).then(|| lvgl::lv_obj_get_child(body, 0))?;
            (!window.is_null()).then(|| Form::find(window))?
        }
    })
    .await;
    // SAFETY: the form is live under the lock.
    with_lock(manager, || unsafe {
        lvgl::lv_textarea_set_text(login.user_name, c"administrator".as_ptr());
    });
    login.set_password(manager, testing::administrator_password());
    login.click(manager).await;
    // The home indicator is the first object of the desk on the top layer.
    wait_for_graphics(manager, "the desktop", || {
        // SAFETY: wait_for_graphics holds the lock over the top layer.
        (unsafe { lvgl::lv_obj_get_child_count(lvgl::lv_layer_top()) } > 0).then_some(())
    })
    .await;

    // An application with a button and a text input.
    let window = manager
        .with_lvgl(|lvgl| manager.create_window(lvgl))
        .await
        .unwrap();
    // SAFETY: the test owns the live window and holds the lock.
    let (button, input) = with_lock(manager, || unsafe {
        let button = lvgl::lv_button_create(window.as_object());
        lvgl::lv_obj_set_size(button, 100, 40);
        lvgl::lv_obj_add_event_cb(
            button,
            Some(count_click),
            lvgl::lv_event_code_t_LV_EVENT_CLICKED,
            null_mut(),
        );
        let input = lvgl::lv_textarea_create(window.as_object());
        lvgl::lv_obj_align(input, lvgl::lv_align_t_LV_ALIGN_TOP_MID, 0, 60);
        lvgl::lv_obj_set_size(input, 200, 40);
        (button, input)
    });
    let at_rest = || {
        shown(manager, window.as_object())
            // SAFETY: the test owns the live window and holds the lock.
            && with_lock(manager, || unsafe {
                lvgl::lv_obj_update_layout(window.as_object());
                lvgl::lv_obj_get_y(window.as_object()) == 0
            })
    };
    wait_for("the application in front", async || at_rest().then_some(())).await;
    let button_centre = centre(manager, button);
    manager.inject_pointer_click(button_centre).await.unwrap();
    wait_for("the click in the application", async || {
        (*CLICKS.lock().unwrap() == 1).then_some(())
    })
    .await;

    // The lock is off by default.
    turn_screen_off(manager).await;
    observe_unchanged(async || assert!(shown(manager, window.as_object()))).await;
    wake_screen(manager).await;
    observe_unchanged(async || assert!(shown(manager, window.as_object()))).await;

    // Select the lock as the user of the session.
    let user = context
        .users_manager
        .get_user_identifier("administrator")
        .unwrap();
    task_manager.set_user(current_task, user).unwrap();
    settings::set_session_lock(context, current_task, true)
        .await
        .unwrap();

    // The on-screen keyboard is open when the screen turns off.
    let input_centre = centre(manager, input);
    manager.inject_pointer_click(input_centre).await.unwrap();
    let keyboard = wait_for_graphics(manager, "the on-screen keyboard", || {
        // SAFETY: wait_for_graphics holds the lock over the top layer.
        unsafe {
            let keyboard = lvgl::lv_obj_get_child_by_type(
                lvgl::lv_layer_top(),
                0,
                &raw const lvgl::lv_keyboard_class,
            );
            (!keyboard.is_null()
                && !lvgl::lv_obj_has_flag(keyboard, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN))
            .then_some(keyboard)
        }
    })
    .await;
    turn_screen_off(manager).await;
    // The session is hidden before the screen wakes.
    let form = Form::wait_for_lock(manager).await;
    wait_for("the keyboard to close", async || {
        (!shown(manager, keyboard)).then_some(())
    })
    .await;
    wake_screen(manager).await;
    WATCH.lock().unwrap().form = form.window as usize;

    // A list, a window and a dialog that open now are never drawn and get no
    // input. The list is a child of the screen.
    // SAFETY: the test owns the live window and holds the lock.
    let dropdown = with_lock(manager, || unsafe {
        let dropdown = lvgl::lv_dropdown_create(window.as_object());
        lvgl::lv_dropdown_open(dropdown);
        // Draw before the next pass of the shell can hide the list.
        lvgl::lv_refr_now(lvgl::lv_display_get_default());
        dropdown
    });
    let second = manager
        .with_lvgl(|lvgl| manager.create_window(lvgl))
        .await
        .unwrap();
    let dialog = manager
        .with_lvgl(|session| {
            // SAFETY: the session holds the lock and the screen is live.
            unsafe {
                Dialog::create(
                    session,
                    lvgl::lv_screen_active(),
                    DialogOptions {
                        title: c"Dialog",
                        message: c"Close this dialog.",
                        buttons: &[c"Close"],
                        destructive: false,
                    },
                )
            }
        })
        .await
        .unwrap();
    for key in [Key::Enter, Key::Escape, Key::Home, Key::End] {
        manager.inject_key_press(key).await.unwrap();
    }
    manager.inject_pointer_click(button_centre).await.unwrap();
    // The gesture that shows the desk or the overview.
    manager
        .inject_pointer_move(Point::new(160, 239))
        .await
        .unwrap();
    manager.inject_pointer_button(State::Pressed).await.unwrap();
    task::sleep(core::time::Duration::from_millis(100)).await;
    manager
        .inject_pointer_move(Point::new(160, 60))
        .await
        .unwrap();
    task::sleep(core::time::Duration::from_millis(100)).await;
    manager
        .inject_pointer_button(State::Released)
        .await
        .unwrap();
    observe_unchanged(async || {
        assert!(!shown(manager, window.as_object()));
        assert!(!shown(manager, second.as_object()));
        assert!(shown(manager, form.window));
        assert_eq!(Form::wait_for_lock(manager).await.window, form.window);
        assert_eq!(dialog_status(manager, &dialog).await, DialogStatus::Pending);
    })
    .await;
    assert_eq!(*CLICKS.lock().unwrap(), 1);
    {
        let mut watch = WATCH.lock().unwrap();
        assert!(watch.renders > 0, "the display must draw during the lock");
        assert_eq!(watch.others, 0, "the display drew the session");
        watch.form = 0;
    }
    // SAFETY: the dropdown is live under the lock. It deletes its list.
    with_lock(manager, || unsafe { lvgl::lv_obj_delete(dropdown) });

    // The field is empty after the screen turned off again.
    form.set_password(manager, testing::administrator_password());
    turn_screen_off(manager).await;
    wait_for("the empty password field", async || {
        (form.password_length(manager) == 0).then_some(())
    })
    .await;
    wake_screen(manager).await;

    // A wrong password keeps the lock.
    form.set_password(manager, &"a".repeat(8));
    assert!(!shown(manager, form.error));
    form.click(manager).await;
    wait_for("the error of the wrong password", async || {
        shown(manager, form.error).then_some(())
    })
    .await;
    observe_unchanged(async || assert!(!shown(manager, window.as_object()))).await;

    // The keypad alone opens the session.
    form.set_password(manager, &"a".repeat(0));
    // SAFETY: the form is live under the lock.
    with_lock(manager, || unsafe {
        lvgl::lv_group_focus_obj(form.password);
    });
    let password = testing::administrator_password();
    manager.inject_text(password).await.unwrap();
    // The window of the form queues one event for each typed character and drops
    // `Enter` when its queue is full: wait until the shell read them.
    wait_for("the shell to read the text of the password", async || {
        (form.password_length(manager) == password.len() && form.has_no_event(manager))
            .then_some(())
    })
    .await;
    manager.inject_key_press(Key::Next).await.unwrap();
    manager.inject_key_press(Key::Enter).await.unwrap();
    wait_for("the second application after the password", async || {
        shown(manager, second.as_object()).then_some(())
    })
    .await;

    // The dialog that opened during the lock gets the keypad now.
    manager.inject_key_press(Key::Escape).await.unwrap();
    wait_for("Escape to close the dialog", async || {
        (dialog_status(manager, &dialog).await == DialogStatus::Cancelled).then_some(())
    })
    .await;
    drop(second);
    wait_for(
        "the first application after the second one closed",
        async || at_rest().then_some(()),
    )
    .await;

    // The pointer alone opens the session too, and the button works again.
    turn_screen_off(manager).await;
    let form = Form::wait_for_lock(manager).await;
    wake_screen(manager).await;
    form.set_password(manager, password);
    form.click(manager).await;
    wait_for("the application after the password", async || {
        at_rest().then_some(())
    })
    .await;
    manager.inject_pointer_click(button_centre).await.unwrap();
    wait_for("the click after the lock", async || {
        (*CLICKS.lock().unwrap() == 2).then_some(())
    })
    .await;

    manager
        .with_lvgl(|session| {
            dialog.delete(session);
            Ok(())
        })
        .await
        .unwrap();
}
