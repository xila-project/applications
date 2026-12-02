//! Fixed host work limits for WASI calls.
//!
//! These values keep transient work below the memory available on 256 KiB devices. They
//! are the transfer, path and random bounds designed in xila-project/core#1052, from the
//! interface review xila-project/core#1045. Board and application configuration can
//! replace them later.

pub const MAXIMUM_IOVECS: usize = 16;
pub const MAXIMUM_IO_BYTES: usize = 4096;
pub const MAXIMUM_PATH_BYTES: usize = 4096;
pub const RANDOM_CHUNK_BYTES: usize = 256;
