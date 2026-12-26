use core::{
    fmt::Display,
    num::{NonZeroU8, NonZeroUsize},
};
use xila::{graphics, task};

pub type Result<T> = core::result::Result<T, Error>;

#[derive(Debug, Clone)]
#[repr(u8)]
pub enum Error {
    Graphics(graphics::Error) = 1,
    FileSystem(xila::io_error::Kind),
    FailedToCreateObject,
    FailedToGetChild,
    FailedToSetEnvironmentVariable(task::Error),
    InvalidUtf8(core::str::Utf8Error),
    FailedToSetTaskUser(task::Error),
    FailedToGetCurrentTaskIdentifier(task::Error),
    FailedToReadDirectory(xila::io_error::Kind),
    FailedToOpenStandardFile(xila::io_error::Kind),
    NullCharacterInString(alloc::ffi::NulError),
    MissingArguments,
    /// A move across file systems copied the item, then could not remove the source.
    #[cfg(feature = "file-actions")]
    SourceRemains(xila::io_error::Kind),
    /// A failed copy could not be removed completely from the destination.
    #[cfg(feature = "file-actions")]
    CopyRemains(xila::io_error::Kind),
    /// The user stopped a copy or a move. The incomplete copy is removed.
    #[cfg(feature = "file-actions")]
    CopyCancelled,
    /// The user stopped a deletion. The entries that it removed stay removed.
    #[cfg(feature = "file-actions")]
    DeletionCancelled,
}

impl Error {
    pub fn get_discriminant(&self) -> NonZeroU8 {
        unsafe { *(self as *const Self as *const NonZeroU8) }
    }
}

impl From<Error> for NonZeroUsize {
    fn from(error: Error) -> Self {
        error.get_discriminant().into()
    }
}

impl From<graphics::Error> for Error {
    fn from(error: graphics::Error) -> Self {
        Error::Graphics(error)
    }
}

impl From<xila::io_error::Kind> for Error {
    fn from(error: xila::io_error::Kind) -> Self {
        Error::FileSystem(error)
    }
}

impl From<task::Error> for Error {
    fn from(error: task::Error) -> Self {
        Error::FailedToSetEnvironmentVariable(error)
    }
}

impl From<core::str::Utf8Error> for Error {
    fn from(error: core::str::Utf8Error) -> Self {
        Error::InvalidUtf8(error)
    }
}

impl From<alloc::ffi::NulError> for Error {
    fn from(error: alloc::ffi::NulError) -> Self {
        Error::NullCharacterInString(error)
    }
}

impl Display for Error {
    fn fmt(&self, formatter: &mut core::fmt::Formatter) -> core::fmt::Result {
        match self {
            Error::Graphics(error) => write!(formatter, "Graphics error: {error}"),
            Error::FileSystem(error) => write!(formatter, "File system error: {error}"),
            Error::FailedToCreateObject => write!(formatter, "Failed to create object"),
            Error::FailedToGetChild => write!(formatter, "Failed to get child"),
            Error::FailedToSetEnvironmentVariable(error) => {
                write!(formatter, "Failed to set environment variable: {error}")
            }
            Error::InvalidUtf8(error) => write!(formatter, "Invalid UTF-8: {error}"),
            Error::FailedToSetTaskUser(error) => {
                write!(formatter, "Failed to set task user: {error}")
            }
            Error::FailedToGetCurrentTaskIdentifier(error) => {
                write!(formatter, "Failed to get current task identifier: {error}")
            }
            Error::FailedToReadDirectory(error) => {
                write!(formatter, "Failed to read directory: {error}")
            }
            Error::FailedToOpenStandardFile(error) => {
                write!(formatter, "Failed to open standard file: {error}")
            }
            Error::NullCharacterInString(error) => {
                write!(formatter, "Null character in string: {error}")
            }
            Error::MissingArguments => write!(formatter, "Missing arguments"),
            #[cfg(feature = "file-actions")]
            Error::SourceRemains(error) => write!(
                formatter,
                "Copy complete, source partly not removed: {error}"
            ),
            #[cfg(feature = "file-actions")]
            Error::CopyRemains(error) => write!(formatter, "Partial copy not removed: {error}"),
            #[cfg(feature = "file-actions")]
            Error::CopyCancelled => write!(formatter, "Copy cancelled"),
            #[cfg(feature = "file-actions")]
            Error::DeletionCancelled => write!(formatter, "Deletion cancelled"),
        }
    }
}
