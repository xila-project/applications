use crate::{
    load::{ExecutorLoad, Load},
    model::{self, MemorySample},
    processor_history::{HISTORY, History, MAXIMUM_PERCENT, MAXIMUM_SERIES, MISSING},
    task_list::TaskList,
};
use alloc::{boxed::Box, collections::VecDeque, ffi::CString, format, string::String};
use core::{ffi::c_char, fmt::Write, num::NonZeroUsize, ptr};
use xila::graphics::{self, EventKind, OwnedWindow, fonts, lvgl, theme};
use xila::internationalization::t;

pub enum Action {
    Close,
    Interval(u64),
    #[cfg(feature = "process-control")]
    NextTask,
    #[cfg(feature = "process-control")]
    StopTask,
}

/// Refresh periods offered by the segmented control, in milliseconds.
pub const INTERVALS: [u64; 3] = [250, 1000, 2000];

struct ButtonMap([*const c_char; 4]);
// The map only points at immutable string literals.
unsafe impl Sync for ButtonMap {}
static INTERVAL_MAP: ButtonMap = ButtonMap([
    c"250 ms".as_ptr(),
    c"1 s".as_ptr(),
    c"2 s".as_ptr(),
    c"".as_ptr(),
]);

/// Windows smaller than this use the dense layout.
const COMPACT: (i32, i32) = (560, 360);
const MUTED: u8 = 150;
const SERIES_COLORS: [u32; MAXIMUM_SERIES] = [0x3679CC, 0xC46427, 0x12876B, 0xA861C5];

pub struct View {
    graphics: &'static graphics::Manager,
    window: OwnedWindow,
    uptime: *mut lvgl::lv_obj_t,
    tasks: *mut lvgl::lv_obj_t,
    devices: *mut lvgl::lv_obj_t,
    memory: *mut lvgl::lv_obj_t,
    share: *mut lvgl::lv_obj_t,
    bar: *mut lvgl::lv_obj_t,
    #[cfg(feature = "heap_statistics")]
    heap_regions: *mut lvgl::lv_obj_t,
    #[cfg(feature = "heap_statistics")]
    heap_regions_text: String,
    processor: *mut lvgl::lv_obj_t,
    processor_chart: *mut lvgl::lv_obj_t,
    processor_chart_height: i32,
    load: *mut lvgl::lv_obj_t,
    executors: *mut lvgl::lv_obj_t,
    /// Task names and loads, one line for each row. Null without task metrics.
    task_names: *mut lvgl::lv_obj_t,
    task_loads: *mut lvgl::lv_obj_t,
    /// The texts of the two labels, rebuilt in place at each refresh.
    task_names_text: String,
    task_loads_text: String,
    /// The device count that the label shows, once it shows one.
    shown_devices: Option<Option<usize>>,
    chart: *mut lvgl::lv_obj_t,
    series: *mut lvgl::lv_chart_series_t,
    range: *mut lvgl::lv_obj_t,
    interval: *mut lvgl::lv_obj_t,
    #[cfg(feature = "process-control")]
    task_controls: TaskControls,
    history: VecDeque<usize>,
}

