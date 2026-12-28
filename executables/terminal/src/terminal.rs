use crate::{
    command_input::{CommandInput, CommandOutput},
    decoder::Decoder,
    error::{Error, Result},
};
use alloc::{boxed::Box, collections::vec_deque::VecDeque, string::String};
use core::ffi::CStr;
use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex, rwlock::RwLock};
use xila::file_system::character_device::TerminalAttributes;
use xila::graphics::OwnedWindow;
use xila::graphics::fonts::get_font_monospace_medium;
use xila::graphics::{
    self, EventKind,
    color::Color,
    lvgl::{self, lv_obj_t},
};
use xila::internationalization::t;

struct TerminalWidgets {
    buffer: String,
    display: *mut lvgl::lv_obj_t,
    input: *mut lvgl::lv_obj_t,
    send: *mut lvgl::lv_obj_t,
    clear: *mut lvgl::lv_obj_t,
    complete: *mut lvgl::lv_obj_t,
    #[cfg(feature = "terminal-interrupt")]
    stop: *mut lvgl::lv_obj_t,
}

pub(crate) struct Inner {
    /// `None` after [`Terminal::shut_down`]. The widget pointers then dangle.
    window: Option<OwnedWindow>,
    buffer: String,
    display: *mut lvgl::lv_obj_t,
    input: *mut lvgl::lv_obj_t,
    send: *mut lvgl::lv_obj_t,
    clear: *mut lvgl::lv_obj_t,
    complete: *mut lvgl::lv_obj_t,
    #[cfg(feature = "terminal-interrupt")]
    stop: *mut lvgl::lv_obj_t,
    /// The task that the Stop button interrupts.
    #[cfg(feature = "terminal-interrupt")]
    foreground: Option<xila::task::ForegroundTask>,
    validated_input: VecDeque<u8>,
    command_input: Box<CommandInput>,
    command_output: CommandOutput,
    decoder: Decoder,
}

pub struct Terminal {
    pub(crate) input_waiters: xila::file_system::WaitQueue<16>,
    pub(crate) graphics_waiters: xila::file_system::WaitQueue<16>,
    pub(crate) input_closed: portable_atomic::AtomicBool,
    inner: RwLock<CriticalSectionRawMutex, Inner>,
    graphics_manager: &'static graphics::Manager,
}

unsafe impl Send for Terminal {}

unsafe impl Sync for Terminal {}

impl Terminal {
    pub async fn new(graphics_manager: &'static graphics::Manager) -> Result<Self> {
        Self::new_with(graphics_manager, Self::build_widgets).await
    }

    async fn new_with(
        graphics_manager: &'static graphics::Manager,
        build: impl FnOnce(
            &mut OwnedWindow,
            &mut graphics::GraphicsGuard<'_>,
        ) -> Result<TerminalWidgets>,
    ) -> Result<Self> {
        let mut guard = graphics_manager.lock().await;
        let inner = {
            let mut window = guard.with_lvgl(|lvgl| graphics_manager.create_window(lvgl))??;
            let widgets = match build(&mut window, &mut guard) {
                Ok(widgets) => widgets,
                Err(error) => {
                    // Delete the window in the current session instead of
                    // letting `OwnedWindow::drop` queue it behind the held lock.
                    let _ = guard.with_lvgl(|lvgl| window.delete(lvgl));
                    return Err(error);
                }
            };

            let command_input = Box::new(CommandInput::new());
            unsafe { command_input.attach(widgets.input) };
            Inner {
                window: Some(window),
                buffer: widgets.buffer,
                display: widgets.display,
                input: widgets.input,
                send: widgets.send,
                clear: widgets.clear,
                complete: widgets.complete,
                #[cfg(feature = "terminal-interrupt")]
                stop: widgets.stop,
                #[cfg(feature = "terminal-interrupt")]
                foreground: None,
                validated_input: VecDeque::with_capacity(128),
                command_input,
                command_output: CommandOutput::default(),
                decoder: Decoder::default(),
            }
        };

        Ok(Self {
            input_waiters: xila::file_system::WaitQueue::new(),
            graphics_waiters: xila::file_system::WaitQueue::new(),
            input_closed: portable_atomic::AtomicBool::new(false),
            inner: RwLock::new(inner),
            graphics_manager,
        })
    }

