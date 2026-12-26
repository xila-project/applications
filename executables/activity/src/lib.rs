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
use xila::executable::{self, ExecutableContext, ExecutableTrait, Standard};
use xila::file_system::PACKAGE_NAME_PREFIX;
use xila::task::TaskIdentifier;
#[cfg(feature = "process-control")]
use xila::{
    internationalization::t,
    task::{StopOutcome, TaskAuthority},
};

pub struct ActivityExecutable;
impl ExecutableTrait for ActivityExecutable {
    fn main(standard: Standard<'static>, arguments: Vec<String>) -> executable::MainFuture {
        Box::pin(run(standard.context, arguments))
    }
}

/// Activity does not use the standard streams. A parameter would keep them open,
/// and in memory, as long as the window.
async fn run(
    context: &'static ExecutableContext,
    arguments: Vec<String>,
) -> Result<(), NonZeroUsize> {
    let mut config = Config::parse(&arguments).map_err(|_| code(2))?;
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
        // A stop request wakes the wait at the end of the loop.
        if context.task_manager.termination_requested(task) {
            return Ok(());
        }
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
                // The state of the count is large, and the count is rare.
                devices = Box::pin(devices::count(context.virtual_file_system, task)).await;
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
        // The prefix would leave little space for the package identifier.
        let name = name
            .as_deref()
            .map(|name| name.strip_prefix(PACKAGE_NAME_PREFIX).unwrap_or(name));
        sampler.tasks_mut().set_name(index, name);
    }
}

fn code(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).unwrap()
}

#[cfg(all(test, target_os = "linux"))]
#[xila::task::test(task_path = xila::task)]
async fn stops_on_a_termination_request() {
    let standard = testing::initialize(true, false).await;
    let task_manager = standard.context.task_manager;
    let parent = task_manager.get_current_task_identifier().await;
    let (application, identifier) = task_manager
        .spawn(parent, "Activity", None, move |_| {
            let future = ActivityExecutable::main(standard, Vec::new());
            // The program keeps this future as long as its window. The future must not hold the
            // standard streams, which an async function stores two times.
            let size = size_of_val(&*future);
            let program = size_of::<load::Sampler>() + size_of::<View>();
            let limit = program + 2 * size_of::<Standard>();
            assert!(size < limit, "{size} bytes, limit {limit}");
            future
        })
        .await
        .unwrap();
    // Let the application wait for its next sample.
    xila::task::sleep(Duration::from_millis(500)).await;
    assert!(!application.is_finished());

    task_manager
        .send_signal(identifier, xila::task::signal::Signal::Termination)
        .unwrap();
    for _ in 0..500 {
        if application.is_finished() {
            break;
        }
        xila::task::sleep(Duration::from_millis(10)).await;
    }
    assert!(application.is_finished(), "Activity ignored the request");
    assert!(application.join().await.is_ok());
}