impl View {
    pub async fn new(graphics: &'static graphics::Manager) -> Result<Self, NonZeroUsize> {
        // `OwnedWindow::drop` queues the window deletion when the lock is
        // busy, so a construction error can drop the window while the guard is
        // held.
        let mut guard = graphics.lock().await;
        let mut window = guard
            .with_lvgl(|lvgl| graphics.create_window(lvgl).map_err(|_| crate::code(1)))
            .map_err(|_| crate::code(1))??;
        guard
            .with_lvgl(|lvgl| {
                window.set_application_name(lvgl, "Activity");
                window.set_icon(lvgl, "Ac", WINDOW_ICON_COLOR)
            })
            .map_err(|_| crate::code(1))?;
        let root = window.as_object();
        unsafe {
            lvgl::lv_obj_update_layout(root);
            let compact = lvgl::lv_obj_get_width(root) < COMPACT.0
                || lvgl::lv_obj_get_height(root) < COMPACT.1;
            let gap = if compact { 8 } else { 12 };
            lvgl::lv_obj_set_layout(root, lvgl::lv_layout_t_LV_LAYOUT_FLEX);
            lvgl::lv_obj_set_flex_flow(root, lvgl::lv_flex_flow_t_LV_FLEX_FLOW_COLUMN);
            lvgl::lv_obj_set_style_pad_all(root, if compact { 8 } else { 16 }, 0);
            lvgl::lv_obj_set_style_pad_row(root, gap, 0);

            // Data sources on the left, refresh period on the right. Compact
            // displays show the refresh period only.
            let header = plain(root)?;
            lvgl::lv_obj_set_flex_flow(header, lvgl::lv_flex_flow_t_LV_FLEX_FLOW_ROW);
            lvgl::lv_obj_set_flex_align(
                header,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_END,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
                lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
            );
            lvgl::lv_obj_set_style_pad_column(header, gap, 0);
            if !compact {
                let titles = plain(header)?;
                lvgl::lv_obj_set_flex_grow(titles, 1);
                lvgl::lv_obj_set_flex_flow(titles, lvgl::lv_flex_flow_t_LV_FLEX_FLOW_COLUMN);
                lvgl::lv_obj_set_style_pad_row(titles, 2, 0);
                caption(titles, t!("app.sources"))?;
            }
            let interval = lvgl::lv_buttonmatrix_create(header);
            if interval.is_null() {
                return Err(crate::code(1));
            }
            lvgl::lv_buttonmatrix_set_map(interval, INTERVAL_MAP.0.as_ptr());
            lvgl::lv_buttonmatrix_set_button_ctrl_all(
                interval,
                lvgl::lv_buttonmatrix_ctrl_t_LV_BUTTONMATRIX_CTRL_CHECKABLE,
            );
            lvgl::lv_buttonmatrix_set_one_checked(interval, true);
            lvgl::lv_obj_set_size(
                interval,
                if compact { 150 } else { 228 },
                if compact { 32 } else { 40 },
            );
            lvgl::lv_obj_set_style_pad_all(interval, 3, 0);
            lvgl::lv_obj_set_style_pad_column(interval, 3, 0);
            lvgl::lv_obj_set_style_text_font(interval, fonts::get_font_small(), 0);
            lvgl::lv_obj_add_flag(interval, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_EVENT_BUBBLE);

            // One row of metric cards; the memory card is wider when there is room.
            let metrics = plain(root)?;
            lvgl::lv_obj_set_flex_flow(metrics, lvgl::lv_flex_flow_t_LV_FLEX_FLOW_ROW);
            lvgl::lv_obj_set_style_pad_column(metrics, gap, 0);
            let value_font = if compact {
                fonts::get_font_large()
            } else {
                fonts::get_font_extra_large()
            };
            let mut cards = [core::ptr::null_mut(); 3];
            let mut values = [core::ptr::null_mut(); 3];
            for (index, title) in [t!("cards.uptime"), t!("cards.tasks"), t!("cards.memory")]
                .into_iter()
                .enumerate()
            {
                let card = card(metrics, compact)?;
                lvgl::lv_obj_set_flex_grow(card, if index == 2 && !compact { 2 } else { 1 });
                caption(card, title)?;
                let value = label(card, "")?;
                lvgl::lv_obj_set_style_text_font(value, value_font, 0);
                cards[index] = card;
                values[index] = value;
            }
            let devices = caption(cards[1], "")?;
            let share = caption(cards[2], "")?;
            let bar = lvgl::lv_bar_create(cards[2]);
            if bar.is_null() {
                return Err(crate::code(1));
            }
            lvgl::lv_obj_set_size(bar, lvgl::lv_pct(100), 6);
            lvgl::lv_bar_set_range(bar, 0, 1000);
            // Flex rows do not stretch their children: match the tallest card.
            lvgl::lv_obj_update_layout(metrics);
            let height = cards
                .map(|card| lvgl::lv_obj_get_height(card))
                .into_iter()
                .max();
            for card in cards {
                lvgl::lv_obj_set_height(card, height.unwrap_or(lvgl::LV_SIZE_CONTENT));
            }

            #[cfg(feature = "heap_statistics")]
            let heap_regions = {
                let regions = card(root, compact)?;
                caption(regions, t!("heap.regions"))?;
                caption(regions, t!("metrics.unsupported"))?
            };

            let (processor, load, executors) = if xila::task::metrics::ENABLED {
                let processor = card(root, compact)?;
                let processor_heading = plain(processor)?;
                lvgl::lv_obj_set_flex_flow(
                    processor_heading,
                    lvgl::lv_flex_flow_t_LV_FLEX_FLOW_ROW,
                );
                lvgl::lv_obj_set_flex_align(
                    processor_heading,
                    lvgl::lv_flex_align_t_LV_FLEX_ALIGN_START,
                    lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
                    lvgl::lv_flex_align_t_LV_FLEX_ALIGN_CENTER,
                );
                let title = caption(processor_heading, t!("cards.processor_load"))?;
                lvgl::lv_obj_set_flex_grow(title, 1);
                let load = label(processor_heading, "")?;
                lvgl::lv_obj_set_width(load, lvgl::LV_SIZE_CONTENT);
                lvgl::lv_obj_set_style_text_font(load, value_font, 0);
                let executors = label(processor, "")?;
                lvgl::lv_obj_set_style_text_font(executors, fonts::get_font_small(), 0);
                lvgl::lv_label_set_recolor(executors, true);
                lvgl::lv_obj_add_flag(executors, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN);
                (processor, load, executors)
            } else {
                caption(
                    root,
                    &format!(
                        "{} ({})",
                        t!("cards.processor_load"),
                        t!("metrics.unsupported")
                    ),
                )?;
                (
                    core::ptr::null_mut(),
                    core::ptr::null_mut(),
                    core::ptr::null_mut(),
                )
            };

            // The tasks that used the most processor time in the last window.
            let (task_names, task_loads) = if xila::task::metrics::ENABLED {
                let tasks = card(root, compact)?;
                caption(tasks, t!("cards.busiest_tasks"))?;
                let rows = plain(tasks)?;
                lvgl::lv_obj_set_flex_flow(rows, lvgl::lv_flex_flow_t_LV_FLEX_FLOW_ROW);
                let names = label(rows, "")?;
                lvgl::lv_obj_set_flex_grow(names, 1);
                // A long name must not wrap: it would shift the loads.
                lvgl::lv_label_set_long_mode(
                    names,
                    lvgl::lv_label_long_mode_t_LV_LABEL_LONG_MODE_CLIP,
                );
                lvgl::lv_obj_set_style_text_font(names, fonts::get_font_small(), 0);
                let loads = label(rows, "")?;
                lvgl::lv_obj_set_width(loads, lvgl::LV_SIZE_CONTENT);
                lvgl::lv_obj_set_style_text_align(
                    loads,
                    lvgl::lv_text_align_t_LV_TEXT_ALIGN_RIGHT,
                    0,
                );
                lvgl::lv_obj_set_style_text_font(loads, fonts::get_font_small(), 0);
                (names, loads)
            } else {
                (ptr::null_mut(), ptr::null_mut())
            };

            #[cfg(feature = "process-control")]
            let task_controls = TaskControls::new(root, compact)?;

            // Recent allocator usage, scaled to the visible samples.
            let history = card(root, compact)?;
            lvgl::lv_obj_set_flex_grow(history, 1);
            lvgl::lv_obj_set_style_min_height(history, if compact { 64 } else { 140 }, 0);
            let heading = plain(history)?;
            lvgl::lv_obj_set_flex_flow(heading, lvgl::lv_flex_flow_t_LV_FLEX_FLOW_ROW);
            let name = caption(heading, t!("cards.history"))?;
            lvgl::lv_obj_set_flex_grow(name, 1);
            let range = caption(heading, "")?;
            lvgl::lv_obj_set_width(range, lvgl::LV_SIZE_CONTENT);
            let chart = line_chart(history)?;
            lvgl::lv_obj_set_flex_grow(chart, 1);
            let series = lvgl::lv_chart_add_series(
                chart,
                primary(chart),
                lvgl::lv_chart_axis_t_LV_CHART_AXIS_PRIMARY_Y,
            );
            if series.is_null() {
                return Err(crate::code(1));
            }

            Ok(Self {
                graphics,
                window,
                uptime: values[0],
                tasks: values[1],
                devices,
                memory: values[2],
                share,
                bar,
                #[cfg(feature = "heap_statistics")]
                heap_regions,
                #[cfg(feature = "heap_statistics")]
                heap_regions_text: String::new(),
                processor,
                processor_chart: ptr::null_mut(),
                processor_chart_height: if compact { 42 } else { 80 },
                load,
                executors,
                task_names,
                task_loads,
                task_names_text: String::new(),
                task_loads_text: String::new(),
                shown_devices: None,
                chart,
                series,
                range,
                interval,
                #[cfg(feature = "process-control")]
                task_controls,
                history: VecDeque::with_capacity(HISTORY),
            })
        }
    }