    fn build_widgets(
        window: &mut OwnedWindow,
        guard: &mut graphics::GraphicsGuard<'_>,
    ) -> Result<TerminalWidgets> {
        guard
            .with_lvgl(|lvgl| {
                window.set_application_name(lvgl, "Terminal");
                window.set_icon(lvgl, ">_", Color::BLACK)
            })
            .map_err(|_| Error::FailedToCreateObject)?;
        unsafe {
            lvgl::lv_obj_set_flex_flow(
                window.as_object(),
                lvgl::lv_flex_flow_t_LV_FLEX_FLOW_COLUMN,
            );
            // Edge-to-edge window chrome: the shared window class already
            // flattens border and radius, only the container padding remains.
            lvgl::lv_obj_set_style_pad_all(window.as_object_mutable(), 0, lvgl::LV_STATE_DEFAULT);
        }

        let compact = unsafe {
            lvgl::lv_obj_update_layout(window.as_object_mutable());
            lvgl::lv_obj_set_style_pad_row(window.as_object_mutable(), 0, lvgl::LV_STATE_DEFAULT);
            lvgl::lv_obj_get_width(window.as_object_mutable()) < 560
        };
        let spacing = if compact { 6 } else { 10 };

        let container = unsafe {
            let container = lvgl::lv_obj_create(window.as_object_mutable());
            if container.is_null() {
                return Err(crate::error::Error::FailedToCreateObject);
            }

            lvgl::lv_obj_set_width(container, lvgl::lv_pct(100));
            lvgl::lv_obj_set_flex_grow(container, 1);
            lvgl::lv_obj_set_flex_flow(container, lvgl::lv_flex_flow_t_LV_FLEX_FLOW_COLUMN);
            // The output sits on the darker background surface, inset from
            // the window edges, without the card border and radius.
            graphics::theme::set_surface(container, graphics::theme::Surface::Background);
            lvgl::lv_obj_set_style_pad_all(container, spacing, lvgl::LV_STATE_DEFAULT);
            lvgl::lv_obj_set_style_border_width(container, 0, lvgl::LV_STATE_DEFAULT);
            lvgl::lv_obj_set_style_radius(container, 0, lvgl::LV_STATE_DEFAULT);

            container
        };

        let mut buffer = String::with_capacity(80 * 24);
        buffer.push('\0'); // Initialize with null terminator for LVGL

        let display = unsafe {
            let label = lvgl::lv_label_create(container);

            if label.is_null() {
                return Err(crate::error::Error::FailedToCreateObject);
            }

            lvgl::lv_obj_set_width(label, lvgl::lv_pct(100));
            lvgl::lv_label_set_text_static(label, buffer.as_ptr() as *const core::ffi::c_char);
            lvgl::lv_obj_set_style_text_font(
                label,
                get_font_monospace_medium(),
                lvgl::LV_STATE_DEFAULT,
            );

            label
        };

        // Command bar: the field, then Stop, Clear and the primary Send action.
        #[cfg(feature = "terminal-interrupt")]
        let stop;
        let (input, send, clear, complete) = unsafe {
            let bar = lvgl::lv_obj_create(window.as_object_mutable());
            if bar.is_null() {
                return Err(crate::error::Error::FailedToCreateObject);
            }
            lvgl::lv_obj_set_size(bar, lvgl::lv_pct(100), lvgl::LV_SIZE_CONTENT);
            lvgl::lv_obj_set_flex_flow(bar, lvgl::lv_flex_flow_t_LV_FLEX_FLOW_ROW);
            lvgl::lv_obj_set_flex_align(
                bar,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_START,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
            );
            lvgl::lv_obj_set_style_pad_all(bar, spacing, lvgl::LV_STATE_DEFAULT);
            lvgl::lv_obj_set_style_pad_column(bar, spacing, lvgl::LV_STATE_DEFAULT);
            lvgl::lv_obj_set_style_border_width(bar, 0, lvgl::LV_STATE_DEFAULT);
            lvgl::lv_obj_set_style_radius(bar, 0, lvgl::LV_STATE_DEFAULT);
            lvgl::lv_obj_remove_flag(bar, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_SCROLLABLE);

            let input = lvgl::lv_textarea_create(bar);

            if input.is_null() {
                return Err(crate::error::Error::FailedToCreateObject);
            }

            lvgl::lv_textarea_set_placeholder_text(
                input,
                t!(c"input.command_placeholder").as_ptr(),
            );
            lvgl::lv_obj_set_flex_grow(input, 1);
            lvgl::lv_textarea_set_one_line(input, true);
            lvgl::lv_textarea_set_password_show_time(input, 0);
            lvgl::lv_obj_set_style_text_font(
                input,
                get_font_monospace_medium(),
                lvgl::LV_STATE_DEFAULT,
            );

            #[cfg(feature = "terminal-interrupt")]
            {
                stop = Self::stop_button(bar)?;
            }

            let clear = Self::icon_button(bar, lvgl::LV_SYMBOL_TRASH)?;
            lvgl::lv_theme_shadcn_set_variant(
                clear,
                lvgl::lv_theme_shadcn_variant_t_LV_THEME_SHADCN_VARIANT_OUTLINE,
            );
            let complete = Self::icon_button(bar, lvgl::LV_SYMBOL_LIST)?;
            lvgl::lv_theme_shadcn_set_variant(
                complete,
                lvgl::lv_theme_shadcn_variant_t_LV_THEME_SHADCN_VARIANT_OUTLINE,
            );
            let send = Self::icon_button(bar, lvgl::LV_SYMBOL_NEW_LINE)?;

            (input, send, clear, complete)
        };

        Ok(TerminalWidgets {
            buffer,
            display,
            input,
            send,
            clear,
            complete,
            #[cfg(feature = "terminal-interrupt")]
            stop,
        })
    }

    /// The button that interrupts the command that runs. It is hidden until the
    /// shell first selects a task: a shell without this control never does, and
    /// the button could never work.
    ///
    /// # Safety
    /// `parent` must be live and the caller must hold the LVGL lock.
    #[cfg(feature = "terminal-interrupt")]
    unsafe fn stop_button(parent: *mut lv_obj_t) -> Result<*mut lv_obj_t> {
        unsafe {
            let button = Self::icon_button(parent, t!(c"actions.stop").to_bytes_with_nul())?;
            lvgl::lv_theme_shadcn_set_variant(
                button,
                lvgl::lv_theme_shadcn_variant_t_LV_THEME_SHADCN_VARIANT_OUTLINE,
            );
            lvgl::lv_obj_add_state(button, lvgl::lv_state_t_LV_STATE_DISABLED);
            lvgl::lv_obj_add_flag(button, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN);
            Ok(button)
        }
    }

