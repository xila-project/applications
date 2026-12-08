use core::fmt::Display;

pub type Result<T> = core::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Wasm(wasmi::Error),
    Linker(wasmi::errors::LinkerError),
    Runtime(i32),
    Interrupted,
    FileSystem(xila::io_error::Kind),
    Task(xila::task::Error),
    InvalidPath,
    NotAWasmFile,
    /// The executable was refused before compilation.
    Integrity(super::integrity::IntegrityError),
    /// The executable exceeds a board limit.
    Limit(super::limits::Limit),
}

impl From<wasmi::Error> for Error {
    fn from(error: wasmi::Error) -> Self {
        Self::Wasm(error)
    }
}

impl From<wasmi::errors::LinkerError> for Error {
    fn from(error: wasmi::errors::LinkerError) -> Self {
        Self::Linker(error)
    }
}

impl From<xila::io_error::Kind> for Error {
    fn from(error: xila::io_error::Kind) -> Self {
        Self::FileSystem(error)
    }
}

impl From<xila::task::Error> for Error {
    fn from(error: xila::task::Error) -> Self {
        Self::Task(error)
    }
}

impl From<super::integrity::IntegrityError> for Error {
    fn from(error: super::integrity::IntegrityError) -> Self {
        Self::Integrity(error)
    }
}

impl From<super::limits::Limit> for Error {
    fn from(error: super::limits::Limit) -> Self {
        Self::Limit(error)
    }
}

impl Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("An error occurred")
    }
}

impl core::error::Error for Error {}