    pub async fn action(&mut self) -> Option<Action> {
        let mut guard = self.graphics.lock().await;
        guard
            .with_lvgl(|lvgl| {
                while let Some(event) = self.window.pop_event(lvgl) {
                    if matches!(event.code, EventKind::Delete | EventKind::CloseRequested)
                        && event.is_target(self.window.as_object())
                    {
                        return Some(Action::Close);
                    }
                    #[cfg(feature = "process-control")]
                    if event.code == EventKind::Clicked {
                        if event.is_target(self.task_controls.next) {
                            return Some(Action::NextTask);
                        }
                        if event.is_target(self.task_controls.stop)
                            && !unsafe {
                                lvgl::lv_obj_has_state(
                                    self.task_controls.stop,
                                    lvgl::lv_state_t_LV_STATE_DISABLED,
                                )
                            }
                        {
                            return Some(Action::StopTask);
                        }
                    }
                    if event.code == EventKind::ValueChanged && event.is_target(self.interval) {
                        // SAFETY: the session holds the graphics lock and the
                        // widget pointer stays live in the window.
                        let index =
                            unsafe { lvgl::lv_buttonmatrix_get_selected_button(self.interval) };
                        if let Some(interval) = INTERVALS.get(index as usize) {
                            return Some(Action::Interval(*interval));
                        }
                    }
                }
                None
            })
            .unwrap_or(None)
    }

