//! Main screen: a header with the title, the time since the last refresh and
//! the errors, then a grid of panel tiles.

use std::{
    thread::sleep,
    time::{Duration, Instant},
};

use dashboard::{
    configuration::{Configuration, Kind, Panel},
    error::Error,
    format::{BAR_STEPS, bar_length, format_value, level},
    grafana,
    model::Reload,
    net::device::Devices,
    query::CHART_POINTS,
    response::{PanelData, spread},
    storage::Storage,
    text::{age, error_message},
};
use embedded_i18n::t;
use wasm::*;

use crate::settings::{Context, Outcome, Settings};
use crate::widgets::*;

include!(concat!(env!("OUT_DIR"), "/shortcut_icon.rs"));

/// Windows narrower than this show two tiles per row instead of three.
const WIDE_MINIMUM_WIDTH: i32 = 400;
/// Series colours of a chart, in order.
const CHART_COLORS: [u32; 3] = [0x3B82F6, 0xF97316, 0xA855F7];
/// Chart values are scaled to this range, with a margin at both ends.
const CHART_TOP: i32 = 1_000;
const CHART_MARGIN: i32 = 60;
/// LVGL's marker for a missing chart point.
const POINT_NONE: i32 = i32::MAX;
const ERROR_COLOR: u32 = 0xEF4444;
const MUTED_COLOR: u32 = 0x71717A;
/// A tap within this time of the end of a refresh does not start another
/// one: taps made while the guest waited on the network are queued, and would
/// otherwise repeat the refresh back to back.
const TAP_REFRESH_INTERVAL: Duration = Duration::from_secs(3);

/// What a request needs of the configuration, without the cached panels.
fn connection(configuration: &Configuration) -> Configuration {
    Configuration {
        url: configuration.url.clone(),
        data_source: configuration.data_source.clone(),
        dashboard: configuration.dashboard.clone(),
        ..Configuration::default()
    }
}

/// One series of a value panel with several series or with bars.
struct Row {
    container: ObjectHandle,
    name: ObjectHandle,
    value: ObjectHandle,
    bar: Option<ObjectHandle>,
}

impl Row {
    /// A label pair, and below it a bar when the panel shows bars.
    unsafe fn new(parent: ObjectHandle, bars: bool) -> wasm::Result<Self> {
        unsafe {
            let container = flex(parent, FlexFlow::RowWrap)?;
            if bars {
                object_set_padding(container, 2)?;
            } else {
                object_set_height(container, 36)?;
            }
            let name = label(container, "", FONT_MEDIUM)?;
            object_set_width(name, 0)?;
            object_set_flex_grow(name, 1)?;
            let value = label(container, "", FONT_MEDIUM)?;
            let bar = if bars {
                // It takes the whole width, so it wraps below the labels.
                let bar = bar_create(container)?;
                object_set_size(bar, percentage(100)?, 6)?;
                range_set_range(bar, 0, BAR_STEPS)?;
                Some(bar)
            } else {
                None
            };
            Ok(Self {
                container,
                name,
                value,
                bar,
            })
        }
    }
}

struct Chart {
    object: ObjectHandle,
    slots: [u32; 3],
    legend: [ObjectHandle; 3],
    legend_items: [ObjectHandle; 3],
}

struct Tile {
    value: ObjectHandle,
    /// Holds a row per series when a value panel has several or shows bars.
    rows_container: ObjectHandle,
    rows: Vec<Row>,
    chart: Option<Chart>,
    /// Row with the range at the left and the hidden series count at the right.
    footer_row: ObjectHandle,
    footer: ObjectHandle,
    /// Number of series that the tile does not show.
    more: ObjectHandle,
    error: ObjectHandle,
}

pub struct Interface {
    window: ObjectHandle,
    columns: i32,
    storage: Option<Storage>,
    configuration: Option<Configuration>,
    token: Option<String>,
    title: ObjectHandle,
    status: ObjectHandle,
    reload_button: ObjectHandle,
    settings_button: ObjectHandle,
    notice: ObjectHandle,
    grid: ObjectHandle,
    tiles: Vec<Tile>,
    panels: Vec<Panel>,
    last_refresh: Option<Instant>,
    /// End of the last refresh attempt, successful or not.
    refresh_ended: Option<Instant>,
    next_refresh: Option<Instant>,
    /// Error of the last refresh, or of reading the configuration.
    error: Option<Error>,
    /// Why the dashboard could not be reloaded; its cached panels show.
    reload_error: Option<Error>,
    shown_status: String,
    settings: Option<Settings>,
}