    /// Enable Stop while a task is selected. In raw mode, the program reads the
    /// keys and no key interrupts it, so Stop is disabled too.
    ///
    /// # Safety
    /// The window must be open and the caller must hold the LVGL lock.
    #[cfg(feature = "terminal-interrupt")]
    unsafe fn update_stop_button(inner: &Inner) {
        let enabled = inner.foreground.is_some() && inner.command_input.attributes().is_canonical();
        unsafe {
            if enabled {
                lvgl::lv_obj_remove_state(inner.stop, lvgl::lv_state_t_LV_STATE_DISABLED);
            } else {
                lvgl::lv_obj_add_state(inner.stop, lvgl::lv_state_t_LV_STATE_DISABLED);
            }
        }
    }

    #[cfg(feature = "terminal-interrupt")]
    pub(crate) fn set_foreground_task(
        &self,
        foreground: Option<xila::task::ForegroundTask>,
    ) -> Result<()> {
        let mut inner = self.inner.try_write().map_err(|_| Error::WouldBlock)?;
        let _lock = self.graphics_manager.try_lock().ok_or(Error::WouldBlock)?;
        Self::check_open(&inner)?;
        inner.foreground = foreground;
        // SAFETY: the window is open and `_lock` holds the graphics lock.
        unsafe {
            if inner.foreground.is_some() {
                lvgl::lv_obj_remove_flag(inner.stop, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN);
            }
            Self::update_stop_button(&inner);
        }
        Ok(())
    }

    /// A toolbar button showing one symbol.
    ///
    /// # Safety
    /// `parent` must be live and the caller must hold the LVGL lock.
    unsafe fn icon_button(parent: *mut lv_obj_t, symbol: &[u8]) -> Result<*mut lv_obj_t> {
        unsafe {
            let button = lvgl::lv_button_create(parent);
            if button.is_null() {
                return Err(Error::FailedToCreateObject);
            }
            let label = lvgl::lv_label_create(button);
            if label.is_null() {
                return Err(Error::FailedToCreateObject);
            }
            lvgl::lv_label_set_text(label, symbol.as_ptr() as *const core::ffi::c_char);
            lvgl::lv_obj_center(label);
            Ok(button)
        }
    }

    /// A closed terminal has no widgets and never gets them back. It reports
    /// [`Error::WouldBlock`] with its input closed: the device turns this into
    /// a broken pipe.
    fn check_open(inner: &Inner) -> Result<()> {
        inner.window.as_ref().map(drop).ok_or(Error::WouldBlock)
    }

    pub(crate) fn print(&self, bytes: &[u8]) -> Result<()> {
        let mut inner = self.inner.try_write().map_err(|_| Error::WouldBlock)?;
        let _lock = self.graphics_manager.try_lock().ok_or(Error::WouldBlock)?;
        Self::check_open(&inner)?;

        let mut decoder = core::mem::take(&mut inner.decoder);
        let mut result = Ok(());
        decoder.decode(bytes, |text| {
            if result.is_ok() {
                result = Self::print_internal(&mut inner, text);
            }
        });
        inner.decoder = decoder;
        result
    }

    fn print_internal(inner: &mut Inner, text: &str) -> Result<()> {
        inner.buffer.pop(); // Remove the trailing null character.
        let raw = !inner.command_input.attributes().is_canonical();
        let was_editing = inner.command_output.edit().is_some();
        inner.command_output.write(text, &mut inner.buffer, raw);
        inner.buffer.push('\0');

        unsafe {
            lvgl::lv_label_set_text_static(
                inner.display,
                inner.buffer.as_ptr() as *const core::ffi::c_char,
            );
            Self::show_last_line(inner.display);

            let edit = inner.command_output.edit();
            if edit.is_some() || was_editing {
                let (line, cursor) = edit.unwrap_or(("", 0));
                let mut terminated = String::from(line);
                terminated.push('\0');
                inner.command_input.updating_widget(|| {
                    lvgl::lv_textarea_set_text(inner.input, terminated.as_ptr().cast());
                    lvgl::lv_textarea_set_cursor_pos(inner.input, cursor as i32);
                });
            }
        }

        Ok(())
    }

    pub(crate) fn terminal_attributes(&self) -> Result<TerminalAttributes> {
        let inner = self.inner.try_read().map_err(|_| Error::WouldBlock)?;
        // LVGL callbacks access the same input state under the graphics lock.
        let _lock = self.graphics_manager.try_lock().ok_or(Error::WouldBlock)?;
        Self::check_open(&inner)?;
        Ok(inner.command_input.attributes())
    }