    #[cfg(feature = "process-control")]
    pub async fn show_task_control(&mut self, value: &str, can_stop: bool) {
        let mut guard = self.graphics.lock().await;
        let _ = guard.with_lvgl(|lvgl| {
            // A queued click applies to the task that was visible at the time.
            self.window
                .discard_events_for_target(lvgl, self.task_controls.stop);
            // The label and button belong to this window.
            unsafe { self.task_controls.show(value, can_stop) };
        });
    }

    pub async fn refresh(
        &mut self,
        uptime: u64,
        tasks: usize,
        memory: MemorySample,
        devices: Option<usize>,
        load: Load<'_>,
        busiest: &TaskList,
    ) {
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(memory.used);
        let (low, high) = model::chart_range(self.history.iter().copied());
        #[cfg(feature = "heap_statistics")]
        sample_heap_regions(&mut self.heap_regions_text);
        let _guard = self.graphics.lock().await;
        unsafe {
            text(self.uptime, &model::format_uptime(uptime));
            text(self.tasks, &format!("{tasks}"));
            text(self.memory, &model::format_bytes(memory.used));
            #[cfg(feature = "heap_statistics")]
            if self.heap_regions_text.is_empty() {
                text(self.heap_regions, t!("metrics.unsupported"));
            } else {
                text(self.heap_regions, &self.heap_regions_text);
            }
            if self.shown_devices != Some(devices) {
                self.shown_devices = Some(devices);
                let text_value = match devices {
                    Some(devices) => format!("{}", t!("cards.devices", arg0 = devices)),
                    None => format!("{}", t!("cards.devices", arg0 = "-")),
                };
                text(self.devices, &text_value);
            }
            if xila::task::metrics::ENABLED {
                self.refresh_tasks(busiest, load != Load::Unavailable);
                self.refresh_processor(load);
            }
            match memory.capacity {
                Some(capacity) => {
                    let permille = model::permille(memory.used, capacity);
                    text(
                        self.share,
                        &format!(
                            "{}",
                            t!(
                                "cards.memory_share",
                                arg0 = format!("{}.{}", permille / 10, permille % 10),
                                arg1 = model::format_bytes(capacity)
                            )
                        ),
                    );
                    lvgl::lv_bar_set_value(self.bar, permille as i32, false);
                    lvgl::lv_obj_remove_flag(self.bar, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN);
                }
                None => {
                    text(self.share, t!("metrics.capacity_unavailable"));
                    lvgl::lv_obj_add_flag(self.bar, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN);
                }
            }
            text(
                self.range,
                &format!(
                    "{} - {}",
                    model::format_bytes(low),
                    model::format_bytes(high)
                ),
            );
            // The series follows the palette when the appearance changes.
            lvgl::lv_chart_set_series_color(self.chart, self.series, primary(self.chart));
            lvgl::lv_chart_set_axis_range(
                self.chart,
                lvgl::lv_chart_axis_t_LV_CHART_AXIS_PRIMARY_Y,
                model::chart_point(low),
                model::chart_point(high),
            );
            lvgl::lv_chart_set_next_value(self.chart, self.series, model::chart_point(memory.used));
        }
    }

    /// The caller holds the graphics lock. The two texts keep their buffers, so
    /// a refresh allocates only when a line is longer than any earlier one.
    unsafe fn refresh_tasks(&mut self, busiest: &TaskList, available: bool) {
        self.task_names_text.clear();
        self.task_loads_text.clear();
        if !available {
            self.task_names_text.push_str(t!("metrics.unsupported"));
        } else if !busiest.ready() {
            self.task_names_text.push_str("...");
        } else if busiest.rows().is_empty() {
            self.task_names_text.push_str(t!("cards.tasks_idle"));
        }
        for (index, row) in busiest.rows().iter().enumerate() {
            if !available || !busiest.ready() {
                break;
            }
            if index != 0 {
                self.task_names_text.push('\n');
                self.task_loads_text.push('\n');
            }
            match row.name() {
                // A name with a line break would shift the loads.
                Some(name) => self.task_names_text.extend(name.chars().map(|character| {
                    if character.is_control() {
                        ' '
                    } else {
                        character
                    }
                })),
                None => {
                    let _ = write!(self.task_names_text, "#{}", row.identifier());
                }
            }
            let _ = write!(self.task_loads_text, "{} %", model::load_percent(row.share));
        }
        unsafe {
            text(self.task_names, &self.task_names_text);
            text(self.task_loads, &self.task_loads_text);
        }
    }