impl Interface {
    pub fn new() -> wasm::Result<Self> {
        unsafe {
            require_graphics(GUEST_MINIMUM_MINOR, FEATURE_GRAPHICS)?;
            let window = window_create()?;
            window_set_icon(window, ICON_TEXT.as_ptr(), ICON_COLOR)?;
            let _ = window_set_caption(window, APPLICATION_NAME.as_ptr(), 0);
            object_set_flex_flow(window, FlexFlow::Column)?;
            object_remove_flag(window, ObjectFlag::Scrollable)?;
            object_update_layout(window)?;
            let columns = if object_get_width(window)? < WIDE_MINIMUM_WIDTH {
                2
            } else {
                3
            };
            object_set_padding(window, 4)?;

            // The title is the name of the imported dashboard. It stays empty
            // until a dashboard is imported.
            let header = layout::bar(window)?;
            let title = label(header, "", FONT_LARGE)?;
            object_set_width(title, 0)?;
            object_set_flex_grow(title, 1)?;
            let status = label(header, "", FONT_SMALL)?;
            object_set_text_color(status, MUTED_COLOR, 0)?;
            let reload_button = button(header, SYMBOL_REFRESH, OUTLINE)?;
            let settings_button = button(header, SYMBOL_SETTINGS, OUTLINE)?;
            for action in [reload_button, settings_button] {
                object_set_size(action, layout::ACTION, layout::ACTION)?;
                object_set_padding(action, 0)?;
            }

            let notice = paragraph(window, "", FONT_SMALL)?;
            object_set_text_color(notice, ERROR_COLOR, 0)?;
            set_hidden(notice, true)?;

            let grid = Self::create_grid(window)?;

            Ok(Self {
                window,
                columns,
                storage: Storage::from_environment(),
                configuration: None,
                token: None,
                title,
                status,
                reload_button,
                settings_button,
                notice,
                grid,
                tiles: Vec::new(),
                panels: Vec::new(),
                last_refresh: None,
                refresh_ended: None,
                next_refresh: None,
                error: None,
                reload_error: None,
                shown_status: String::new(),
                settings: None,
            })
        }
    }

    unsafe fn create_grid(window: ObjectHandle) -> wasm::Result<ObjectHandle> {
        unsafe {
            let grid = container(window)?;
            object_set_width(grid, percentage(100)?)?;
            object_set_flex_grow(grid, 1)?;
            object_set_flex_flow(grid, FlexFlow::Column)?;
            object_set_flex_align(grid, FlexAlign::Start, FlexAlign::Start, FlexAlign::Start)?;
            object_add_flag(grid, ObjectFlag::Scrollable)?;
            Ok(grid)
        }
    }

    /// Reads the files, imports the dashboard and shows the first values;
    /// opens the settings when there is no configuration yet.
    fn start(&mut self) -> wasm::Result<()> {
        match &self.storage {
            None => self.error = Some(Error::Storage),
            Some(storage) => {
                match storage.load() {
                    Ok(configuration) => self.configuration = configuration,
                    Err(error) => self.error = Some(error),
                }
                self.token = storage.token().ok().flatten();
            }
        }
        if self.configuration.is_none() {
            self.show_notice()?;
            if self.error.is_none() {
                return self.open_settings();
            }
            return Ok(());
        }
        if self
            .configuration
            .as_ref()
            .is_some_and(|configuration| configuration.dashboard.is_some())
        {
            self.reload_dashboard()?;
        }
        self.rebuild()?;
        self.refresh()
    }

    /// Shows `text` in the status line right away, before a blocking call.
    fn show_busy(&mut self, text: &str) -> wasm::Result<()> {
        unsafe {
            set_text(self.status, text)?;
            object_set_text_color(self.status, MUTED_COLOR, 0)?;
        }
        self.shown_status = String::from(text);
        // Let the display catch up before the guest blocks on the network.
        sleep(Duration::from_millis(30));
        Ok(())
    }

