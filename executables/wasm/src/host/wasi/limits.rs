//! Fixed host work limits for WASI calls.
//!
//! These values keep transient work below the memory available on 256 KiB devices. They
//! are the transfer, path and random bounds designed in xila-project/core#1052, from the
//! interface review xila-project/core#1045. Board and application configuration can
//! replace them later.
//!
//! A vectored call processes at most `MAXIMUM_IOVECS` vectors and `MAXIMUM_IO_BYTES`
//! bytes and returns a short count for the rest, which WASI allows. A guest path longer
//! than `MAXIMUM_PATH_BYTES` is `ENAMETOOLONG` before any copy. `random_get` lets
//! the other tasks run after each `RANDOM_CHUNK_BYTES`.

pub const MAXIMUM_IOVECS: usize = 16;
pub const MAXIMUM_IO_BYTES: usize = 4096;
#[cfg(any(feature = "engine_wasmi", feature = "engine_wamr"))]
pub const MAXIMUM_PATH_BYTES: usize = 4096;
#[cfg(any(feature = "engine_wasmi", feature = "engine_wamr"))]
pub const RANDOM_CHUNK_BYTES: usize = 256;