    /// The caller holds the graphics lock. The chart owns its history.
    unsafe fn refresh_processor(&mut self, load: Load<'_>) {
        unsafe {
            let (total, executors, fresh) = match load {
                Load::Unavailable => (None, &[][..], false),
                Load::Available {
                    total,
                    executors,
                    fresh,
                } => (total, executors, fresh),
            };

            let needs_chart = self.processor_chart.is_null();
            if executors.is_empty() {
                if !needs_chart {
                    lvgl::lv_obj_delete(self.processor_chart);
                    self.processor_chart = ptr::null_mut();
                }
            } else if needs_chart {
                self.processor_chart = processor_chart(self.processor, self.processor_chart_height);
            }

            let history = if self.processor_chart.is_null() {
                None
            } else {
                // The callback frees this allocation when LVGL deletes the chart.
                let history =
                    &mut *lvgl::lv_obj_get_user_data(self.processor_chart).cast::<History>();
                if fresh || needs_chart {
                    history.record(executors);
                    lvgl::lv_chart_refresh(self.processor_chart);
                }
                Some(&*history)
            };

            if load == Load::Unavailable {
                text(self.load, "-");
                detail(self.executors, Some(t!("metrics.unsupported")));
            } else {
                let total = total.map(model::format_load);
                text(self.load, total.as_deref().unwrap_or("..."));
                let list = executor_labels(executors, history);
                detail(self.executors, (!list.is_empty()).then_some(&list));
            }
        }
    }

    pub async fn controls(&mut self, interval: u64) {
        let _guard = self.graphics.lock().await;
        unsafe {
            for (index, value) in INTERVALS.iter().enumerate() {
                let control = lvgl::lv_buttonmatrix_ctrl_t_LV_BUTTONMATRIX_CTRL_CHECKED;
                if *value == interval {
                    lvgl::lv_buttonmatrix_set_button_ctrl(self.interval, index as u32, control);
                } else {
                    lvgl::lv_buttonmatrix_clear_button_ctrl(self.interval, index as u32, control);
                }
            }
        }
    }

    pub async fn wait(&mut self, duration: core::time::Duration) {
        embassy_futures::select::select(
            xila::task::suspend(|context| {
                self.window.register_waker(context.waker());
                // The window keeps the last waker, so only an event before the
                // first registration wakes nothing: check the queue after the
                // registration. The check is skipped when another task holds
                // the lock. Such an event then waits for the next wake.
                if let Some(mut guard) = self.graphics.try_lock() {
                    let pending = guard
                        .with_lvgl(|lvgl| self.window.peek_event(lvgl))
                        .unwrap_or(None)
                        .is_some();
                    drop(guard);
                    if pending {
                        context.waker().wake_by_ref();
                    }
                }
            }),
            xila::task::sleep(duration),
        )
        .await;
    }
}

#[cfg(feature = "process-control")]
struct TaskControls {
    task: *mut lvgl::lv_obj_t,
    next: *mut lvgl::lv_obj_t,
    stop: *mut lvgl::lv_obj_t,
}

#[cfg(feature = "process-control")]
impl TaskControls {
    /// The caller holds the graphics lock and `root` is live.
    unsafe fn new(root: *mut lvgl::lv_obj_t, compact: bool) -> Result<Self, NonZeroUsize> {
        unsafe {
            let card = card(root, compact)?;
            lvgl::lv_obj_add_flag(card, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_EVENT_BUBBLE);
            let task = caption(card, t!("task_control.select"))?;
            let buttons = plain(card)?;
            lvgl::lv_obj_add_flag(buttons, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_EVENT_BUBBLE);
            lvgl::lv_obj_set_flex_flow(buttons, lvgl::lv_flex_flow_t_LV_FLEX_FLOW_ROW);
            lvgl::lv_obj_set_style_pad_column(buttons, 8, 0);
            let next = Self::button(buttons, t!("task_control.next"))?;
            let stop = Self::button(buttons, t!("task_control.stop"))?;
            lvgl::lv_obj_add_state(stop, lvgl::lv_state_t_LV_STATE_DISABLED);
            Ok(Self { task, next, stop })
        }
    }