    pub(crate) fn set_terminal_attributes(&self, attributes: TerminalAttributes) -> Result<()> {
        let mut inner = self.inner.try_write().map_err(|_| Error::WouldBlock)?;
        let _lock = self.graphics_manager.try_lock().ok_or(Error::WouldBlock)?;
        Self::check_open(&inner)?;
        let saved = inner.command_input.attributes();
        inner.command_input.set_attributes(attributes);
        if saved.is_canonical() != attributes.is_canonical() {
            inner.command_output.reset();
            inner.command_input.updating_widget(|| unsafe {
                lvgl::lv_textarea_set_text(inner.input, c"".as_ptr());
            });
        }
        unsafe {
            lvgl::lv_textarea_set_password_mode(
                inner.input,
                attributes.is_canonical() && !attributes.is_echo_enabled(),
            );
        }
        // SAFETY: the window is open and `_lock` holds the graphics lock.
        #[cfg(feature = "terminal-interrupt")]
        unsafe {
            Self::update_stop_button(&inner)
        };
        Ok(())
    }

    /// Scrolls the output to its last line, without an animation. An output
    /// that is shorter than the window goes to the bottom.
    ///
    /// An animated scroll redraws the whole output on every frame for up to
    /// 400 ms, and each print started a new one.
    ///
    /// The scroll snap aligns the end of the label with the bottom. Without it,
    /// LVGL does not move a label that is higher than its container. The snap
    /// must not stay: LVGL scrolls by a drag only to another snap point, and
    /// the output has only one (#844).
    ///
    /// The new output also ends a scroll by a finger. Its momentum would move the
    /// last line away.
    ///
    /// # Safety
    /// `display` must be live and the caller must hold the LVGL lock.
    unsafe fn show_last_line(display: *mut lvgl::lv_obj_t) {
        unsafe {
            let container = lvgl::lv_obj_get_parent(display);
            let mut device = lvgl::lv_indev_get_next(core::ptr::null_mut());
            while !device.is_null() {
                if lvgl::lv_indev_get_scroll_obj(device) == container {
                    lvgl::lv_indev_reset(device, core::ptr::null_mut());
                    // Without this, LVGL focuses the object that is below the
                    // finger now, for example the command field.
                    if lvgl::lv_indev_get_state(device)
                        == lvgl::lv_indev_state_t_LV_INDEV_STATE_PRESSED
                    {
                        lvgl::lv_indev_wait_release(device);
                    }
                }
                device = lvgl::lv_indev_get_next(device);
            }
            lvgl::lv_obj_set_scroll_snap_y(container, lvgl::lv_scroll_snap_t_LV_SCROLL_SNAP_END);
            lvgl::lv_obj_scroll_to_view(display, false);
            lvgl::lv_obj_set_scroll_snap_y(container, lvgl::lv_scroll_snap_t_LV_SCROLL_SNAP_NONE);
        }
    }

    pub fn read_input(&self, buffer: &mut [u8]) -> Result<usize> {
        let mut inner = self.inner.try_write().map_err(|_| Error::WouldBlock)?;

        let mut read = 0;

        buffer
            .iter_mut()
            .zip(inner.validated_input.iter())
            .for_each(|(byte, &char)| {
                *byte = char;
                read += 1;
            });

        inner.validated_input.drain(0..read);

        Ok(read)
    }