    fn reload_dashboard(&mut self) -> wasm::Result<()> {
        let Some(configuration) = self.configuration.as_mut() else {
            return Ok(());
        };
        if configuration.dashboard.is_none() {
            return Ok(());
        }
        let Some(token) = self.token.clone() else {
            self.reload_error = Some(Error::MissingToken);
            return Ok(());
        };
        let configuration_snapshot = connection(configuration);
        self.show_busy(t!("header.importing"))?;
        let result = grafana::import(&mut Devices, &configuration_snapshot, &token);
        let configuration = self.configuration.as_mut().expect("checked above");
        match configuration.apply_import(result) {
            Reload::Imported => {
                self.reload_error = None;
                if let Some(storage) = &self.storage
                    && let Err(error) = storage.save(configuration)
                {
                    self.error = Some(error);
                }
            }
            Reload::Failed(error) => self.reload_error = Some(error),
        }
        Ok(())
    }

    /// Recreates the header title and the tiles from the configuration.
    fn rebuild(&mut self) -> wasm::Result<()> {
        unsafe {
            delete(self.grid)?;
            self.grid = Self::create_grid(self.window)?;
        }
        self.tiles.clear();
        self.panels.clear();
        let title = self
            .configuration
            .as_ref()
            .and_then(|configuration| configuration.current_import())
            .map(|imported| imported.title.as_str())
            .unwrap_or_default();
        unsafe {
            set_text(self.title, title)?;
            set_hidden(
                self.reload_button,
                self.configuration
                    .as_ref()
                    .is_none_or(|configuration| configuration.dashboard.is_none()),
            )?;
        }
        if let Some(configuration) = &self.configuration {
            self.panels = configuration
                .visible_panels()
                .into_iter()
                .cloned()
                .collect();
        }
        let mut grid = layout::CardGrid::new(self.grid, self.columns);
        for index in 0..self.panels.len() {
            let tile = unsafe { self.create_tile(index, &mut grid)? };
            self.tiles.push(tile);
        }
        self.show_notice()
    }

    unsafe fn create_tile(&self, index: usize, grid: &mut layout::CardGrid) -> wasm::Result<Tile> {
        let panel = &self.panels[index];
        let chart = panel.kind() == Kind::Chart;
        unsafe {
            let card = grid.card(
                if chart { 2 } else { 1 },
                if self.columns == 3 { 208 } else { 140 },
            )?;
            object_set_flex_align(
                card,
                FlexAlign::SpaceBetween,
                FlexAlign::Start,
                FlexAlign::Start,
            )?;
            paragraph(card, &panel.title, FONT_MEDIUM)?;
            let value = paragraph(card, "-", if chart { FONT_LARGE } else { FONT_EXTRA_LARGE })?;
            let rows_container = flex(card, FlexFlow::Column)?;
            let chart = if chart {
                let legend = flex(card, FlexFlow::RowWrap)?;
                object_set_padding(legend, layout::GAP)?;
                let mut labels = [0; 3];
                let mut legend_items = [0; 3];
                for (position, (label_slot, color)) in
                    labels.iter_mut().zip(CHART_COLORS).enumerate()
                {
                    let item = flex(legend, FlexFlow::Row)?;
                    object_set_width(item, size_content())?;
                    object_set_padding(item, 3)?;
                    let swatch = container(item)?;
                    object_set_size(swatch, 10, 10)?;
                    object_set_background(swatch, color, 255, 0)?;
                    *label_slot = label(item, "", FONT_SMALL)?;
                    legend_items[position] = item;
                    set_hidden(item, true)?;
                }
                let object = chart_create(card)?;
                object_set_size(
                    object,
                    percentage(100)?,
                    if self.columns == 3 { 78 } else { 72 },
                )?;
                chart_set_type(object, ChartType::Line)?;
                chart_set_point_count(object, CHART_POINTS)?;
                chart_set_axis_range(object, ChartAxis::PrimaryY, 0, CHART_TOP)?;
                let mut slots = [0; 3];
                for (slot, color) in slots.iter_mut().zip(CHART_COLORS) {
                    *slot = chart_add_series_slot(object, color)?;
                }
                Some(Chart {
                    object,
                    slots,
                    legend: labels,
                    legend_items,
                })
            } else {
                None
            };
            let footer_row = layout::group(card, FlexFlow::Row, 0)?;
            object_set_flex_align(
                footer_row,
                FlexAlign::SpaceBetween,
                FlexAlign::Center,
                FlexAlign::Center,
            )?;
            set_hidden(footer_row, true)?;
            let footer = label(footer_row, "", FONT_SMALL)?;
            object_set_text_color(footer, MUTED_COLOR, 0)?;
            let more = label(footer_row, "", FONT_SMALL)?;
            object_set_text_color(more, MUTED_COLOR, 0)?;
            let error = paragraph(card, "", FONT_SMALL)?;
            object_set_text_color(error, ERROR_COLOR, 0)?;
            set_hidden(error, true)?;
            Ok(Tile {
                value,
                rows_container,
                rows: Vec::new(),
                chart,
                footer_row,
                footer,
                more,
                error,
            })
        }
    }

