use core::fmt::Display;

pub type Result<T> = core::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    #[cfg(feature = "engine_wasmi")]
    Wasm(wasmi::Error),
    #[cfg(all(feature = "engine_wamr", not(target_arch = "wasm32")))]
    Wamr(wamr_rust_sdk::interpreter::Error),
    #[cfg(all(feature = "engine_wamr", not(target_arch = "wasm32")))]
    UnsupportedModule(&'static str),
    #[cfg(all(feature = "engine_wamr", not(target_arch = "wasm32")))]
    InvalidModule(alloc::string::String),
    #[cfg(feature = "engine_wasmi")]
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

#[cfg(feature = "engine_wasmi")]
impl From<wasmi::Error> for Error {
    fn from(error: wasmi::Error) -> Self {
        Self::Wasm(error)
    }
}

#[cfg(feature = "engine_wasmi")]
impl From<wasmi::errors::LinkerError> for Error {
    fn from(error: wasmi::errors::LinkerError) -> Self {
        Self::Linker(error)
    }
}

#[cfg(all(feature = "engine_wamr", not(target_arch = "wasm32")))]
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
            #[cfg(all(feature = "engine_wamr", not(target_arch = "wasm32")))]
            Self::Wamr(error) => error.fmt(f),
            #[cfg(all(feature = "engine_wamr", not(target_arch = "wasm32")))]
            Self::UnsupportedModule(message) => write!(f, "unsupported module ({message})"),
            #[cfg(all(feature = "engine_wamr", not(target_arch = "wasm32")))]
            Self::InvalidModule(message) => write!(f, "invalid module ({message})"),
            #[cfg(all(feature = "engine_wamr", not(target_arch = "wasm32")))]
            Self::FileSystem(error) => error.fmt(f),
            #[cfg(all(feature = "engine_wamr", not(target_arch = "wasm32")))]
            Self::Task(error) => error.fmt(f),
            _ => f.write_str("An error occurred"),
        }
    }
}

impl core::error::Error for Error {}
