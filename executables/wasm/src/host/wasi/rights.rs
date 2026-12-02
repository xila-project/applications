//! Effective base and inheriting rights for WASI Preview 1 descriptors.

use super::{Error, WasiContext};

/// `rights` bit positions of the Preview 1 `rights` bitset.
pub(crate) mod right {
    pub const FD_DATASYNC: u32 = 1 << 0;
    pub const FD_READ: u32 = 1 << 1;
    pub const FD_SEEK: u32 = 1 << 2;
    pub const FD_FDSTAT_SET_FLAGS: u32 = 1 << 3;
    pub const FD_SYNC: u32 = 1 << 4;
    pub const FD_TELL: u32 = 1 << 5;
    pub const FD_WRITE: u32 = 1 << 6;
    pub const FD_ADVISE: u32 = 1 << 7;
    pub const FD_ALLOCATE: u32 = 1 << 8;
    pub const PATH_CREATE_DIRECTORY: u32 = 1 << 9;
    pub const PATH_CREATE_FILE: u32 = 1 << 10;
    pub const PATH_LINK_SOURCE: u32 = 1 << 11;
    pub const PATH_LINK_TARGET: u32 = 1 << 12;
    pub const PATH_OPEN: u32 = 1 << 13;
    pub const FD_READDIR: u32 = 1 << 14;
    pub const PATH_READLINK: u32 = 1 << 15;
    pub const PATH_RENAME_SOURCE: u32 = 1 << 16;
    pub const PATH_RENAME_TARGET: u32 = 1 << 17;
    pub const PATH_FILESTAT_GET: u32 = 1 << 18;
    pub const PATH_FILESTAT_SET_SIZE: u32 = 1 << 19;
    pub const PATH_FILESTAT_SET_TIMES: u32 = 1 << 20;
    pub const FD_FILESTAT_GET: u32 = 1 << 21;
    pub const FD_FILESTAT_SET_SIZE: u32 = 1 << 22;
    pub const FD_FILESTAT_SET_TIMES: u32 = 1 << 23;
    pub const PATH_SYMLINK: u32 = 1 << 24;
    pub const PATH_REMOVE_DIRECTORY: u32 = 1 << 25;
    pub const PATH_UNLINK_FILE: u32 = 1 << 26;
    pub const POLL_FD_READWRITE: u32 = 1 << 27;
    pub const SOCK_SHUTDOWN: u32 = 1 << 28;
}

/// Represent the original full 64-bit launch grant in a 32-bit field.
pub(crate) const ALL: u32 = u32::MAX;

/// Mask of the 29 bits defined by the Preview 1 snapshot.
pub(crate) const DEFINED: u32 =
    (right::POLL_FD_READWRITE - 1) | right::POLL_FD_READWRITE | right::SOCK_SHUTDOWN;

/// Base rights for the path, enumeration, metadata, and flush operations on directories.
pub(crate) const DIRECTORY_BASE: u32 = right::FD_DATASYNC
    | right::FD_SYNC
    | right::PATH_CREATE_DIRECTORY
    | right::PATH_CREATE_FILE
    | right::PATH_LINK_SOURCE
    | right::PATH_LINK_TARGET
    | right::PATH_OPEN
    | right::FD_READDIR
    | right::PATH_READLINK
    | right::PATH_RENAME_SOURCE
    | right::PATH_RENAME_TARGET
    | right::PATH_FILESTAT_GET
    | right::PATH_FILESTAT_SET_SIZE
    | right::PATH_FILESTAT_SET_TIMES
    | right::FD_FILESTAT_GET
    | right::FD_FILESTAT_SET_TIMES
    | right::PATH_SYMLINK
    | right::PATH_REMOVE_DIRECTORY
    | right::PATH_UNLINK_FILE;

pub(crate) fn from_wasi(mask: i64) -> u32 {
    mask as u32 & DEFINED
}

pub(crate) fn to_wasi(mask: u32) -> u64 {
    if mask == ALL {
        u64::MAX
    } else {
        u64::from(mask)
    }
}

pub(crate) fn reduce(held: u32, requested: i64) -> Result<u32, Error> {
    if requested as u64 & !to_wasi(held) != 0 {
        return Err(Error::Notcapable);
    }
    // A guest can repeat the original full mask without changing the grant.
    Ok(if requested == -1 {
        ALL
    } else {
        from_wasi(requested)
    })
}

impl WasiContext {
    /// Return the effective masks if the descriptor holds all needed base rights.
    /// Return `EBADF` if it is closed or `ENOTCAPABLE` if a right is missing.
    pub(crate) fn require_rights(&self, fd: i32, needed: u32) -> Result<(u32, u32), Error> {
        let descriptor = self.files.get(&(fd as u32)).ok_or(Error::Badf)?;
        if descriptor.rights.0 & needed != needed {
            return Err(Error::Notcapable);
        }
        Ok(descriptor.rights)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context() -> WasiContext {
        WasiContext {
            files: Default::default(),
            next_fd: 3,
            arguments: Default::default(),
            environment: Default::default(),
            task: xila::task::TaskIdentifier::from(0usize),
            prestats: Default::default(),
            exit_code: None,
        }
    }

    #[test]
    fn right_bits_match_the_preview_one_bitset() {
        assert_eq!(right::FD_DATASYNC, 1);
        assert_eq!(right::PATH_UNLINK_FILE, 1 << 26);
        assert_eq!(right::POLL_FD_READWRITE, 1 << 27);
        assert_eq!(right::SOCK_SHUTDOWN, 1 << 28);
        assert_eq!(DEFINED, (1 << 29) - 1);
        assert_eq!(right::PATH_REMOVE_DIRECTORY, 1 << 25);
        assert_eq!(right::FD_FILESTAT_SET_TIMES, 1 << 23);
    }

    #[test]
    fn unknown_descriptors_are_not_open_even_without_a_reduction() {
        let wasi = context();
        assert_eq!(wasi.require_rights(5, right::FD_READ), Err(Error::Badf));
        assert_eq!(wasi.require_rights(-1, right::FD_READ), Err(Error::Badf));
    }
}