    /// Runs every panel query and updates the tiles.
    fn refresh(&mut self) -> wasm::Result<()> {
        let period = self
            .configuration
            .as_ref()
            .map_or(60, |configuration| configuration.refresh_seconds());
        self.next_refresh = Some(Instant::now() + Duration::from_secs(u64::from(period)));
        let Some(configuration) = &self.configuration else {
            return Ok(());
        };
        if self.panels.is_empty() {
            return Ok(());
        }
        let Some(token) = self.token.clone() else {
            self.error = Some(Error::MissingToken);
            return Ok(());
        };
        let configuration = connection(configuration);
        self.show_busy(t!("header.loading"))?;
        let panels: Vec<&Panel> = self.panels.iter().collect();
        match grafana::query(&mut Devices, &configuration, &token, &panels) {
            Ok(data) => {
                drop(panels);
                for index in 0..self.tiles.len() {
                    let data = data.get(index).cloned().unwrap_or_default();
                    unsafe { self.update_tile(index, &data)? };
                }
                self.error = None;
                self.last_refresh = Some(Instant::now());
            }
            Err(error) => self.error = Some(error),
        }
        // The period counts from the end of the refresh.
        let ended = Instant::now();
        self.refresh_ended = Some(ended);
        self.next_refresh = Some(ended + Duration::from_secs(u64::from(period)));
        self.shown_status.clear();
        Ok(())
    }

    unsafe fn set_value(
        label: ObjectHandle,
        value: Option<f64>,
        panel: &Panel,
    ) -> wasm::Result<()> {
        unsafe {
            match value {
                Some(value) => {
                    set_text(label, &format_value(value, panel.unit(), panel.decimals))?;
                    if let Some(color) = level(value, panel.warning, panel.critical).color() {
                        object_set_text_color(label, color, 0)?;
                    }
                }
                None => set_text(label, "-")?,
            }
        }
        Ok(())
    }

    /// Sets the length of a bar, in the color of the threshold that the
    /// value reaches. Without thresholds, the theme colors the bar.
    unsafe fn set_bar(
        bar: ObjectHandle,
        value: Option<f64>,
        panel: &Panel,
        minimum: f64,
        maximum: f64,
    ) -> wasm::Result<()> {
        unsafe {
            let length = value.map_or(0, |value| bar_length(value, minimum, maximum));
            range_set_value(bar, length, false)?;
            let color = value.and_then(|value| level(value, panel.warning, panel.critical).color());
            if let Some(color) = color {
                object_set_background(bar, color, 255, PART_INDICATOR)?;
            }
        }
        Ok(())
    }