    unsafe fn button(
        parent: *mut lvgl::lv_obj_t,
        title: &str,
    ) -> Result<*mut lvgl::lv_obj_t, NonZeroUsize> {
        unsafe {
            let button = lvgl::lv_button_create(parent);
            if button.is_null() {
                return Err(crate::code(1));
            }
            lvgl::lv_obj_add_flag(button, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_EVENT_BUBBLE);
            let title = label(button, title)?;
            lvgl::lv_obj_set_width(title, lvgl::LV_SIZE_CONTENT);
            lvgl::lv_obj_center(title);
            Ok(button)
        }
    }

    unsafe fn show(&self, value: &str, can_stop: bool) {
        unsafe {
            text(self.task, value);
            lvgl::lv_obj_set_state(self.stop, lvgl::lv_state_t_LV_STATE_DISABLED, !can_stop);
        }
    }
}

// All helpers are called under the graphics lock, with live widget pointers.
unsafe fn primary(object: *mut lvgl::lv_obj_t) -> lvgl::lv_color_t {
    unsafe {
        theme::get_palette_color(object, theme::PaletteColor::Primary)
            .unwrap_or(graphics::color::Color::WHITE)
            .into_lvgl_color()
    }
}

/// A layout-only container: full width, content height, no chrome.
unsafe fn plain(parent: *mut lvgl::lv_obj_t) -> Result<*mut lvgl::lv_obj_t, NonZeroUsize> {
    unsafe {
        let object = lvgl::lv_obj_create(parent);
        if object.is_null() {
            return Err(crate::code(1));
        }
        lvgl::lv_obj_set_size(object, lvgl::lv_pct(100), lvgl::LV_SIZE_CONTENT);
        lvgl::lv_obj_set_style_bg_opa(object, lvgl::LV_OPA_TRANSP, 0);
        lvgl::lv_obj_set_style_border_width(object, 0, 0);
        lvgl::lv_obj_set_style_pad_all(object, 0, 0);
        lvgl::lv_obj_remove_flag(object, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_SCROLLABLE);
        Ok(object)
    }
}

unsafe fn card(
    parent: *mut lvgl::lv_obj_t,
    compact: bool,
) -> Result<*mut lvgl::lv_obj_t, NonZeroUsize> {
    unsafe {
        let card = lvgl::lv_obj_create(parent);
        if card.is_null() {
            return Err(crate::code(1));
        }
        theme::set_surface(card, theme::Surface::Card);
        lvgl::lv_obj_set_size(card, lvgl::lv_pct(100), lvgl::LV_SIZE_CONTENT);
        lvgl::lv_obj_set_flex_flow(card, lvgl::lv_flex_flow_t_LV_FLEX_FLOW_COLUMN);
        lvgl::lv_obj_set_style_pad_all(card, if compact { 8 } else { 14 }, 0);
        lvgl::lv_obj_set_style_pad_row(card, if compact { 2 } else { 6 }, 0);
        lvgl::lv_obj_remove_flag(card, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_SCROLLABLE);
        Ok(card)
    }
}

unsafe fn line_chart(parent: *mut lvgl::lv_obj_t) -> Result<*mut lvgl::lv_obj_t, NonZeroUsize> {
    unsafe {
        let chart = lvgl::lv_chart_create(parent);
        if chart.is_null() {
            return Err(crate::code(1));
        }
        lvgl::lv_obj_set_width(chart, lvgl::lv_pct(100));
        lvgl::lv_obj_set_style_border_width(chart, 0, 0);
        lvgl::lv_obj_set_style_pad_all(chart, 0, 0);
        lvgl::lv_obj_set_style_bg_opa(chart, lvgl::LV_OPA_TRANSP, 0);
        lvgl::lv_obj_set_style_size(chart, 0, 0, lvgl::LV_PART_INDICATOR);
        lvgl::lv_obj_set_style_line_width(chart, 2, lvgl::LV_PART_ITEMS);
        lvgl::lv_chart_set_type(chart, lvgl::lv_chart_type_t_LV_CHART_TYPE_LINE);
        lvgl::lv_chart_set_point_count(chart, HISTORY as u32);
        lvgl::lv_chart_set_div_line_count(chart, 3, 0);
        lvgl::lv_chart_set_update_mode(
            chart,
            lvgl::lv_chart_update_mode_t_LV_CHART_UPDATE_MODE_SHIFT,
        );
        Ok(chart)
    }
}