    fn get_input(text_area: *mut lv_obj_t) -> &'static str {
        unsafe {
            let text = lvgl::lv_textarea_get_text(text_area);

            CStr::from_ptr(text).to_str().unwrap_or("")
        }
    }

    fn submit(inner: &mut Inner) -> Result<()> {
        let attributes = inner.command_input.attributes();
        if attributes.is_canonical() {
            let text = Self::get_input(inner.input);
            inner.validated_input.extend(text.as_bytes());
            inner.validated_input.push_back(b'\n');
            if attributes.is_echo_enabled() {
                Self::print_internal(inner, text)?;
            }
            Self::print_internal(inner, "\n")?;
            unsafe { lvgl::lv_textarea_set_text(inner.input, c"".as_ptr()) };
        } else {
            inner.command_input.queue(b"\n");
        }
        unsafe { lvgl::lv_group_focus_obj(inner.input) };
        Ok(())
    }

    /// Byte offset of the line being written, after the last newline.
    fn last_line_start(buffer: &str) -> usize {
        buffer.rfind('\n').map_or(0, |index| index + 1)
    }

    /// End the input of the programs that read this terminal.
    pub(crate) fn close_input(&self) {
        self.input_closed
            .store(true, portable_atomic::Ordering::Release);
        self.input_waiters.wake_all();
    }

    /// End the input, delete the window and free the output.
    ///
    /// Programs can keep the device open after the application ends: their
    /// writes and control calls then fail. A call that runs at this moment
    /// keeps the value alive.
    pub(crate) async fn shut_down(&self) {
        self.close_input();
        {
            let mut inner = self.inner.write().await;
            let mut guard = self.graphics_manager.lock().await;
            if let Some(window) = inner.window.take() {
                let _ = guard.with_lvgl(|lvgl| window.delete(lvgl));
            }
            // The label that showed this buffer is deleted.
            inner.buffer = String::new();
        }
        self.graphics_waiters.wake_all();
    }

    pub async fn handle_events(&self) -> Result<bool> {
        let mut running = true;
        #[cfg(feature = "terminal-interrupt")]
        let mut interrupt = None;

        let notify_input = {
            // Lock the state before the graphics: the wait for the state can
            // suspend, and no await must run under the graphics lock.
            let mut inner = self.inner.write().await;
            let mut guard = self.graphics_manager.lock().await;

            // Drain the window events in a short session with the guard held.
            let window = inner.window.as_ref().map(OwnedWindow::as_object);
            while let Some(event) = guard
                .with_lvgl(|lvgl| inner.window.as_mut()?.pop_event(lvgl))
                .ok()
                .flatten()
            {
                match event.code {
                    EventKind::Delete | EventKind::CloseRequested
                        if window.is_some_and(|window| event.is_target(window)) =>
                    {
                        running = false;
                    }
                    EventKind::Ready if event.is_target(inner.input) => {
                        Self::submit(&mut inner)?;
                    }
                    EventKind::Clicked if event.is_target(inner.send) => {
                        Self::submit(&mut inner)?;
                    }
                    #[cfg(feature = "terminal-interrupt")]
                    EventKind::Clicked if event.is_target(inner.stop) => {
                        interrupt = inner.foreground;
                        // As Control+C, drop the input that waits.
                        inner.validated_input.clear();
                        // SAFETY: the guard holds the graphics lock and the
                        // input widget stays live in the window.
                        unsafe { lvgl::lv_group_focus_obj(inner.input) };
                    }
                    EventKind::Clicked if event.is_target(inner.complete) => {
                        if !inner.command_input.attributes().is_canonical() {
                            inner.command_input.queue(b"\t");
                        }
                        // SAFETY: the guard holds the graphics lock and the
                        // input widget stays live in the window.
                        unsafe { lvgl::lv_group_focus_obj(inner.input) };
                    }
                    EventKind::Clicked if event.is_target(inner.clear) => {
                        // Only the scrollback is dropped; the shell keeps
                        // running and its current line, the prompt, stays.
                        let last_line = Self::last_line_start(&inner.buffer);
                        inner.buffer.drain(..last_line);
                        Self::print_internal(&mut inner, "")?;
                        // SAFETY: the guard holds the graphics lock and the
                        // input widget stays live in the window.
                        unsafe { lvgl::lv_group_focus_obj(inner.input) };
                    }
                    _ => {}
                }
            }
            let Inner {
                input,
                command_input,
                validated_input,
                ..
            } = &mut *inner;
            command_input.drain_into(validated_input);
            if command_input.take_completion_focus_request() {
                // SAFETY: the guard holds the graphics lock and the input
                // widget stays live in the window.
                unsafe { lvgl::lv_group_focus_obj(*input) };
            }
            !validated_input.is_empty()
        };

        // The interrupt wakes tasks: send it after the locks are free.
        #[cfg(feature = "terminal-interrupt")]
        if let Some(task) = interrupt {
            // The task can end before the click. There is nothing to stop then.
            let _ = task.interrupt();
        }

        if !running {
            self.input_closed
                .store(true, portable_atomic::Ordering::Release);
        }
        if notify_input || !running {
            self.input_waiters.wake_all();
        }
        // Writers and control calls can retry now that the graphics lock is free.
        self.graphics_waiters.wake_all();
        Ok(running)
    }
}

#[cfg(all(
    test,
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
mod setup_failure_tests {
    use alloc::boxed::Box;
    use core::{
        task::{Context, Poll},
        time::Duration,
    };
    use device::screen::{GET_RESOLUTION, Point, SET_DRAWING_AREA, WAS_RESIZED};
    use std::sync::OnceLock;
    use xila::{
        file_system::{
            ControlCommand, ControlCommandIdentifier, DirectBaseOperations, DirectCharacterDevice,
            MountOperations, Size,
        },
        graphics::{self, input::State, lvgl},
        shared::AnyByLayout,
    };

    use super::{Error, Terminal};
    use crate::device::TerminalDevice;
    use portable_atomic_util::Arc;
    use xila::task;

    struct HeadlessScreen;
    impl MountOperations for HeadlessScreen {}
    impl DirectCharacterDevice for HeadlessScreen {}
    impl DirectBaseOperations for HeadlessScreen {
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
            bytes: &[u8],
            _: Size,
        ) -> Poll<xila::io_error::Result<usize>> {
            Poll::Ready(Ok(bytes.len()))
        }