    unsafe fn update_tile(&mut self, index: usize, data: &PanelData) -> wasm::Result<()> {
        let panel = self.panels[index].clone();
        let tile = &mut self.tiles[index];
        unsafe {
            set_hidden(tile.error, data.error.is_none())?;
            if let Some(error) = &data.error {
                set_text(tile.error, error)?;
            }
            let mut footer = String::new();
            if data.series.is_empty() && data.error.is_none() {
                footer.push_str(t!("tile.no_data"));
            }
            match &tile.chart {
                None if data.series.len() > 1
                    || (panel.bars.is_some() && !data.series.is_empty()) =>
                {
                    set_hidden(tile.value, true)?;
                    while tile.rows.len() < data.series.len() {
                        let row = Row::new(tile.rows_container, panel.bars.is_some())?;
                        tile.rows.push(row);
                    }
                    let limits = panel.bars.map(|bars| {
                        let values = data.series.iter().filter_map(|series| series.last);
                        bars.limits(panel.unit(), values)
                    });
                    for (position, row) in tile.rows.iter().enumerate() {
                        let series = data.series.get(position);
                        set_hidden(row.container, series.is_none())?;
                        if let Some(series) = series {
                            set_text(row.name, &series.name)?;
                            Self::set_value(row.value, series.last, &panel)?;
                            if let (Some(bar), Some((minimum, maximum))) = (row.bar, limits) {
                                Self::set_bar(bar, series.last, &panel, minimum, maximum)?;
                            }
                        }
                    }
                }
                None => {
                    set_hidden(tile.value, false)?;
                    for row in &tile.rows {
                        set_hidden(row.container, true)?;
                    }
                    Self::set_value(
                        tile.value,
                        data.series.first().and_then(|series| series.last),
                        &panel,
                    )?;
                }
                Some(chart) => {
                    Self::set_value(
                        tile.value,
                        data.series.first().and_then(|series| series.last),
                        &panel,
                    )?;
                    let named = data.series.len() > 1
                        || data.series.iter().any(|series| !series.name.is_empty());
                    for (position, legend) in chart.legend.iter().enumerate() {
                        let series = data.series.get(position).filter(|_| named);
                        set_hidden(chart.legend_items[position], series.is_none())?;
                        if let Some(series) = series {
                            set_text(*legend, &series.name)?;
                        }
                    }
                    if let Some((minimum, maximum)) = Self::draw_chart(chart, data)? {
                        footer = t!(
                            "tile.range",
                            minimum = format_value(minimum, panel.unit(), panel.decimals),
                            maximum = format_value(maximum, panel.unit(), panel.decimals)
                        )
                        .to_string();
                    }
                }
            }
            set_hidden(tile.footer_row, footer.is_empty() && data.more == 0)?;
            set_text(tile.footer, &footer)?;
            if data.more > 0 {
                set_text(tile.more, &t!("tile.more", count = data.more).to_string())?;
            } else {
                set_text(tile.more, "")?;
            }
        }
        Ok(())
    }

    /// Draws the series scaled to their common range, each sample at its time,
    /// and returns that range.
    unsafe fn draw_chart(chart: &Chart, data: &PanelData) -> wasm::Result<Option<(f64, f64)>> {
        let series = &data.series;
        let range = series.iter().flat_map(|series| series.points.iter()).fold(
            None,
            |range: Option<(f32, f32)>, value| match range {
                None => Some((*value, *value)),
                Some((low, high)) => Some((low.min(*value), high.max(*value))),
            },
        );
        let window = data.window.unwrap_or_default();
        let mut slots = [None; CHART_POINTS as usize];
        let mut values = [POINT_NONE; CHART_POINTS as usize];
        for (position, series_slot) in chart.slots.iter().enumerate() {
            slots.fill(None);
            if let Some(series) = series.get(position) {
                spread(&series.points, series.span, window, &mut slots);
            }
            for (value, slot) in values.iter_mut().zip(slots) {
                *value = match (slot, range) {
                    (Some(sample), Some((low, high))) => {
                        let span = high - low;
                        let fraction = if span > 0.0 {
                            (sample - low) / span
                        } else {
                            0.5
                        };
                        CHART_MARGIN + (fraction * (CHART_TOP - 2 * CHART_MARGIN) as f32) as i32
                    }
                    _ => POINT_NONE,
                };
            }
            unsafe { chart_set_values(chart.object, *series_slot, values.as_ptr(), CHART_POINTS)? };
        }
        Ok(range.map(|(low, high)| (f64::from(low), f64::from(high))))
    }

    fn show_notice(&mut self) -> wasm::Result<()> {
        let text = if let Some(error) = &self.reload_error {
            Some(t!("main.not_reloaded", error = error_message(error)).to_string())
        } else if self.configuration.is_none() {
            Some(String::from(t!("main.not_configured")))
        } else if self.panels.is_empty() {
            Some(String::from(t!("main.no_panels")))
        } else {
            None
        };
        unsafe {
            set_hidden(self.notice, text.is_none())?;
            set_text(self.notice, text.as_deref().unwrap_or(""))?;
        }
        Ok(())
    }

    /// Status line: the error of the last refresh, else the time since it.
    fn update_status(&mut self) -> wasm::Result<()> {
        let (text, color) = match (&self.error, self.last_refresh) {
            (Some(error), _) => (error_message(error), ERROR_COLOR),
            (None, Some(last)) => (
                t!("header.updated", age = age(last.elapsed().as_secs())).to_string(),
                MUTED_COLOR,
            ),
            (None, None) => (String::new(), MUTED_COLOR),
        };
        if text != self.shown_status {
            unsafe {
                set_text(self.status, &text)?;
                object_set_text_color(self.status, color, 0)?;
            }
            self.shown_status = text;
        }
        Ok(())
    }

