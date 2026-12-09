use core::fmt::Display;

pub type Result<T> = core::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    #[cfg(not(feature = "wamr_host"))]
    Wasm(wasmi::Error),
    #[cfg(feature = "wamr_host")]
    Wamr(wamr_rust_sdk::interpreter::Error),
    #[cfg(feature = "wamr_host")]
    UnsupportedModule(&'static str),
    #[cfg(feature = "wamr_host")]
    InvalidModule(alloc::string::String),
    #[cfg(not(feature = "wamr_host"))]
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

#[cfg(not(feature = "wamr_host"))]
impl From<wasmi::Error> for Error {
    fn from(error: wasmi::Error) -> Self {
        Self::Wasm(error)
    }
}

#[cfg(not(feature = "wamr_host"))]
impl From<wasmi::errors::LinkerError> for Error {
    fn from(error: wasmi::errors::LinkerError) -> Self {
        Self::Linker(error)
    }
}

#[cfg(feature = "wamr_host")]
impl From<wamr_rust_sdk::interpreter::Error> for Error {
    fn from(error: wamr_rust_sdk::interpreter::Error) -> Self {
        Self::Wamr(error)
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
        match self {
            #[cfg(feature = "wamr_host")]
            Self::Wamr(error) => error.fmt(f),
            #[cfg(feature = "wamr_host")]
            Self::UnsupportedModule(message) => write!(f, "unsupported module ({message})"),
            #[cfg(feature = "wamr_host")]
            Self::InvalidModule(message) => write!(f, "invalid module ({message})"),
            #[cfg(feature = "wamr_host")]
            Self::FileSystem(error) => error.fmt(f),
            #[cfg(feature = "wamr_host")]
            Self::Task(error) => error.fmt(f),
            _ => f.write_str("An error occurred"),
        }
    }
}

impl core::error::Error for Error {}
