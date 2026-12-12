mod caller;
#[cfg(all(test, feature = "memory_32"))]
mod conformance;
mod context;
mod descriptor;
mod directory;
mod environment;
use super::wasi_error as error;
mod file;
use super::wasi_limits as limits;
mod offset;
pub(crate) mod path;
mod poll;
pub mod poll_memory;
#[cfg(test)]
mod poll_tests;
mod process;
mod random;
pub mod register;
mod rights;
mod scheduling;
mod socket;
mod time;
pub(crate) mod types;
use super::vector_snapshot;
#[cfg(feature = "engine_wasmi")]
pub(crate) mod wasmi_adapter;

pub use caller::Pending;
pub(crate) use caller::{Interrupt, Outcome, WasiCaller, complete};
pub use context::*;
pub use error::Error;

// Kept out of poll_memory.rs, which the translation test crate also compiles
// without the WASI error type.
impl From<poll_memory::PollError> for i32 {
    fn from(error: poll_memory::PollError) -> Self {
        use poll_memory::PollError;

        match error {
            PollError::Fault => Error::Fault,
            PollError::Invalid => Error::Inval,
            PollError::Io => Error::Io,
            PollError::NotSupported => Error::Notsup,
            PollError::Overflow => Error::Overflow,
        }
        .into()
    }
}
