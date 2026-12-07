use alloc::boxed::Box;
use xila::executable::ExecutableTrait;

use crate::host::{
    DEFAULT_MEMORY_LIMIT, DEFAULT_SOURCE_LIMIT, LaunchOptions, execute_with_options,
};

/// Default extra bytes for guests without a declared memory maximum.
pub const DEFAULT_MEMORY_GROWTH_ALLOWANCE: usize = 64 * 1024;

pub struct WasmExecutable;

impl WasmExecutable {
    /// Create a runner with the limits of one board, in bytes.
    ///
    /// - `SOURCE_LIMIT`: the largest module file that the runner reads.
    /// - `MEMORY_LIMIT`: the largest linear memory block that the runner
    ///   reserves for one guest. A declared maximum above it is lowered to
    ///   it, and a guest whose initial memory exceeds it does not start.
    /// - `GROWTH_ALLOWANCE`: the bytes above the initial memory that a guest
    ///   without a declared maximum may grow by, within `MEMORY_LIMIT`.
    pub const fn with_limits<
        const SOURCE_LIMIT: usize,
        const MEMORY_LIMIT: usize,
        const GROWTH_ALLOWANCE: usize,
    >() -> impl ExecutableTrait {
        ConfiguredWasmExecutable::<SOURCE_LIMIT, MEMORY_LIMIT, GROWTH_ALLOWANCE>
    }
}

impl ExecutableTrait for WasmExecutable {
    fn main(
        standard: xila::executable::Standard<'static>,
        arguments: alloc::vec::Vec<alloc::string::String>,
    ) -> xila::executable::MainFuture {
        ConfiguredWasmExecutable::<
            DEFAULT_SOURCE_LIMIT,
            DEFAULT_MEMORY_LIMIT,
            DEFAULT_MEMORY_GROWTH_ALLOWANCE,
        >::main(standard, arguments)
    }
}

struct ConfiguredWasmExecutable<
    const SOURCE_LIMIT: usize,
    const MEMORY_LIMIT: usize,
    const GROWTH_ALLOWANCE: usize,
>;

impl<const SOURCE_LIMIT: usize, const MEMORY_LIMIT: usize, const GROWTH_ALLOWANCE: usize>
    ExecutableTrait for ConfiguredWasmExecutable<SOURCE_LIMIT, MEMORY_LIMIT, GROWTH_ALLOWANCE>
{
    fn main(
        standard: xila::executable::Standard<'static>,
        arguments: alloc::vec::Vec<alloc::string::String>,
    ) -> xila::executable::MainFuture {
        Box::pin(execute_with_options(
            standard,
            arguments,
            Default::default(),
            LaunchOptions::with_limits(SOURCE_LIMIT, MEMORY_LIMIT, GROWTH_ALLOWANCE),
        ))
    }
}
