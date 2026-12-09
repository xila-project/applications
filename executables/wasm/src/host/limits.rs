//! Board limits for one WebAssembly launch.
//!
//! The board sets resource limits when it mounts the runner. The source limit
//! bounds the module file that the runner reads into RAM. The memory limit
//! bounds the linear memory block that the runner reserves for one guest.
//! The table limit bounds the number of elements in each guest table.
//! Each launch carries its own limits in [`LaunchOptions`](super::LaunchOptions).

use alloc::vec::Vec;
use core::fmt;

#[cfg(not(feature = "wamr_host"))]
use super::linear_memory::SOURCE_HEADROOM;
#[cfg(feature = "wamr_host")]
const SOURCE_HEADROOM: usize = 0;

/// Default maximum size of a module file, in bytes.
pub const DEFAULT_SOURCE_LIMIT: usize = 4 * 1024 * 1024;

/// Default maximum linear memory block of one guest, in bytes.
pub const DEFAULT_MEMORY_LIMIT: usize = 16 * 1024 * 1024;

/// Default maximum number of elements in each guest table.
pub const DEFAULT_TABLE_ELEMENT_LIMIT: usize = 65_536;

/// Why a launch exceeds a board limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    /// The module file is larger than the source limit.
    SourceSize { size: u64, maximum: usize },
    /// The module file grew while the runner read it.
    SourceGrew,
    /// The initial linear memory is larger than the memory limit.
    MemorySize { required: u128, maximum: usize },
    /// The allocator cannot provide the requested block.
    OutOfMemory { bytes: usize },
}

impl fmt::Display for Limit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SourceSize { size, maximum } => write!(
                formatter,
                "its size ({size} bytes) exceeds the board limit of {maximum} bytes for WebAssembly executables"
            ),
            Self::SourceGrew => formatter.write_str("it grew while it was read"),
            Self::MemorySize { required, maximum } => write!(
                formatter,
                "its initial linear memory ({required} bytes) exceeds the board limit of {maximum} bytes per guest"
            ),
            Self::OutOfMemory { bytes } => {
                write!(formatter, "the board cannot allocate {bytes} bytes for it")
            }
        }
    }
}

impl core::error::Error for Limit {}

/// Check the size of a module file against the source limit and convert it
/// to the pointer width of the board.
pub(super) fn check_source_size(size: u64, maximum: usize) -> Result<usize, Limit> {
    match usize::try_from(size) {
        Ok(length) if length <= maximum => Ok(length),
        _ => Err(Limit::SourceSize { size, maximum }),
    }
}

/// Reserve the buffer for a module file of `length` bytes without aborting
/// when the allocator cannot provide it. The headroom lets the memory
/// declaration move in place (see `linear_memory::compile`).
pub(super) fn allocate_source(length: usize) -> Result<Vec<u8>, Limit> {
    let bytes = length.saturating_add(SOURCE_HEADROOM);
    let mut buffer = Vec::new();
    buffer
        .try_reserve_exact(bytes)
        .map_err(|_| Limit::OutOfMemory { bytes })?;
    Ok(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_size_up_to_the_limit_is_accepted() {
        assert_eq!(check_source_size(0, 10), Ok(0));
        assert_eq!(check_source_size(10, 10), Ok(10));
        assert_eq!(
            check_source_size(11, 10),
            Err(Limit::SourceSize {
                size: 11,
                maximum: 10
            })
        );
    }

    #[test]
    fn impossible_allocation_is_reported_without_aborting() {
        assert!(matches!(
            allocate_source(usize::MAX),
            Err(Limit::OutOfMemory { .. })
        ));
    }
}
