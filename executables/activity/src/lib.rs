#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

xila::internationalization::i18n!("locales");

mod devices;
mod interface;
mod load;
mod model;
mod processor_history;
mod task_list;

#[cfg(all(test, target_os = "linux"))]
testing_support::instantiate_global_allocator!();

#[cfg(feature = "process-control")]
use alloc::format;
use alloc::{boxed::Box, string::String, vec::Vec};
use core::{num::NonZeroUsize, time::Duration};
use interface::{Action, View};
use model::{Config, MemorySample};
use xila::executable::{self, ExecutableTrait, Standard};
use xila::task::TaskIdentifier;
#[cfg(feature = "process-control")]
use xila::{
    internationalization::t,
    task::{StopOutcome, TaskAuthority},
};

pub struct ActivityExecutable;
impl ExecutableTrait for ActivityExecutable {
    fn main(standard: Standard<'static>, arguments: Vec<String>) -> executable::MainFuture {
        Box::pin(run(standard, arguments))
    }
}

async fn run(standard: Standard<'static>, arguments: Vec<String>) -> Result<(), NonZeroUsize> {
    let mut config = Config::parse(&arguments).map_err(|_| code(2))?;
    let context = standard.context;
    let graphics = context.graphics_manager.ok_or(code(1))?;
    let mut view = View::new(graphics).await?;
    let mut shown_controls = None;
    let mut next_sample = Duration::ZERO;
    let mut sampler = load::Sampler::default();
    let task = context.task_manager.get_current_task_identifier().await;
    let mut devices = None;
    let mut next_devices = Duration::ZERO;
    #[cfg(feature = "process-control")]
    let mut selected: Option<TaskAuthority<'_>> = None;
    loop {
        if let Some(action) = view.action().await {
            match action {
                Action::Close => {
                    return Ok(());
                }
                Action::Interval(interval) => {
                    config.interval_ms = interval;
                    next_sample = Duration::ZERO;
                }
                #[cfg(feature = "process-control")]
                Action::NextTask => {
                    let manager = context.task_manager;
                    let after = selected.as_ref().map(TaskAuthority::identifier);
                    selected = manager.next_task(after).or_else(|| manager.next_task(None));
                    match selected.and_then(|target| {
                        target
                            .owner_and_name()
                            .ok()
                            .map(|(_, name)| (target.identifier(), name))
                    }) {
                        Some((identifier, name)) => {
                            // An LVGL label cannot contain a NUL.
                            let name = name.split('\0').next().unwrap_or_default();
                            view.show_task_control(&format!("#{identifier} {name}"), true)
                                .await;
                        }
                        None => {
                            view.show_task_control(t!("task_control.select"), false)
                                .await
                        }
                    }
                }
                #[cfg(feature = "process-control")]
                Action::StopTask => {
                    if let Some(target) = selected {
                        let identifier = target.identifier();
                        let progress =
                            format!("{}", t!("task_control.stopping", arg0 = identifier));
                        view.show_task_control(&progress, false).await;
                        let status = match target.stop().await {
                            Ok(StopOutcome::Exited) => {
                                format!("{}", t!("task_control.exited", arg0 = identifier))
                            }
                            Ok(StopOutcome::KillRequested) => {
                                format!("{}", t!("task_control.kill_requested", arg0 = identifier))
                            }
                            Err(error) => format!("{error}"),
                        };
                        view.show_task_control(&status, false).await;
                    }
                }
            }
        }
        let now = context.time_manager.uptime();
        if now >= next_sample {
            // The device count awaits without holding the UI lock.
            let count = context.task_manager.get_task_count();
            let memory = xila::memory::global_manager();
            let memory = MemorySample::new(memory.get_used(), memory.get_total_size());
            sampler.sample(context.task_manager);
            name_tasks(&mut sampler, context.task_manager);
            if now >= next_devices {
                devices = devices::count(context.virtual_file_system, task).await;
                next_devices = now + devices::PERIOD;
            }
            view.refresh(
                now.as_secs(),
                count,
                memory,
                devices,
                sampler.latest(),
                sampler.tasks(),
            )
            .await;
            next_sample = now + Duration::from_millis(config.interval_ms);
        }
        if shown_controls != Some(config.interval_ms) {
            view.controls(config.interval_ms).await;
            shown_controls = Some(config.interval_ms);
        }
        let delay = model::bounded_wait(next_sample, context.time_manager.uptime());
        view.wait(delay).await;
    }
}

/// Asks Core for the name of each row that has none. A row keeps its name
/// while its task stays in the list, so most refreshes ask nothing.
fn name_tasks(sampler: &mut load::Sampler, manager: &xila::task::Manager) {
    for index in 0..task_list::ROWS {
        let Some(identifier) = sampler.tasks().unnamed(index) else {
            continue;
        };
        let name = manager
            .get_name(TaskIdentifier::from(identifier as usize))
            .ok();
        sampler.tasks_mut().set_name(index, name.as_deref());
    }
}

fn code(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).unwrap()
}
