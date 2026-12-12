mod caller;
#[cfg(all(test, feature = "memory_32"))]
mod conformance_backend;
#[cfg(all(test, feature = "engine_wasmi", feature = "memory_32"))]
mod conformance_wasmi {
    //! The WASI conformance tests on Wasmi.
    extern crate std;
    type Backend = super::conformance_backend::wasmi::Wasmi;
    include!("conformance.rs");
}
#[cfg(all(
    test,
    feature = "engine_wamr",
    not(target_arch = "wasm32"),
    feature = "memory_32"
))]
mod conformance_wamr {
    //! The WASI conformance tests on WAMR.
    extern crate std;
    type Backend = super::conformance_backend::wamr::Wamr;
    include!("conformance.rs");
}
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
#[cfg(feature = "engine_wasmi")]
pub mod register;
mod rights;
mod scheduling;
mod socket;
mod time;
pub(crate) mod types;
use super::vector_snapshot;
#[cfg(all(feature = "engine_wamr", not(target_arch = "wasm32")))]
pub(crate) mod wamr_adapter;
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