    fn open_settings(&mut self) -> wasm::Result<()> {
        let token_saved = self.token.is_some();
        let settings =
            unsafe { Settings::open(self.window, self.configuration.as_ref(), token_saved)? };
        self.settings = Some(settings);
        Ok(())
    }

    fn close_settings(&mut self) -> wasm::Result<()> {
        if let Some(settings) = self.settings.take() {
            unsafe { settings.close()? };
        }
        Ok(())
    }

    /// Applies a configuration saved by the settings.
    fn apply_saved(&mut self, configuration: Configuration) -> wasm::Result<()> {
        let previous_dashboard = self
            .configuration
            .as_ref()
            .and_then(|configuration| configuration.dashboard.clone());
        self.token = self
            .storage
            .as_ref()
            .and_then(|storage| storage.token().ok().flatten());
        let reload = configuration.dashboard.is_some()
            && (configuration.dashboard != previous_dashboard
                || configuration.current_import().is_none());
        self.configuration = Some(configuration);
        self.error = None;
        self.reload_error = None;
        self.last_refresh = None;
        if reload {
            self.reload_dashboard()?;
        }
        self.rebuild()?;
        self.refresh()
    }

    fn handle(&mut self, code: u32, target: ObjectHandle) -> wasm::Result<()> {
        if let Some(settings) = &mut self.settings {
            let mut context = Context {
                storage: self.storage.as_ref(),
                token: self.token.as_deref(),
            };
            match unsafe { settings.handle(code, target, &mut context)? } {
                Outcome::Stay => (),
                Outcome::Close => {
                    self.close_settings()?;
                    self.show_notice()?;
                }
                Outcome::Saved(configuration) => {
                    self.close_settings()?;
                    self.apply_saved(*configuration)?;
                }
            }
            return Ok(());
        }
        if code != EventCode::Clicked as u32 {
            return Ok(());
        }
        if target == self.settings_button {
            self.open_settings()
        } else if target == self.reload_button {
            self.reload_dashboard()?;
            self.rebuild()?;
            self.refresh()
        } else if self
            .refresh_ended
            .is_some_and(|ended| ended.elapsed() < TAP_REFRESH_INTERVAL)
        {
            Ok(())
        } else {
            // A tap anywhere else refreshes the values.
            self.refresh()
        }
    }

    pub fn run(&mut self) -> wasm::Result<()> {
        self.start()?;
        loop {
            while let Some(EventRecord {
                kind: code, target, ..
            }) = next_window_event(self.window)?
            {
                if code == EVENT_CLOSE_REQUESTED {
                    unsafe { delete(self.window)? };
                    return Ok(());
                }
                self.handle(code, target)?;
            }
            if self.settings.is_none()
                && self.next_refresh.is_some_and(|next| Instant::now() >= next)
            {
                self.refresh()?;
            }
            if self.settings.is_none() {
                self.update_status()?;
            }
            let timeout = if self.settings.is_some() {
                WAIT_WITHOUT_TIME_LIMIT
            } else {
                let now = Instant::now();
                let mut deadline = self.next_refresh;
                if self.error.is_none()
                    && let Some(last) = self.last_refresh
                {
                    let elapsed = now.saturating_duration_since(last).as_secs();
                    let next_step = if elapsed < 60 {
                        elapsed + 1
                    } else if elapsed < 3_600 {
                        (elapsed / 60 + 1) * 60
                    } else {
                        (elapsed / 3_600 + 1) * 3_600
                    };
                    let age_deadline = last + Duration::from_secs(next_step);
                    deadline = Some(match deadline {
                        Some(existing) => existing.min(age_deadline),
                        None => age_deadline,
                    });
                }
                match deadline {
                    Some(deadline) => deadline
                        .saturating_duration_since(now)
                        .as_millis()
                        .min(u128::from(u32::MAX)) as u32,
                    None => WAIT_WITHOUT_TIME_LIMIT,
                }
            };
            if timeout != 0 {
                wait_window_event(self.window, timeout)?;
            }
        }
    }
}