unsafe fn processor_chart(parent: *mut lvgl::lv_obj_t, height: i32) -> *mut lvgl::lv_obj_t {
    unsafe {
        let Ok(chart) = line_chart(parent) else {
            return ptr::null_mut();
        };
        lvgl::lv_obj_set_height(chart, height);
        lvgl::lv_chart_set_axis_range(
            chart,
            lvgl::lv_chart_axis_t_LV_CHART_AXIS_PRIMARY_Y,
            0,
            i32::from(MAXIMUM_PERCENT),
        );
        let history = Box::into_raw(Box::<History>::default()).cast();
        let event = lvgl::lv_obj_add_event_cb(
            chart,
            Some(processor_chart_event),
            lvgl::lv_event_code_t_LV_EVENT_ALL,
            history,
        );
        if event.is_null() {
            drop(Box::from_raw(history.cast::<History>()));
            lvgl::lv_obj_delete(chart);
            return ptr::null_mut();
        }
        lvgl::lv_obj_set_user_data(chart, history);
        chart
    }
}

unsafe extern "C" fn processor_chart_event(event: *mut lvgl::lv_event_t) {
    unsafe {
        let chart = lvgl::lv_event_get_current_target_obj(event);
        if chart != lvgl::lv_event_get_target_obj(event) {
            return;
        }
        let history = lvgl::lv_event_get_user_data(event).cast::<History>();
        match lvgl::lv_event_get_code(event) {
            lvgl::lv_event_code_t_LV_EVENT_DELETE => drop(Box::from_raw(history)),
            lvgl::lv_event_code_t_LV_EVENT_DRAW_MAIN_END => {
                draw_processor_series(chart, lvgl::lv_event_get_layer(event), &*history);
            }
            _ => {}
        }
    }
}

fn processor_sample_columns(area: &lvgl::lv_area_t) -> Option<impl Fn(usize) -> i32> {
    // LVGL includes both ends. Leave one column at each end for the 2 pixel line.
    let width = area.x2 - area.x1 - 2;
    let first = area.x1 + 1;
    (width > 0).then_some(move |index| first + index as i32 * width / (HISTORY as i32 - 1))
}

/// Draw from the byte rings. Native LVGL chart series keep an i32 per point.
unsafe fn draw_processor_series(
    chart: *mut lvgl::lv_obj_t,
    layer: *mut lvgl::lv_layer_t,
    history: &History,
) {
    unsafe {
        let mut area = lvgl::lv_area_t::default();
        lvgl::lv_obj_get_content_coords(chart, &mut area);
        let Some(sample_column) = processor_sample_columns(&area) else {
            return;
        };
        let height = area.y2 - area.y1;
        if height <= 0 {
            return;
        }
        let mut line = lvgl::lv_draw_line_dsc_t::default();
        lvgl::lv_draw_line_dsc_init(&mut line);
        line.base.layer = layer;
        lvgl::lv_obj_init_draw_line_dsc(chart, lvgl::LV_PART_ITEMS, &mut line);
        for (slot, series) in history.series.iter().enumerate() {
            if let Some(series) = series {
                line.color = lvgl::lv_color_hex(SERIES_COLORS[slot]);
                let mut previous = None;
                for (index, sample) in series.samples().enumerate() {
                    if sample == MISSING {
                        previous = None;
                        continue;
                    }
                    let x = sample_column(index);
                    let y = area.y2 - i32::from(sample) * height / i32::from(MAXIMUM_PERCENT);
                    let (left, top) = previous.unwrap_or(((x - 1).max(area.x1 + 1), y));
                    line.p1.x = left;
                    line.p1.y = top;
                    line.p2.x = x;
                    line.p2.y = y;
                    lvgl::lv_draw_line(layer, &line);
                    previous = Some((x, y));
                }
            }
        }
    }
}

fn executor_labels(executors: &[ExecutorLoad], history: Option<&History>) -> String {
    let mut list = String::new();
    for (index, executor) in executors.iter().enumerate() {
        if index != 0 {
            list.push_str("  ");
        }
        let load = executor.load.map(model::format_load);
        let slot = history.and_then(|history| history.slot(executor.executor));
        if let Some(slot) = slot {
            let _ = write!(list, "#{:06X} ", SERIES_COLORS[slot]);
        }
        let _ = write!(
            list,
            "{}",
            t!(
                "cards.processor_executor",
                // The number of a chart slot stays with its executor and color.
                arg0 = slot.unwrap_or(index) + 1,
                arg1 = load.as_deref().unwrap_or("-")
            )
        );
        if slot.is_some() {
            list.push('#');
        }
    }
    list
}

