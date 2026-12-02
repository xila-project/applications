#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

xila::internationalization::i18n!("locales");

mod interface;
mod load;
mod model;
mod processor_history;

#[cfg(all(test, target_os = "linux"))]
testing_support::instantiate_global_allocator!();

use alloc::{boxed::Box, string::String, vec::Vec};
use core::{num::NonZeroUsize, time::Duration};
use interface::{Action, View};
use model::{Config, MemorySample};
use xila::executable::{self, ExecutableTrait, Standard};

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
            }
        }
        let now = context.time_manager.uptime();
        if now >= next_sample {
            // Provider awaits occur without holding the UI lock.
            let count = context.task_manager.get_task_count().await;
            let memory = xila::memory::global_manager();
            let memory = MemorySample::new(memory.get_used(), memory.get_total_size());
            let load = sampler.sample(context.task_manager);
            view.refresh(now.as_secs(), count, memory, load).await;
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

fn code(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).unwrap()
}