        fn control(
            &self,
            _: &mut Context<'_>,
            command: ControlCommandIdentifier,
            _: &AnyByLayout,
            output: &mut AnyByLayout,
        ) -> Poll<xila::io_error::Result<()>> {
            Poll::Ready(match command {
                GET_RESOLUTION::IDENTIFIER => GET_RESOLUTION::cast_output(output)
                    .map(|resolution| *resolution = Point::new(320, 240)),
                WAS_RESIZED::IDENTIFIER => {
                    WAS_RESIZED::cast_output(output).map(|resized| *resized = 0)
                }
                SET_DRAWING_AREA::IDENTIFIER => Ok(()),
                _ => Err(xila::io_error::Kind::Unsupported),
            })
        }
    }

    async fn headless_graphics_manager() -> &'static graphics::Manager {
        static MANAGER: OnceLock<&'static graphics::Manager> = OnceLock::new();
        if let Some(manager) = MANAGER.get() {
            return manager;
        }
        let time = Box::leak(Box::new(
            xila::time::Manager::new(&testing_support::TimeDevice).unwrap(),
        ));
        let manager: &'static graphics::Manager = Box::leak(Box::new(
            graphics::initialize_with_input_devices(time, &HeadlessScreen, &[], 1024, false).await,
        ));
        graphics::set_ffi_manager(manager);
        MANAGER.get_or_init(|| manager)
    }

    #[task::test]
    async fn terminal_setup_failure_deletes_window_without_deadlocking() {
        let manager = headless_graphics_manager().await;
        let baseline_windows = manager
            .with_lvgl(|lvgl| manager.get_window_count(lvgl))
            .await
            .unwrap();

        let (sender, receiver) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let result = xila::task::block_on(Terminal::new_with(manager, |window, _guard| {
                // SAFETY: the guard held by the caller owns the graphics lock
                // and this closure runs while it is held.
                let child = unsafe { lvgl::lv_obj_create(window.as_object()) };
                assert!(!child.is_null());
                Err(Error::FailedToCreateObject)
            }));
            let _ = sender.send(result.err());
        });

        let error = receiver
            .recv_timeout(Duration::from_secs(5))
            .unwrap_or_else(|_| {
                // A deadlocked worker keeps the graphics lock forever, so later
                // tests in this binary would block on it: exit instead of panicking.
                std::eprintln!("Terminal::new_with hung (likely deadlocked on the graphics lock)");
                std::process::exit(1)
            });
        handle.join().unwrap();

        assert!(matches!(error, Some(Error::FailedToCreateObject)));
        assert!(
            manager.try_lock().is_some(),
            "graphics lock must be released after Terminal setup error"
        );
        assert_eq!(
            manager
                .with_lvgl(|lvgl| manager.get_window_count(lvgl))
                .await
                .unwrap(),
            baseline_windows
        );
    }

    #[task::test]
    async fn raw_terminal_forwards_keys_and_displays_the_shell_cursor() {
        use xila::{file_system::character_device::TerminalAttributes, graphics::input::Key};

        let manager = headless_graphics_manager().await;
        let terminal = Terminal::new(manager).await.unwrap();
        terminal
            .set_terminal_attributes(TerminalAttributes::RAW)
            .unwrap();

        manager
            .lock_function(|| unsafe {
                let input = terminal.inner.try_read().unwrap().input;
                let mut key = u32::from(Key::Left);
                lvgl::lv_obj_send_event(
                    input,
                    lvgl::lv_event_code_t_LV_EVENT_KEY,
                    (&raw mut key).cast(),
                );
                lvgl::lv_textarea_add_text(input, c"é".as_ptr());
                Ok(())
            })
            .await
            .unwrap();
        terminal.handle_events().await.unwrap();
        let mut keys = [0; 16];
        let size = terminal.read_input(&mut keys).unwrap();
        assert_eq!(&keys[..size], "\x1b[Dé".as_bytes());

        terminal
            .print("prompt$ \x1b7\r\x1b[8C\x1b[Jrésumé\r\x1b[8C".as_bytes())
            .unwrap();
        terminal.print("ré".as_bytes()).unwrap();
        manager
            .lock_function(|| unsafe {
                let input = terminal.inner.try_read().unwrap().input;
                assert_eq!(Terminal::get_input(input), "résumé");
                assert_eq!(lvgl::lv_textarea_get_cursor_pos(input), 2);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[task::test]
    async fn key_events_queue_full_unicode_code_points_as_utf8() {
        use xila::file_system::character_device::TerminalAttributes;

        let manager = headless_graphics_manager().await;
        let terminal = Terminal::new(manager).await.unwrap();
        terminal
            .set_terminal_attributes(TerminalAttributes::RAW)
            .unwrap();

        manager
            .lock_function(|| unsafe {
                let input = terminal.inner.try_read().unwrap().input;
                // LVGL delivers full Unicode code points on LV_EVENT_KEY.
                for key_code in [0xE9, 0x754C] {
                    let mut key = key_code;
                    lvgl::lv_obj_send_event(
                        input,
                        lvgl::lv_event_code_t_LV_EVENT_KEY,
                        (&raw mut key).cast(),
                    );
                }
                Ok(())
            })
            .await
            .unwrap();
        terminal.handle_events().await.unwrap();
        let mut keys = [0; 16];
        let size = terminal.read_input(&mut keys).unwrap();
        assert_eq!(&keys[..size], "é界".as_bytes());
    }

    /// Destructors take the graphics lock with `block_on`. On the same
    /// executor, that wait never ends if a suspended task holds the lock.
    #[task::test]
    async fn waiting_for_the_state_does_not_hold_the_graphics_lock() {
        let manager = headless_graphics_manager().await;
        let terminal = Terminal::new(manager).await.unwrap();
        let state = terminal.inner.write().await;

        let mut events = core::pin::pin!(terminal.handle_events());
        let poll = core::future::poll_fn(|context| {
            Poll::Ready(core::future::Future::poll(events.as_mut(), context))
        })
        .await;
        assert!(poll.is_pending());
        assert!(
            manager.try_lock().is_some(),
            "a suspended event handler must not hold the graphics lock"
        );

        drop(state);
        assert!(events.await.unwrap());
    }

    #[task::test]
    async fn closing_deletes_the_window_and_breaks_the_device() {
        use core::task::Waker;
        use xila::{
            file_system::{
                BaseOperations, Context as DeviceContext,
                character_device::{SET_TERMINAL_ATTRIBUTES, TerminalAttributes},
            },
            io_error::Kind,
        };

        let manager = headless_graphics_manager().await;
        let windows = || manager.with_lvgl(|lvgl| manager.get_window_count(lvgl));
        let baseline_windows = windows().await.unwrap();
        let terminal = Arc::new(Terminal::new(manager).await.unwrap());
        let node = TerminalDevice::new(
            terminal.clone(),
            #[cfg(feature = "terminal-interrupt")]
            xila::task::get_instance(),
        );
        let mut device = DeviceContext::new_empty();
        node.open(&mut device).unwrap();
        let mut task = Context::from_waker(Waker::noop());

        terminal.shut_down().await;

        assert_eq!(windows().await.unwrap(), baseline_windows);
        // Before and after the release, the program gets the same answers.
        let weak = Arc::downgrade(&terminal);
        let mut terminal = Some(terminal);
        for released in [false, true] {
            if released {
                node.release();
                terminal = None;
                assert!(weak.upgrade().is_none(), "the terminal stays allocated");
            }
            assert_eq!(
                node.write(&mut device, &mut task, b"late output", 0),
                Poll::Ready(Err(Kind::BrokenPipe))
            );
            let attributes = TerminalAttributes::RAW;
            assert_eq!(
                node.control(
                    &mut device,
                    &mut task,
                    SET_TERMINAL_ATTRIBUTES::IDENTIFIER,
                    AnyByLayout::from(&attributes),
                    AnyByLayout::from_mutable(&mut ()),
                ),
                Poll::Ready(Err(Kind::BrokenPipe))
            );
            // The input is at its end, and the events of the window are gone.
            assert_eq!(
                node.read(&mut device, &mut task, &mut [0; 4], 0),
                Poll::Ready(Ok(0))
            );
            if let Some(terminal) = &terminal {
                assert!(terminal.handle_events().await.unwrap());
                // A second shutdown finds no window.
                terminal.shut_down().await;
            }
        }
        node.close(&mut device).unwrap();
    }

    #[task::test]
    async fn a_character_cut_between_two_writes_is_shown() {
        let manager = headless_graphics_manager().await;
        let terminal = Terminal::new(manager).await.unwrap();
        terminal.print(b"a\xE2\x9C").unwrap();
        terminal.print(b"\x93b").unwrap();
        assert_eq!(terminal.inner.try_read().unwrap().buffer, "a✓b\0");
    }

    #[task::test]
    async fn printing_shows_the_last_line_without_animating_the_scroll() {
        let manager = headless_graphics_manager().await;
        let terminal = Terminal::new(manager).await.unwrap();
        for line in 0..40 {
            terminal
                .print(std::format!("line {line}\n").as_bytes())
                .unwrap();
        }
        manager
            .lock_function(|| unsafe {
                let display = terminal.inner.try_read().unwrap().display;
                let container = lvgl::lv_obj_get_parent(display);
                lvgl::lv_obj_update_layout(container);
                // The output is longer than its container, and already at its end.
                assert!(lvgl::lv_obj_get_scroll_y(container) > 0);
                assert_eq!(lvgl::lv_obj_get_scroll_bottom(container), 0);
                assert!(lvgl::lv_anim_get(container.cast(), None).is_null());
                Ok(())
            })
            .await
            .unwrap();
    }

    /// The scroll position of the output, the height of the lines below the
    /// window and the space between the last line and the bottom of the output.
    fn output_position(manager: &graphics::Manager, terminal: &Terminal) -> (i32, i32, i32) {
        manager
            .lock_function_sync(|| unsafe {
                let display = terminal.inner.try_read().unwrap().display;
                let container = lvgl::lv_obj_get_parent(display);
                lvgl::lv_obj_update_layout(container);
                let mut label = lvgl::lv_area_t::default();
                let mut content = lvgl::lv_area_t::default();
                lvgl::lv_obj_get_coords(display, &mut label);
                lvgl::lv_obj_get_content_coords(container, &mut content);
                Ok((
                    lvgl::lv_obj_get_scroll_y(container),
                    lvgl::lv_obj_get_scroll_bottom(container),
                    content.y2 - label.y2,
                ))
            })
            .unwrap()
    }

    /// Delivers the injected input to LVGL.
    fn read_pointer(manager: &graphics::Manager) {
        manager
            .lock_function_sync(|| unsafe {
                let mut device = lvgl::lv_indev_get_next(core::ptr::null_mut());
                while lvgl::lv_indev_get_type(device) != lvgl::lv_indev_type_t_LV_INDEV_TYPE_POINTER
                {
                    device = lvgl::lv_indev_get_next(device);
                    assert!(!device.is_null(), "there is no injected pointer");
                }
                lvgl::lv_indev_read(device);
                Ok(())
            })
            .unwrap();
    }

    async fn move_finger(manager: &graphics::Manager, x: i16, y: i16) {
        manager.inject_pointer_move(Point::new(x, y)).await.unwrap();
        read_pointer(manager);
    }

    /// Drags a finger down on the output. The finger stays on the screen.
    async fn drag_output_down(manager: &graphics::Manager) {
        move_finger(manager, 100, 60).await;
        manager.inject_pointer_button(State::Pressed).await.unwrap();
        for y in [60, 80, 100, 120] {
            move_finger(manager, 100, y).await;
        }
    }

    async fn release_finger(manager: &graphics::Manager) {
        manager
            .inject_pointer_button(State::Released)
            .await
            .unwrap();
        read_pointer(manager);
    }

    /// Runs LVGL until the output does not move.
    fn wait_for_the_end_of_the_scroll(manager: &graphics::Manager, terminal: &Terminal) {
        for _ in 0..400 {
            let scrolling = manager
                .lock_function_sync(|| unsafe {
                    lvgl::lv_timer_handler();
                    let display = terminal.inner.try_read().unwrap().display;
                    Ok(lvgl::lv_obj_is_scrolling(lvgl::lv_obj_get_parent(display)))
                })
                .unwrap();
            if !scrolling {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the output continues to scroll");
    }

    async fn terminal_with_a_long_output(manager: &'static graphics::Manager) -> Terminal {
        let terminal = Terminal::new(manager).await.unwrap();
        for line in 0..40 {
            terminal
                .print(std::format!("line {line}\n").as_bytes())
                .unwrap();
        }
        let (position, below, space) = output_position(manager, &terminal);
        assert!(position > 0);
        assert_eq!((below, space), (0, 0));
        terminal
    }

    #[task::test]
    async fn a_drag_shows_the_earlier_lines_until_the_next_output() {
        let manager = headless_graphics_manager().await;
        let terminal = terminal_with_a_long_output(manager).await;
        let (end, ..) = output_position(manager, &terminal);

        drag_output_down(manager).await;
        release_finger(manager).await;
        wait_for_the_end_of_the_scroll(manager, &terminal);
        let (position, below, _) = output_position(manager, &terminal);
        assert!(position <= end - 40, "from {end} to {position}");
        assert_eq!(position + below, end);

        terminal.print(b"one more line\n").unwrap();
        let (position, below, space) = output_position(manager, &terminal);
        assert!(position > end);
        assert_eq!((below, space), (0, 0));
    }

    #[task::test]
    async fn an_output_during_a_fling_stays_visible() {
        let manager = headless_graphics_manager().await;
        let terminal = terminal_with_a_long_output(manager).await;

        drag_output_down(manager).await;
        release_finger(manager).await;
        let (_, below, _) = output_position(manager, &terminal);
        assert!(below > 0);
        terminal.print(b"one more line\n").unwrap();
        wait_for_the_end_of_the_scroll(manager, &terminal);

        let (_, below, space) = output_position(manager, &terminal);
        assert_eq!((below, space), (0, 0));
    }

    #[task::test]
    async fn an_output_during_a_drag_stays_visible_after_the_release() {
        let manager = headless_graphics_manager().await;
        let terminal = terminal_with_a_long_output(manager).await;

        drag_output_down(manager).await;
        terminal.print(b"one more line\n").unwrap();
        release_finger(manager).await;
        wait_for_the_end_of_the_scroll(manager, &terminal);

        let (_, below, space) = output_position(manager, &terminal);
        assert_eq!((below, space), (0, 0));
    }

    /// The new output ends the drag. The finger that stays on the screen must
    /// not use the command field when it comes there.
    #[task::test]
    async fn a_finger_that_stays_after_an_output_does_nothing_until_the_next_drag() {
        let manager = headless_graphics_manager().await;
        let terminal = terminal_with_a_long_output(manager).await;
        let field = || {
            manager
                .lock_function_sync(|| unsafe {
                    let input = terminal.inner.try_read().unwrap().input;
                    Ok((
                        lvgl::lv_textarea_get_cursor_pos(input),
                        lvgl::lv_obj_has_state(input, lvgl::lv_state_t_LV_STATE_FOCUSED),
                    ))
                })
                .unwrap()
        };
        let (x, y) = manager
            .lock_function_sync(|| unsafe {
                let input = terminal.inner.try_read().unwrap().input;
                lvgl::lv_textarea_set_text(input, c"a command".as_ptr());
                lvgl::lv_group_focus_obj(terminal.inner.try_read().unwrap().clear);
                let mut area = lvgl::lv_area_t::default();
                lvgl::lv_obj_get_coords(input, &mut area);
                Ok((area.x1 + 12, (area.y1 + area.y2) / 2))
            })
            .unwrap();
        let before = field();

        drag_output_down(manager).await;
        terminal.print(b"one more line\n").unwrap();
        for x in [x, x + 2] {
            move_finger(manager, x as i16, y as i16).await;
            assert_eq!(field(), before);
        }
        release_finger(manager).await;
        assert_eq!(field(), before);
        let (end, below, _) = output_position(manager, &terminal);
        assert_eq!(below, 0);

        drag_output_down(manager).await;
        assert!(output_position(manager, &terminal).0 < end);
        release_finger(manager).await;
    }

    #[task::test]
    async fn a_short_output_stays_at_the_bottom() {
        let manager = headless_graphics_manager().await;
        let terminal = Terminal::new(manager).await.unwrap();
        terminal.print(b"prompt$ ").unwrap();
        let before = output_position(manager, &terminal);
        assert_eq!(before.2, 0);

        drag_output_down(manager).await;
        release_finger(manager).await;
        wait_for_the_end_of_the_scroll(manager, &terminal);

        assert_eq!(output_position(manager, &terminal), before);
    }
}