unsafe fn label(
    parent: *mut lvgl::lv_obj_t,
    value: &str,
) -> Result<*mut lvgl::lv_obj_t, NonZeroUsize> {
    unsafe {
        let label = lvgl::lv_label_create(parent);
        if label.is_null() {
            return Err(crate::code(1));
        }
        lvgl::lv_obj_set_width(label, lvgl::lv_pct(100));
        text(label, value);
        Ok(label)
    }
}

/// Secondary text: small and dimmed through opacity, so it follows the palette.
unsafe fn caption(
    parent: *mut lvgl::lv_obj_t,
    value: &str,
) -> Result<*mut lvgl::lv_obj_t, NonZeroUsize> {
    unsafe {
        let label = label(parent, value)?;
        lvgl::lv_obj_set_style_text_font(label, fonts::get_font_small(), 0);
        lvgl::lv_obj_set_style_text_opa(label, MUTED, 0);
        Ok(label)
    }
}

/// Shows `value` in `label`, or hides the label without one.
unsafe fn detail(label: *mut lvgl::lv_obj_t, value: Option<&str>) {
    unsafe {
        match value {
            Some(value) => {
                text(label, value);
                lvgl::lv_obj_remove_flag(label, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN);
            }
            None => lvgl::lv_obj_add_flag(label, lvgl::lv_obj_flag_t_LV_OBJ_FLAG_HIDDEN),
        }
    }
}

unsafe fn text(label: *mut lvgl::lv_obj_t, value: &str) {
    unsafe {
        // LVGL redraws a label whenever its text is set, changed or not, and
        // most of these stay the same from one sample to the next. Compare the
        // bytes first, so that an unchanged text allocates nothing.
        let current = lvgl::lv_label_get_text(label);
        if !current.is_null() && core::ffi::CStr::from_ptr(current).to_bytes() == value.as_bytes() {
            return;
        }
    }
    // Catalog text and numeric substitutions contain no interior NULs.
    if let Ok(value) = CString::new(value) {
        unsafe { lvgl::lv_label_set_text(label, value.as_ptr()) };
    }
}

#[cfg(feature = "heap_statistics")]
fn sample_heap_regions(regions: &mut String) {
    regions.clear();
    let manager = xila::memory::global_manager();
    let mut index = 0;
    while let Some(region) = manager.get_heap_region_statistics(index) {
        if !regions.is_empty() {
            regions.push('\n');
        }
        let _ = write!(
            regions,
            "{}",
            t!(
                "heap.region",
                arg0 = region.index,
                arg1 = region.free_bytes,
                arg2 = region.largest_free_block,
                arg3 = region.free_block_count
            )
        );
        index = region.index + 1;
    }
}

const WINDOW_ICON_COLOR: graphics::color::Color = graphics::color::Color::new(0, 150, 136);

#[cfg(test)]
#[test]
fn processor_samples_stay_one_column_inside_the_chart() {
    let area = lvgl::lv_area_t {
        x1: 10,
        x2: 110,
        y1: 20,
        y2: 60,
    };
    let sample_column = processor_sample_columns(&area).unwrap();
    assert_eq!(sample_column(0), area.x1 + 1);
    assert_eq!(sample_column(HISTORY - 1), area.x2 - 1);
}

#[cfg(test)]
#[test]
fn window_icon_matches_platform_shortcut() {
    // Keep this in sync with Platforms' tools/fs_image/shortcuts/activity.json.
    assert_eq!(WINDOW_ICON_COLOR, graphics::color::Color::new(0, 150, 136));
}

#[cfg(all(test, feature = "process-control", target_os = "linux"))]
#[xila::task::test(task_path = xila::task)]
async fn task_controls_route_clicks_only_when_available() {
    let standard = testing::initialize(true, false).await;
    let graphics = standard.context.graphics_manager.unwrap();
    let mut view = View::new(graphics).await.unwrap();
    let send_click = async |target| {
        let mut guard = graphics.lock().await;
        guard
            .with_lvgl(|_| unsafe {
                lvgl::lv_obj_send_event(
                    target,
                    lvgl::lv_event_code_t_LV_EVENT_CLICKED,
                    ptr::null_mut(),
                )
            })
            .unwrap();
    };
    send_click(view.task_controls.next).await;
    assert!(matches!(view.action().await, Some(Action::NextTask)));

    send_click(view.task_controls.stop).await;
    assert!(view.action().await.is_none());
    view.show_task_control("#1 Example", true).await;
    send_click(view.task_controls.stop).await;
    assert!(matches!(view.action().await, Some(Action::StopTask)));

    send_click(view.task_controls.next).await;
    send_click(view.task_controls.stop).await;
    assert!(matches!(view.action().await, Some(Action::NextTask)));
    view.show_task_control("#2 Another task", true).await;
    assert!(view.action().await.is_none());
}
