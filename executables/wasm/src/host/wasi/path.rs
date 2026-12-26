use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::{future::Future, pin::Pin};
use xila::{
    file_system::{
        AccessFlags, CreateFlags, Flags, Kind, Path, PathOwned, StateFlags, Statistics, Time,
    },
    virtual_file_system::{RemovalMode, VirtualFileSystem},
};

use crate::{
    define_wasi_module,
    host::{
        translation::{GuestMemory, GuestPointer, GuestSlice, WasmUsize},
        wasi::{
            Error, Interrupt, Pending, WasiCaller, WasiContext,
            context::{Descriptor, DirectoryVariant, FileSystemItem, FileVariant},
            descriptor::fdflags,
            error::{kind_error, wrap_function},
            limits::MAXIMUM_PATH_BYTES,
            rights::{self, right},
            time::{realtime_nanoseconds, requested_times},
            types::Filestat,
        },
    },
};

/// Encode a Core entry kind as a Preview 1 file type. A pipe has no
/// corresponding type. Core does not distinguish socket types here.
pub(crate) fn kind_to_filetype(kind: &Kind) -> u8 {
    match kind {
        Kind::BlockDevice => 1,
        Kind::CharacterDevice => 2,
        Kind::Directory => 3,
        Kind::File => 4,
        Kind::SymbolicLink => 7,
        Kind::Pipe | Kind::Socket => 0,
    }
}

/// Build the WASI `filestat` of Core statistics, with the descriptor file type
/// `filetype` (`fd_filestat_get` reports the descriptor kind, for example a
/// standard stream as a character device, while `path_filestat_get` derives it
/// from the statistics kind).
///
/// `ctim` is the last file status change time, which Core reports in
/// `Statistics::status`, not the creation time. `dev` stays 0: the Core
/// `Statistics` carries no device or mount identifier yet (gap G14 in the
/// review on xila-project/core#835), so `(dev, ino)` does not identify a file
/// across mounts until a Core change adds the identifier.
pub(crate) fn make_filestat(stats: &xila::file_system::Statistics, filetype: u8) -> Filestat {
    Filestat {
        dev: 0,
        ino: stats.inode,
        filetype,
        nlink: stats.links,
        size: stats.size,
        atime: stats.access.as_u64().saturating_mul(1_000_000_000),
        mtime: stats.modification.as_u64().saturating_mul(1_000_000_000),
        ctime: stats.status.as_u64().saturating_mul(1_000_000_000),
    }
}

/// Check the guest path length before confinement or copying.
fn check_path_length(length: WasmUsize) -> Result<usize, Error> {
    let length = usize::try_from(length).map_err(|_| Error::Nametoolong)?;
    if length > MAXIMUM_PATH_BYTES {
        return Err(Error::Nametoolong);
    }
    Ok(length)
}

// Not inlined: the fallible reservation below is shared by every caller, and
// inlining it into each path operation would cost flash on every call site.
#[inline(never)]
fn copy_guest_path(
    caller: &mut impl WasiCaller,
    ptr: WasmUsize,
    length: usize,
) -> Result<Vec<u8>, Error> {
    let guest = caller.memory()?;
    let bytes = guest
        .bytes(GuestSlice::new(ptr, length as WasmUsize))
        .ok_or(Error::Fault)?;
    // Reserve the copy fallibly: a failed reservation is ENOMEM, not a panic.
    let mut path = Vec::new();
    path.try_reserve_exact(length).map_err(|_| Error::Nomem)?;
    path.extend_from_slice(bytes);
    Ok(path)
}

/// Check that both guest paths of a two-path call fit the length limit, before
/// either path is copied.
fn check_path_lengths(first: WasmUsize, second: WasmUsize) -> Result<(usize, usize), Error> {
    Ok((check_path_length(first)?, check_path_length(second)?))
}

fn base_path(
    caller: &mut impl WasiCaller,
    fd: i32,
) -> Result<(xila::task::TaskIdentifier, PathOwned, PathOwned), Error> {
    let wasi = caller.wasi();
    let item = wasi.files.get(&(fd as u32)).ok_or(Error::Badf)?;
    let FileSystemItem::Directory(dir) = &item.item else {
        return Err(Error::Notdir);
    };
    Ok((
        wasi.task,
        dir.path.clone(),
        dir.confinement_root.as_ref().unwrap_or(&dir.path).clone(),
    ))
}

fn resolve_guest_path(directory: &PathOwned, path: &str) -> Result<PathOwned, Error> {
    if path.split('/').any(|component| component == "..") {
        return Err(Error::Notcapable);
    }
    let relative = path.strip_prefix('/').unwrap_or(path);
    directory
        .clone()
        .join(Path::from_str(relative))
        .ok_or(Error::Inval)
}

fn guest_relative<'a>(directory: &Path, path: &'a Path) -> Result<&'a Path, Error> {
    let relative = path
        .strip_prefix_absolute(directory)
        .ok_or(Error::Notcapable)?;
    Ok(Path::new(relative.as_str().trim_start_matches('/')))
}

/// A single in-flight path operation. Its future owns all data needed to wait.
pub struct PendingPathCall(pub(crate) Pin<Box<dyn Future<Output = Result<Completion, Error>>>>);

/// Completes a call with the WASI state and the current guest memory. A box
/// keeps the captured state, such as an open file, out of [`Completion`], so
/// the completion of the other path calls stays small.
pub(crate) type Finish = Box<dyn FnOnce(&mut WasiContext, &mut [u8]) -> Result<(), Error>>;

/// The result of a path operation. It holds guest offsets: the completion
/// borrows the guest memory again, with its size at that time.
pub(crate) enum Completion {
    Unit,
    Statistics {
        pointer: GuestPointer<Filestat>,
        statistics: xila::file_system::Statistics,
    },
    Readlink {
        buffer: GuestSlice<u8>,
        used: GuestPointer<WasmUsize>,
        target: Vec<u8>,
    },
    Open {
        pointer: GuestPointer<i32>,
        descriptor: Descriptor,
    },
    /// `random_get`, or a device operation that waited: the function writes
    /// the outputs.
    Finish(Finish),
}

/// Writes the outputs of a completed path operation and returns its errno.
pub(crate) fn complete(caller: &mut impl WasiCaller, result: Result<Completion, Error>) -> i32 {
    let status = (|| match result? {
        Completion::Unit => Ok(()),
        Completion::Statistics {
            pointer,
            statistics,
        } => {
            let filestat = make_filestat(&statistics, kind_to_filetype(&statistics.kind));
            caller
                .memory()?
                .write(pointer, filestat)
                .ok_or(Error::Fault)
        }
        Completion::Readlink {
            buffer,
            used,
            target,
        } => {
            let mut guest = caller.memory()?;
            guest.validate_pointer(used).ok_or(Error::Fault)?;
            let output = guest.bytes_mut(buffer).ok_or(Error::Fault)?;
            let copied = target.len().min(output.len());
            output[..copied].copy_from_slice(&target[..copied]);
            guest.write(used, copied as WasmUsize).ok_or(Error::Fault)
        }
        Completion::Open {
            pointer,
            descriptor,
        } => {
            let (wasi, bytes) = caller.split()?;
            let mut guest = GuestMemory::new(bytes);
            guest.validate_pointer(pointer).ok_or(Error::Fault)?;
            let descriptor = wasi.insert_descriptor(descriptor).ok_or(Error::Mfile)?;
            guest
                .write(
                    pointer,
                    i32::try_from(descriptor).map_err(|_| Error::Overflow)?,
                )
                .ok_or(Error::Fault)
        }
        Completion::Finish(finish) => {
            let (wasi, bytes) = caller.split()?;
            finish(wasi, bytes)
        }
    })();
    status.map_or_else(i32::from, |_| 0)
}

enum PathOperation {
    Remove {
        target: Confined,
        directory: bool,
    },
    Rename {
        source: Confined,
        destination: Confined,
    },
    Link {
        source: Confined,
        destination: Confined,
        follow: bool,
    },
    SetTimes {
        target: Confined,
        follow: bool,
        access: Option<Time>,
        modification: Option<Time>,
    },
    CreateDirectory(Confined),
    Symlink {
        link: Confined,
        target: String,
    },
    Readlink {
        target: Confined,
        buffer: GuestSlice<u8>,
        used: GuestPointer<WasmUsize>,
    },
    Open {
        target: Confined,
        directory: bool,
        follow: bool,
        flags: Flags,
        rights: (u32, u32),
        pointer: GuestPointer<i32>,
    },
    Statistics {
        target: Confined,
        follow: bool,
        pointer: GuestPointer<Filestat>,
    },
}

impl PathOperation {
    // Select the operation before boxing it. The guest holds one future sized
    // for the active operation.
    fn start(self, vfs: &'static VirtualFileSystem) -> PendingPathCall {
        let operation: Pin<Box<dyn Future<Output = Result<Completion, Error>>>> = match self {
            Self::Remove { target, directory } => Box::pin(remove(vfs, target, directory)),
            Self::Rename {
                source,
                destination,
            } => Box::pin(rename(vfs, source, destination)),
            Self::Link {
                source,
                destination,
                follow,
            } => Box::pin(link(vfs, source, destination, follow)),
            Self::SetTimes {
                target,
                follow,
                access,
                modification,
            } => Box::pin(set_times(vfs, target, follow, access, modification)),
            Self::CreateDirectory(target) => Box::pin(create_directory(vfs, target)),
            Self::Symlink { link, target } => Box::pin(symlink(vfs, link, target)),
            Self::Readlink {
                target,
                buffer,
                used,
            } => Box::pin(readlink(vfs, target, buffer, used)),
            Self::Open {
                target,
                directory,
                follow,
                flags,
                rights,
                pointer,
            } => Box::pin(open(vfs, target, directory, follow, flags, rights, pointer)),
            Self::Statistics {
                target,
                follow,
                pointer,
            } => Box::pin(statistics(vfs, target, follow, pointer)),
        };
        PendingPathCall(operation)
    }
}

#[inline(never)]
fn unit_completion(result: Result<(), xila::io_error::Kind>) -> Result<Completion, Error> {
    result.map(|()| Completion::Unit).map_err(kind_error)
}

#[inline(never)]
async fn get_statistics(
    vfs: &VirtualFileSystem,
    target: &Confined,
    relative: &Path,
    follow: bool,
) -> Result<Statistics, Error> {
    vfs.get_statistics_beneath(target.task, &relative, follow, &target.root)
        .await
        .map_err(kind_error)
}

// The kind check and the removal run under one namespace lock, so a rename
// between them cannot make `path_unlink_file` remove a directory or
// `path_remove_directory` remove a file (xila-project/applications#340).
#[inline(never)]
async fn remove(
    vfs: &VirtualFileSystem,
    target: Confined,
    directory: bool,
) -> Result<Completion, Error> {
    let mode = if directory {
        RemovalMode::Directory
    } else {
        RemovalMode::NonDirectory
    };
    unit_completion(
        vfs.remove_beneath_with_mode(target.task, target.relative()?, &target.root, mode)
            .await,
    )
}

/// Reads the target of a link, without following it.
#[inline(never)]
async fn read_link(vfs: &VirtualFileSystem, link: &Confined) -> Result<Vec<u8>, Error> {
    // A failed reservation is ENOMEM, not a panic.
    let mut target = Vec::new();
    target
        .try_reserve_exact(MAXIMUM_PATH_BYTES)
        .map_err(|_| Error::Nomem)?;
    target.resize(MAXIMUM_PATH_BYTES, 0);
    let length = vfs
        .read_symlink_beneath(link.task, link.relative()?, &mut target, &link.root)
        .await
        .map_err(kind_error)?;
    target.truncate(length);
    Ok(target)
}

/// Refuses to give another name to a link that a guest cannot make. Another
/// program can have made it.
#[inline(never)]
async fn check_moved_entry(vfs: &VirtualFileSystem, source: &Confined) -> Result<(), Error> {
    use xila::io_error::Kind;
    // Most entries are not links. An empty buffer tells this without an
    // allocation, because it is too short for the target of a link.
    match vfs
        .read_symlink_beneath(source.task, source.relative()?, &mut [], &source.root)
        .await
    {
        Ok(_) | Err(Kind::InvalidArgument) => Ok(()),
        Err(Kind::NameTooLong) => check_link_target(&read_link(vfs, source).await?),
        // The entry can be a link that leaves the directory.
        Err(error) => Err(kind_error(error)),
    }
}

#[inline(never)]
async fn rename(
    vfs: &VirtualFileSystem,
    source: Confined,
    destination: Confined,
) -> Result<Completion, Error> {
    check_moved_entry(vfs, &source).await?;
    unit_completion(
        vfs.rename_beneath(
            source.task,
            &source.relative()?,
            &destination.relative()?,
            &source.root,
            &destination.root,
        )
        .await,
    )
}

#[inline(never)]
async fn link(
    vfs: &VirtualFileSystem,
    source: Confined,
    destination: Confined,
    follow: bool,
) -> Result<Completion, Error> {
    if !follow {
        check_moved_entry(vfs, &source).await?;
    }
    let result = vfs
        .link_beneath(
            source.task,
            &source.relative()?,
            follow,
            &destination.relative()?,
            &source.root,
            &destination.root,
        )
        .await;
    match result {
        Err(xila::io_error::Kind::IsADirectory) => Err(Error::Perm),
        result => unit_completion(result),
    }
}

#[inline(never)]
async fn set_times(
    vfs: &VirtualFileSystem,
    target: Confined,
    follow: bool,
    access: Option<Time>,
    modification: Option<Time>,
) -> Result<Completion, Error> {
    if access.is_none() && modification.is_none() {
        // A request with no changes must still name an existing entry.
        get_statistics(vfs, &target, target.relative()?, follow).await?;
        Ok(Completion::Unit)
    } else {
        unit_completion(
            vfs.set_times_beneath(
                target.task,
                &target.relative()?,
                follow,
                &target.root,
                access,
                modification,
            )
            .await,
        )
    }
}

#[inline(never)]
async fn create_directory(vfs: &VirtualFileSystem, target: Confined) -> Result<Completion, Error> {
    unit_completion(
        vfs.create_directory_beneath(target.task, &target.relative()?, &target.root)
            .await,
    )
}

#[inline(never)]
async fn symlink(
    vfs: &VirtualFileSystem,
    link: Confined,
    target: String,
) -> Result<Completion, Error> {
    unit_completion(
        vfs.create_symlink_beneath(
            link.task,
            Path::from_str(&target),
            link.relative()?,
            &link.root,
        )
        .await,
    )
}

#[inline(never)]
async fn readlink(
    vfs: &VirtualFileSystem,
    target: Confined,
    buffer: GuestSlice<u8>,
    used: GuestPointer<WasmUsize>,
) -> Result<Completion, Error> {
    Ok(Completion::Readlink {
        buffer,
        used,
        target: read_link(vfs, &target).await?,
    })
}

#[inline(never)]
async fn open(
    vfs: &'static VirtualFileSystem,
    target: Confined,
    directory: bool,
    follow: bool,
    flags: Flags,
    rights: (u32, u32),
    pointer: GuestPointer<i32>,
) -> Result<Completion, Error> {
    let relative = target.relative()?;
    // Look up the final component under the namespace lock.
    let item = if directory {
        let directory = vfs
            .open_directory_beneath_with_lookup(target.task, &relative, &target.root, follow)
            .await
            .map_err(kind_error)?;
        FileSystemItem::Directory(DirectoryVariant {
            confinement_root: Some(target.root),
            directory: directory.into_synchronous_directory(),
            path: target.path,
            cursor_cookie: 0,
            partial_entry: None,
        })
    } else {
        let file = vfs
            .open_beneath_with_lookup(&relative, flags, target.task, &target.root, follow)
            .await
            .map_err(kind_error)?;
        FileSystemItem::File(FileVariant {
            file: file.into_synchronous_file(),
        })
    };
    Ok(Completion::Open {
        pointer,
        descriptor: Descriptor { item, rights },
    })
}

#[inline(never)]
async fn statistics(
    vfs: &VirtualFileSystem,
    target: Confined,
    follow: bool,
    pointer: GuestPointer<Filestat>,
) -> Result<Completion, Error> {
    let statistics = get_statistics(vfs, &target, target.relative()?, follow).await?;
    Ok(Completion::Statistics {
        pointer,
        statistics,
    })
}

/// Starts `operation` and gives it to the engine, which suspends the guest
/// until it completes.
fn suspend_path(caller: &mut impl WasiCaller, operation: PathOperation) -> Result<(), Interrupt> {
    let vfs = caller.context().virtual_file_system;
    Err(caller.suspend(Pending::Path(operation.start(vfs))))
}

/// Refuses the target of a link that can leave the directory of the link.
///
/// Core confines the guest itself. This check protects the other programs, which
/// follow a link with their own access. A target with `..` can stay inside at
/// first and leave after a rename of the link or of a directory above it.
fn check_link_target(target: &[u8]) -> Result<(), Error> {
    let leaves = target.first() == Some(&b'/')
        || target
            .split(|byte| *byte == b'/')
            .any(|component| component == b"..");
    if leaves {
        Err(Error::Notcapable)
    } else {
        Ok(())
    }
}

/// A guest path confined beneath the preopen of its base directory.
struct Confined {
    task: xila::task::TaskIdentifier,
    /// The preopen the path may never leave.
    root: PathOwned,
    /// The path joined to its base directory.
    path: PathOwned,
    /// The guest path only names its base directory (`.`, `./`, `/`).
    names_base: bool,
}

impl Confined {
    /// The path relative to the preopen, for the `*_beneath` operations.
    fn relative(&self) -> Result<&Path, Error> {
        guest_relative(&self.root, &self.path)
    }
}

/// Copy a checked guest path and confine it beneath the base directory.
/// An empty path names nothing (`ENOENT`); `..` is `ENOTCAPABLE` whether or not
/// it would stay inside.
fn confine(
    caller: &mut impl WasiCaller,
    fd: i32,
    ptr: WasmUsize,
    length: usize,
) -> Result<Confined, Error> {
    let bytes = copy_guest_path(caller, ptr, length)?;
    let text = core::str::from_utf8(&bytes).map_err(|_| Error::Ilseq)?;
    if text.is_empty() {
        return Err(Error::Noent);
    }
    let (task, directory, root) = base_path(caller, fd)?;
    Ok(Confined {
        task,
        path: resolve_guest_path(&directory, text)?,
        root,
        names_base: text.split('/').all(|part| part.is_empty() || part == "."),
    })
}

/// Prepare a path for calls that allow an empty path to name the base.
#[inline(never)]
fn resolve_path(
    caller: &mut impl WasiCaller,
    fd: i32,
    pointer: WasmUsize,
    length: usize,
) -> Result<Confined, Error> {
    let bytes = copy_guest_path(caller, pointer, length)?;
    let (task, directory, root) = base_path(caller, fd)?;
    let text = core::str::from_utf8(&bytes).map_err(|_| Error::Ilseq)?;
    let path = resolve_guest_path(&directory, text)?;
    Ok(Confined {
        task,
        root,
        path,
        names_base: false,
    })
}

/// Set a directory descriptor's timestamps beneath its original preopen.
pub(super) fn set_directory_times(
    caller: &mut impl WasiCaller,
    fd: i32,
    access: Option<Time>,
    modification: Option<Time>,
) -> super::error::CombinedResult<()> {
    let (task, path, root) = base_path(caller, fd)?;
    let target = Confined {
        task,
        path,
        root,
        names_base: true,
    };
    suspend_path(
        caller,
        PathOperation::SetTimes {
            target,
            follow: true,
            access,
            modification,
        },
    )?;
    Ok(())
}

/// `oflags` bits of `path_open`.
mod oflags {
    pub const CREATE: u32 = 1 << 0;
    pub const DIRECTORY: u32 = 1 << 1;
    pub const EXCLUSIVE: u32 = 1 << 2;
    pub const TRUNCATE: u32 = 1 << 3;
    pub const ALL: u32 = CREATE | DIRECTORY | EXCLUSIVE | TRUNCATE;
}

/// The decoded `oflags` and `fdflags` of a `path_open` call.
#[derive(Debug, PartialEq, Eq)]
struct OpenRequest {
    directory: bool,
    create: CreateFlags,
    state: StateFlags,
}

impl OpenRequest {
    /// Decode the flags before the open can change the file system.
    fn decode(open: i32, descriptor: i32) -> Result<Self, Error> {
        let open = open as u32;
        if open & !oflags::ALL != 0 {
            return Err(Error::Inval);
        }
        let directory = open & oflags::DIRECTORY != 0;
        if directory && open != oflags::DIRECTORY {
            return Err(Error::Inval);
        }
        if open & (oflags::CREATE | oflags::EXCLUSIVE) == oflags::EXCLUSIVE {
            return Err(Error::Inval);
        }
        let mut state = fdflags::decode(descriptor)?;
        if directory {
            // wasi-libc `opendir`, and so `std::fs::read_dir`, opens the
            // directory with `NONBLOCK`. A directory read never waits, so the
            // flag has no effect and is dropped. `APPEND` has no meaning for a
            // directory.
            if state.contains(StateFlags::Append) {
                return Err(Error::Notsup);
            }
            state = StateFlags::empty();
        }
        let mut create = CreateFlags::empty();
        if open & oflags::CREATE != 0 {
            create |= CreateFlags::Create;
            if open & oflags::EXCLUSIVE != 0 {
                create |= CreateFlags::Exclusive;
            }
        }
        if open & oflags::TRUNCATE != 0 {
            create |= CreateFlags::Truncate;
        }
        Ok(Self {
            directory,
            create,
            state,
        })
    }
}

/// `lookupflags`: the only defined bit is `SYMLINK_FOLLOW`.
fn follow_symlinks(lookup: i32) -> Result<bool, Error> {
    match lookup {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(Error::Inval),
    }
}

define_wasi_module! {
    module: "wasi_snapshot_preview1";

    fn path_remove_directory(caller, fd: i32, path_ptr: WasmUsize, path_len: WasmUsize) -> i32 {
        wrap_function!({
            caller.wasi().require_rights(fd, right::PATH_REMOVE_DIRECTORY)?;
            let path_len = check_path_length(path_len)?;
            let target = confine(caller, fd, path_ptr, path_len)?;
            // `rmdir(".")` is invalid, and the preopen itself is never removable.
            if target.names_base {
                return Err(Error::Inval.into());
            }
            suspend_path(caller, PathOperation::Remove { target, directory: true })?;
            Ok(())
        })
    }

    fn path_rename(caller, fd: i32, path_ptr: WasmUsize, path_len: WasmUsize, new_fd: i32, new_path_ptr: WasmUsize, new_path_len: WasmUsize) -> i32 {
        wrap_function!({
            let (path_len, new_path_len) = check_path_lengths(path_len, new_path_len)?;
            caller.wasi().require_rights(fd, right::PATH_RENAME_SOURCE)?;
            let source = confine(caller, fd, path_ptr, path_len)?;
            caller.wasi().require_rights(new_fd, right::PATH_RENAME_TARGET)?;
            let destination = confine(caller, new_fd, new_path_ptr, new_path_len)?;
            // A base directory is in use by its descriptor: it cannot be moved or replaced.
            if source.names_base || destination.names_base {
                return Err(Error::Busy.into());
            }
            suspend_path(caller, PathOperation::Rename { source, destination })?;
            Ok(())
        })
    }

    // LittleFS and the memory file system have no hard links. There, after the
    // paths are confined and checked, a valid request is ENOTSUP rather than a
    // copy that would silently diverge. The host file system of the native
    // runner has them. Without SYMLINK_FOLLOW it links the link itself, so this
    // is a move of the link, with the same check as a rename.
    fn path_link(caller, fd: i32, lookup: i32, path_ptr: WasmUsize, path_len: WasmUsize, new_fd: i32, new_path_ptr: WasmUsize, new_path_len: WasmUsize) -> i32 {
        wrap_function!({
            let (path_len, new_path_len) = check_path_lengths(path_len, new_path_len)?;
            let follow = follow_symlinks(lookup)?;
            caller.wasi().require_rights(fd, right::PATH_LINK_SOURCE)?;
            let source = confine(caller, fd, path_ptr, path_len)?;
            caller.wasi().require_rights(new_fd, right::PATH_LINK_TARGET)?;
            let destination = confine(caller, new_fd, new_path_ptr, new_path_len)?;
            suspend_path(caller, PathOperation::Link { source, destination, follow })?;
            Ok(())
        })
    }

    fn path_filestat_set_times(caller, fd: i32, lookup: i32, path_ptr: WasmUsize, path_len: WasmUsize, atim: i64, mtim: i64, flags: i32) -> i32 {
        wrap_function!({
            let follow = follow_symlinks(lookup)?;
            let context = caller.context();
            let (access, modification) = requested_times(atim as u64, mtim as u64, flags, || realtime_nanoseconds(context))?;
            caller.wasi().require_rights(fd, right::PATH_FILESTAT_SET_TIMES)?;
            let path_len = check_path_length(path_len)?;
            let target = confine(caller, fd, path_ptr, path_len)?;
            suspend_path(caller, PathOperation::SetTimes { target, follow, access, modification })?;
            Ok(())
        })
    }

    fn path_create_directory(caller, fd: i32, path_ptr: WasmUsize, path_len: WasmUsize) -> i32 {
        wrap_function!({
            caller.wasi().require_rights(fd, right::PATH_CREATE_DIRECTORY)?;
            let path_len = check_path_length(path_len)?;
            let target = resolve_path(caller, fd, path_ptr, path_len)?;
            suspend_path(caller, PathOperation::CreateDirectory(target))?;
            Ok(())
        })
    }

    fn path_symlink(caller, old_path_ptr: WasmUsize, old_path_len: WasmUsize, fd: i32, new_path_ptr: WasmUsize, new_path_len: WasmUsize) -> i32 {
        wrap_function!({
            caller.wasi().require_rights(fd, right::PATH_SYMLINK)?;
            let (old_path_len, new_path_len) = check_path_lengths(old_path_len, new_path_len)?;
            let target = copy_guest_path(caller, old_path_ptr, old_path_len)?;
            let link = copy_guest_path(caller, new_path_ptr, new_path_len)?;
            let (task_id, directory, root) = base_path(caller, fd)?;
            let target = core::str::from_utf8(&target).map_err(|_| Error::Ilseq)?;
            let link = core::str::from_utf8(&link).map_err(|_| Error::Ilseq)?;
            let link = resolve_guest_path(&directory, link)?;
            check_link_target(target.as_bytes())?;
            let target = String::from(target);
            suspend_path(caller, PathOperation::Symlink { link: Confined { task: task_id, root, path: link, names_base: false }, target })?;
            Ok(())
        })
    }

    fn path_readlink(caller, fd: i32, path_ptr: WasmUsize, path_len: WasmUsize, buf_ptr: WasmUsize, buf_len: WasmUsize, used_ptr: WasmUsize) -> i32 {
        wrap_function!({
            caller.wasi().require_rights(fd, right::PATH_READLINK)?;
            let path_len = check_path_length(path_len)?;
            let target = resolve_path(caller, fd, path_ptr, path_len)?;
            let output = GuestSlice::new(buf_ptr, buf_len);
            let used = GuestPointer::<WasmUsize>::new(used_ptr);
            let guest = caller.memory()?;
            guest.validate_pointer(used).ok_or(Error::Fault)?;
            guest.validate_slice(output).ok_or(Error::Fault)?;
            suspend_path(caller, PathOperation::Readlink { target, buffer: output, used })?;
            Ok(())
        })
    }

    fn path_unlink_file(caller, fd: i32, path_ptr: WasmUsize, path_len: WasmUsize) -> i32 {
        wrap_function!({
            caller.wasi().require_rights(fd, right::PATH_UNLINK_FILE)?;
            let path_len = check_path_length(path_len)?;
            let target = resolve_path(caller, fd, path_ptr, path_len)?;
            suspend_path(caller, PathOperation::Remove { target, directory: false })?;
            Ok(())
        })
    }

    fn path_open(caller, fd: i32, dirflags: i32, path_ptr: WasmUsize, path_len: WasmUsize, oflags: i32, rights_base: i64, rights_inheriting: i64, fdflags: i32, opened_fd_ptr: WasmUsize) -> i32 {
        wrap_function!({
            let request = OpenRequest::decode(oflags, fdflags)?;
            let mut needed = right::PATH_OPEN;
            if request.create.contains(CreateFlags::Create) {
                needed |= right::PATH_CREATE_FILE;
            }
            if request.create.contains(CreateFlags::Truncate) {
                needed |= right::PATH_FILESTAT_SET_SIZE;
            }
            let (_, inheriting) = caller.wasi().require_rights(fd, needed)?;
            let rights_base = rights::from_wasi(rights_base);
            let rights_inheriting = rights::from_wasi(rights_inheriting);
            if (rights_base | rights_inheriting) & !inheriting != 0 {
                return Err(Error::Notcapable.into());
            }
            let rights_base = if request.directory { rights_base & rights::DIRECTORY_BASE } else { rights_base };
            let follow = follow_symlinks(dirflags)?;
            // The descriptor number is checked before the path is opened, so a
            // full table never creates or truncates a file (xila-project/applications#338).
            caller.wasi().available_descriptor().ok_or(Error::Mfile)?;
            let path_len = check_path_length(path_len)?;
            let target = resolve_path(caller, fd, path_ptr, path_len)?;
            let opened_fd_out = GuestPointer::<i32>::new(opened_fd_ptr);
            caller.memory()?.validate_pointer(opened_fd_out).ok_or(Error::Fault)?;
            let read = rights_base & right::FD_READ != 0;
            let write = rights_base & right::FD_WRITE != 0;
            let access = match (read, write) { (true, true) => AccessFlags::READ_WRITE, (true, false) => AccessFlags::Read, (false, true) => AccessFlags::Write, (false, false) => AccessFlags::Read };
            let create = (!request.create.is_empty()).then_some(request.create);
            let state = (!request.state.is_empty()).then_some(request.state);
            suspend_path(caller, PathOperation::Open { target, directory: request.directory, follow, flags: Flags::new(access, create, state), rights: (rights_base, rights_inheriting), pointer: opened_fd_out })?;
            Ok(())
        })
    }

    fn path_filestat_get(caller, fd: i32, flags: i32, path_ptr: WasmUsize, path_len: WasmUsize, buf_ptr: WasmUsize) -> i32 {
        wrap_function!({
            // Undefined lookup bits are `EINVAL`, as in the other lookups
            // (xila-project/applications#325).
            let follow = follow_symlinks(flags)?;
            caller.wasi().require_rights(fd, right::PATH_FILESTAT_GET)?;
            let path_len = check_path_length(path_len)?;
            let target = resolve_path(caller, fd, path_ptr, path_len)?;
            let pointer = GuestPointer::<Filestat>::new(buf_ptr);
            caller.memory()?.validate_pointer(pointer).ok_or(Error::Fault)?;
            suspend_path(caller, PathOperation::Statistics { target, follow, pointer })?;
            Ok(())
        })
    }
}

#[cfg(all(test, feature = "engine_wasmi"))]
mod tests {
    extern crate std;
    use super::{Error, check_link_target, resolve_guest_path};
    use crate::host::store::GlobalStore;
    use xila::file_system::PathOwned;
    use xila::task;

    async fn call<Parameters: wasmi::WasmParams + Clone>(
        function: wasmi::TypedFunc<Parameters, i32>,
        store: &mut wasmi::Store<crate::host::store::GlobalStore>,
        parameters: Parameters,
    ) -> i32 {
        crate::host::execution::run_with_arguments(
            store,
            function,
            parameters,
            core::num::NonZeroU32::new(100_000).unwrap(),
        )
        .await
        .unwrap()
    }

    #[test]
    fn make_filestat_reports_the_status_change_time_and_a_zero_dev() {
        use super::make_filestat;
        use xila::file_system::{Kind, Permissions, Statistics, Time};
        use xila::users::{GroupIdentifier, UserIdentifier};
        // The creation and status change times differ, so the test can tell
        // them apart in `ctim`.
        let stats = Statistics::new(
            7,
            3,
            42,
            Time::new(100),
            Time::new(111),
            Time::new(222),
            Time::new(200),
            Kind::File,
            Permissions::NONE,
            UserIdentifier::ROOT,
            GroupIdentifier::ROOT,
        );
        let filestat = make_filestat(&stats, 4);
        assert_eq!(filestat.dev, 0);
        assert_eq!(filestat.ino, 7);
        assert_eq!(filestat.filetype, 4);
        assert_eq!(filestat.nlink, 3);
        assert_eq!(filestat.size, 42);
        assert_eq!(filestat.atime, 111 * 1_000_000_000);
        assert_eq!(filestat.mtime, 222 * 1_000_000_000);
        // WASI `ctim` is the last status change time, not the creation time.
        assert_eq!(filestat.ctime, 200 * 1_000_000_000);
        assert_ne!(filestat.ctime, 100 * 1_000_000_000);
    }

    #[test]
    fn file_types_stay_in_the_preview_one_enumeration() {
        // xila-project/applications#326: `filetype` has values 0 to 7 only.
        use super::kind_to_filetype;
        use xila::file_system::Kind;
        assert_eq!(kind_to_filetype(&Kind::BlockDevice), 1);
        assert_eq!(kind_to_filetype(&Kind::CharacterDevice), 2);
        assert_eq!(kind_to_filetype(&Kind::Directory), 3);
        assert_eq!(kind_to_filetype(&Kind::File), 4);
        assert_eq!(kind_to_filetype(&Kind::SymbolicLink), 7);
        assert_eq!(kind_to_filetype(&Kind::Pipe), 0);
        assert_eq!(kind_to_filetype(&Kind::Socket), 0);
    }

    #[test]
    fn absolute_guest_paths_are_root_relative_to_the_preopen() {
        let root = PathOwned::root();
        let path = resolve_guest_path(&root, "/test.txt").unwrap();
        assert_eq!(<PathOwned as AsRef<str>>::as_ref(&path), "/test.txt");
    }

    #[test]
    fn parent_components_cannot_escape_the_preopen() {
        let root = PathOwned::root();
        assert!(matches!(
            resolve_guest_path(&root, "../outside"),
            Err(Error::Notcapable)
        ));
        assert!(matches!(
            resolve_guest_path(&root, "nested/../../outside"),
            Err(Error::Notcapable)
        ));
    }

    #[test]
    fn link_targets_stay_beneath_the_directory_of_the_link() {
        let root = PathOwned::try_from("/sandbox").unwrap();
        for target in ["/secret", "..", "../inside", "inside/../../outside"] {
            assert_eq!(check_link_target(target.as_bytes()), Err(Error::Notcapable));
        }
        for target in ["", "inside", "./a..b/..c"] {
            assert_eq!(check_link_target(target.as_bytes()), Ok(()));
        }
        assert_eq!(
            resolve_guest_path(&root, "/outside").unwrap().as_str(),
            "/sandbox/outside"
        );
    }
    #[task::test]
    async fn guests_cannot_follow_or_create_escaping_links() {
        use super::*;
        use crate::host::wasi::{DirectoryVariant, FileSystemItem, WasiContext};
        use alloc::{boxed::Box, vec};
        use wasmi::{Engine, Linker, Module, Store};
        let task_manager = xila::task::test_manager();
        let users_manager = Box::leak(Box::new(xila::users::Manager::new()));
        let time_manager = Box::leak(Box::new(
            xila::time::Manager::new(&testing_support::TimeDevice).unwrap(),
        ));
        let device = xila::file_system::MemoryDevice::<512>::new_static(1024 * 512);
        let fs =
            xila::little_fs::FileSystem::new_format(device, xila::little_fs::Options::new(256))
                .unwrap();
        let vfs = Box::leak(Box::new(
            xila::virtual_file_system::initialize(task_manager, users_manager, time_manager, fs)
                .unwrap(),
        ));
        let task = task_manager.get_current_task_identifier().await;
        for path in ["/sandbox", "/sandbox/sub", "/secret"] {
            vfs.create_directory(task, &path).await.unwrap();
        }
        for (name, target) in [
            ("absolute", "/secret"),
            ("parent", "../secret"),
            ("inside", "sub"),
        ] {
            let link = alloc::format!("/sandbox/{name}");
            vfs.create_symlink(task, Path::new(target), Path::new(&link))
                .await
                .unwrap();
        }
        let context = Box::leak(Box::new(xila::executable::ExecutableContext {
            task_manager,
            users_manager,
            virtual_file_system: vfs,
            graphics_manager: None,
            network_manager: None,
            formats: &[],
            time_manager,
        }));
        let mut wasi = WasiContext {
            files: Default::default(),
            next_fd: 4,
            arguments: vec![],
            environment: vec![],
            task,
            prestats: Default::default(),
            exit_code: None,
        };
        wasi.files.insert(
            3,
            FileSystemItem::Directory(
                DirectoryVariant::preopen(vfs, task, "/sandbox")
                    .await
                    .unwrap(),
            )
            .into(),
        );
        let engine = Engine::new(&crate::host::engine_configuration(
            crate::host::Translation::Eager,
        ));
        let mut linker = Linker::new(&engine);
        crate::host::wasi::register::add_wasi_to_linker(&mut linker).unwrap();
        let word = if cfg!(feature = "memory_64") {
            "i64"
        } else {
            "i32"
        };
        let bytes = wat::parse_str(alloc::format!(r#"(module
            (import "wasi_snapshot_preview1" "path_filestat_get" (func $stat (param i32 i32 {word} {word} {word}) (result i32)))
            (import "wasi_snapshot_preview1" "path_open" (func $open (param i32 i32 {word} {word} i32 i64 i64 i32 {word}) (result i32)))
            (import "wasi_snapshot_preview1" "path_symlink" (func $link (param {word} {word} i32 {word} {word}) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 1) "absoluteparentinside/secretnewsubgood.")
            (func (export "stat") (param {word} {word} i32) (result i32)
                i32.const 3 local.get 2 local.get 0 local.get 1 {word}.const 128 call $stat)
            (func (export "link") (param {word} {word} {word} {word}) (result i32)
                local.get 0 local.get 1 i32.const 3 local.get 2 local.get 3 call $link)
            (func (export "open") (param {word} {word}) (result i32)
                i32.const 3 i32.const 1 local.get 0 local.get 1 i32.const 2 i64.const 262144 i64.const 0 i32.const 0 {word}.const 256 call $open)
            (func (export "nested_stat") (result i32)
                i32.const 256 i32.load i32.const 1 {word}.const 38 {word}.const 1 {word}.const 128 call $stat)
        )"#)).unwrap();
        let module = Module::new(&engine, &bytes[..]).unwrap();
        let mut store = Store::new(
            &engine,
            GlobalStore {
                resource_limits: Default::default(),
                control: Default::default(),
                context,
                #[cfg(feature = "graphics")]
                graphics: crate::host::graphics::GraphicsState::new(None),
                pending: None,
                #[cfg(feature = "task_metrics")]
                task_metrics: Default::default(),
                wasi,
            },
        );
        let instance = linker.instantiate_and_start(&mut store, &module).unwrap();
        let stat = instance
            .get_typed_func::<(WasmUsize, WasmUsize, i32), i32>(&store, "stat")
            .unwrap();
        assert_eq!(call(stat, &mut store, (1, 8, 1)).await, 76);
        assert_eq!(call(stat, &mut store, (9, 6, 1)).await, 76);
        assert_eq!(call(stat, &mut store, (1, 8, 0)).await, 0);
        assert_eq!(call(stat, &mut store, (15, 6, 1)).await, 0);
        let link = instance
            .get_typed_func::<(WasmUsize, WasmUsize, WasmUsize, WasmUsize), i32>(&store, "link")
            .unwrap();
        assert_eq!(call(link, &mut store, (21, 7, 28, 3)).await, 76);
        assert_eq!(call(link, &mut store, (31, 3, 34, 4)).await, 0);
        assert_eq!(call(stat, &mut store, (34, 4, 1)).await, 0);
        let open = instance
            .get_typed_func::<(WasmUsize, WasmUsize), i32>(&store, "open")
            .unwrap();
        assert_eq!(call(open, &mut store, (1, 8)).await, 76);
        assert_eq!(call(open, &mut store, (15, 6)).await, 0);
        // A guest-opened directory must never become a fresh ambient root.
        vfs.remove(task, "/sandbox/inside").await.unwrap();
        vfs.create_symlink(task, Path::new("/secret"), Path::new("/sandbox/inside"))
            .await
            .unwrap();
        let nested_stat = instance
            .get_typed_func::<(), i32>(&store, "nested_stat")
            .unwrap();
        assert_eq!(call(nested_stat, &mut store, ()).await, 76);
        assert!(
            vfs.get_link_statistics_for_task(task, &"/sandbox/new")
                .await
                .is_err()
        );
    }

    #[task::test]
    async fn path_open_enforces_lookup_flags_and_descriptor_rights() {
        use super::*;
        use crate::host::wasi::{DirectoryVariant, FileSystemItem, WasiContext};
        use alloc::{boxed::Box, vec};
        use wasmi::{Config, Engine, Linker, Module, Store};

        let task_manager = xila::task::test_manager();
        let users_manager = Box::leak(Box::new(xila::users::Manager::new()));
        let time_manager = Box::leak(Box::new(
            xila::time::Manager::new(&testing_support::TimeDevice).unwrap(),
        ));
        let device = xila::file_system::MemoryDevice::<512>::new_static(1024 * 512);
        let fs =
            xila::little_fs::FileSystem::new_format(device, xila::little_fs::Options::new(256))
                .unwrap();
        let vfs = Box::leak(Box::new(
            xila::virtual_file_system::initialize(task_manager, users_manager, time_manager, fs)
                .unwrap(),
        ));
        let task = task_manager.get_current_task_identifier().await;
        for path in ["/sandbox", "/sandbox/sub", "/secret"] {
            vfs.create_directory(task, &path).await.unwrap();
        }
        xila::virtual_file_system::File::write_to_path(vfs, task, "/sandbox/sub/data", b"hello")
            .await
            .unwrap();
        xila::virtual_file_system::File::write_to_path(vfs, task, "/secret/data", b"secret")
            .await
            .unwrap();
        for (target, link) in [
            ("sub/data", "/sandbox/file_link"),
            ("sub", "/sandbox/dir_link"),
            ("missing_target", "/sandbox/dangling"),
            ("/secret", "/sandbox/escape_dir"),
            ("/secret/data", "/sandbox/escape_file"),
        ] {
            vfs.create_symlink(task, Path::new(target), Path::new(link))
                .await
                .unwrap();
        }
        let context = Box::leak(Box::new(xila::executable::ExecutableContext {
            task_manager,
            users_manager,
            virtual_file_system: vfs,
            graphics_manager: None,
            network_manager: None,
            formats: &[],
            time_manager,
        }));
        let mut wasi = WasiContext {
            files: Default::default(),
            next_fd: 4,
            arguments: vec![],
            environment: vec![],
            task,
            prestats: Default::default(),
            exit_code: None,
        };
        wasi.files.insert(
            3,
            FileSystemItem::Directory(
                DirectoryVariant::preopen(vfs, task, "/sandbox")
                    .await
                    .unwrap(),
            )
            .into(),
        );
        let mut configuration = Config::default();
        configuration.consume_fuel(true);
        #[cfg(feature = "memory_64")]
        let configuration = {
            let mut configuration = configuration;
            configuration.wasm_memory64(true);
            configuration
        };
        let engine = Engine::new(&configuration);
        let mut linker = Linker::new(&engine);
        crate::host::wasi::register::add_wasi_to_linker(&mut linker).unwrap();
        let word = if cfg!(feature = "memory_64") {
            "i64"
        } else {
            "i32"
        };
        let memory_type = if cfg!(feature = "memory_64") {
            "i64"
        } else {
            ""
        };
        let bytes = wat::parse_str(alloc::format!(
            r#"(module
                (import "wasi_snapshot_preview1" "path_open"
                    (func $open (param i32 i32 {word} {word} i32 i64 i64 i32 {word}) (result i32)))
                (import "wasi_snapshot_preview1" "fd_read"
                    (func $read (param i32 {word} {word} {word}) (result i32)))
                (import "wasi_snapshot_preview1" "fd_fdstat_get"
                    (func $get_rights (param i32 {word}) (result i32)))
                (import "wasi_snapshot_preview1" "fd_fdstat_set_rights"
                    (func $set_rights (param i32 i64 i64) (result i32)))
                (memory (export "memory") {memory_type} 1)
                (func (export "open_with_rights") (param i32 i32 {word} {word} i32 i64 i64 i32 {word}) (result i32)
                    local.get 0 local.get 1 local.get 2 local.get 3 local.get 4
                    local.get 5 local.get 6 local.get 7 local.get 8 call $open)
                (func (export "get_rights") (param i32 {word}) (result i32)
                    local.get 0 local.get 1 call $get_rights)
                (export "set_rights" (func $set_rights))
                (func (export "open") (param i32 {word} {word} i32) (result i32)
                    i32.const 3 local.get 0 local.get 1 local.get 2 local.get 3
                    i64.const 2 i64.const 0 i32.const 0 {word}.const 256 call $open)
                (func (export "read_opened") (param {word} {word}) (result i32)
                    {word}.const 256 i32.load
                    local.get 0 local.get 1 {word}.const 384 call $read)
            )"#
        ))
        .unwrap();
        let module = Module::new(&engine, &bytes[..]).unwrap();
        let mut store = Store::new(
            &engine,
            GlobalStore {
                resource_limits: Default::default(),
                control: Default::default(),
                context,
                #[cfg(feature = "graphics")]
                graphics: crate::host::graphics::GraphicsState::new(None),
                pending: None,
                #[cfg(feature = "task_metrics")]
                task_metrics: Default::default(),
                wasi,
            },
        );
        let instance = linker.instantiate_and_start(&mut store, &module).unwrap();
        let memory = instance.get_memory(&store, "memory").unwrap();
        let open = instance
            .get_typed_func::<(i32, WasmUsize, WasmUsize, i32), i32>(&store, "open")
            .unwrap();
        let read_opened = instance
            .get_typed_func::<(WasmUsize, WasmUsize), i32>(&store, "read_opened")
            .unwrap();

        let write_path = |store: &mut Store<GlobalStore>, path: &str| -> (WasmUsize, WasmUsize) {
            let offset = 1024usize;
            memory.data_mut(store)[offset..offset + path.len()].copy_from_slice(path.as_bytes());
            (offset as WasmUsize, path.len() as WasmUsize)
        };

        let get_rights = instance
            .get_typed_func::<(i32, WasmUsize), i32>(&store, "get_rights")
            .unwrap();
        let rights_at = |store: &mut Store<GlobalStore>| {
            let fd = i32::from_le_bytes(memory.data(&*store)[256..260].try_into().unwrap());
            assert_eq!(get_rights.call(&mut *store, (fd, 768)).unwrap(), 0);
            let record = &memory.data(&*store)[768..792];
            (
                fd,
                u64::from_le_bytes(record[8..16].try_into().unwrap()),
                u64::from_le_bytes(record[16..24].try_into().unwrap()),
            )
        };

        // Final symlink to a file: ELOOP without SYMLINK_FOLLOW, succeeds with it.
        let (ptr, len) = write_path(&mut store, "file_link");
        assert_eq!(
            call(open, &mut store, (0, ptr, len, 0)).await,
            Error::Loop as i32
        );
        assert_eq!(
            call(open, &mut store, (0, ptr, len, 1)).await,
            Error::Loop as i32
        );
        assert_eq!(
            call(open, &mut store, (0, ptr, len, 1 | 4)).await,
            Error::Exist as i32
        );
        assert_eq!(call(open, &mut store, (1, ptr, len, 0)).await, 0);
        let (_, base, inheriting) = rights_at(&mut store);
        assert_eq!((base, inheriting), (u64::from(right::FD_READ), 0));
        let word_bytes = core::mem::size_of::<WasmUsize>();
        memory.data_mut(&mut store)[512..512 + word_bytes]
            .copy_from_slice(&(640 as WasmUsize).to_le_bytes());
        memory.data_mut(&mut store)[512 + word_bytes..512 + 2 * word_bytes]
            .copy_from_slice(&(16 as WasmUsize).to_le_bytes());
        assert_eq!(read_opened.call(&mut store, (512, 1)).unwrap(), 0);
        assert_eq!(&memory.data(&store)[640..645], b"hello");

        // Final symlink to a directory: ELOOP without SYMLINK_FOLLOW, succeeds with it.
        let (ptr, len) = write_path(&mut store, "dir_link");
        assert_eq!(
            call(open, &mut store, (0, ptr, len, 2)).await,
            Error::Loop as i32
        );
        assert_eq!(
            call(open, &mut store, (0, ptr, len, 0)).await,
            Error::Loop as i32
        );
        // A directory open cannot also create: EINVAL before the lookup.
        assert_eq!(
            call(open, &mut store, (0, ptr, len, 1 | 2 | 4)).await,
            Error::Inval as i32
        );
        assert_eq!(call(open, &mut store, (1, ptr, len, 2)).await, 0);

        // Non-final directory symlink is still followed even without SYMLINK_FOLLOW.
        let (ptr, len) = write_path(&mut store, "dir_link/data");
        assert_eq!(call(open, &mut store, (0, ptr, len, 0)).await, 0);
        assert_eq!(read_opened.call(&mut store, (512, 1)).unwrap(), 0);
        assert_eq!(&memory.data(&store)[640..645], b"hello");

        // Dangling symlink: ELOOP without SYMLINK_FOLLOW, ENOENT with it.
        let (ptr, len) = write_path(&mut store, "dangling");
        assert_eq!(
            call(open, &mut store, (0, ptr, len, 0)).await,
            Error::Loop as i32
        );
        assert_eq!(
            call(open, &mut store, (0, ptr, len, 1)).await,
            Error::Loop as i32
        );
        assert_eq!(
            call(open, &mut store, (0, ptr, len, 1 | 4)).await,
            Error::Exist as i32
        );
        assert_eq!(
            call(open, &mut store, (1, ptr, len, 0)).await,
            Error::Noent as i32
        );
        assert!(
            vfs.get_link_statistics_for_task(task, &"/sandbox/missing_target")
                .await
                .is_err()
        );

        // Confinement beneath the preopen holds for both final and non-final escaping symlinks.
        let (ptr, len) = write_path(&mut store, "escape_file");
        assert_eq!(
            call(open, &mut store, (0, ptr, len, 0)).await,
            Error::Loop as i32
        );
        assert_eq!(
            call(open, &mut store, (1, ptr, len, 0)).await,
            Error::Notcapable as i32
        );
        let (ptr, len) = write_path(&mut store, "escape_dir/data");
        assert_eq!(
            call(open, &mut store, (0, ptr, len, 0)).await,
            Error::Notcapable as i32
        );

        // Invalid dirflags.
        let (ptr, len) = write_path(&mut store, "sub/data");
        assert_eq!(
            call(open, &mut store, (2, ptr, len, 0)).await,
            Error::Inval as i32
        );

        let set_rights = instance
            .get_typed_func::<(i32, i64, i64), i32>(&store, "set_rights")
            .unwrap();
        assert_eq!(
            set_rights
                .call(
                    &mut store,
                    (3, right::PATH_OPEN as i64, right::FD_READ as i64)
                )
                .unwrap(),
            0
        );
        let open_with_rights = instance
            .get_typed_func::<(
                i32,
                i32,
                WasmUsize,
                WasmUsize,
                i32,
                i64,
                i64,
                i32,
                WasmUsize,
            ), i32>(&store, "open_with_rights")
            .unwrap();
        let requested = (right::FD_READ | right::FD_WRITE) as i64;
        assert_eq!(
            call(
                open_with_rights,
                &mut store,
                (3, 0, ptr, len, 0, requested, requested, 0, 256)
            )
            .await,
            Error::Notcapable as i32
        );
        let read = i64::from(right::FD_READ);
        assert_eq!(
            call(
                open_with_rights,
                &mut store,
                (3, 0, ptr, len, 0, read, read, 0, 256)
            )
            .await,
            0
        );
        let (fd, base, inheriting) = rights_at(&mut store);
        assert_eq!((base, inheriting), (read as u64, read as u64));
        assert_eq!(set_rights.call(&mut store, (fd, 0, 0)).unwrap(), 0);
        assert_eq!(
            set_rights
                .call(&mut store, (fd, right::FD_READ as i64, 0))
                .unwrap(),
            Error::Notcapable as i32
        );
        assert_eq!(
            read_opened.call(&mut store, (512, 1)).unwrap(),
            Error::Notcapable as i32
        );
    }

    #[task::test]
    async fn guest_path_length_is_bounded_before_any_copy() {
        use super::*;
        use crate::host::wasi::{DirectoryVariant, FileSystemItem, WasiContext};
        use alloc::{boxed::Box, vec};
        use wasmi::{Engine, Linker, Module, Store};
        let task_manager = xila::task::test_manager();
        let users_manager = Box::leak(Box::new(xila::users::Manager::new()));
        let time_manager = Box::leak(Box::new(
            xila::time::Manager::new(&testing_support::TimeDevice).unwrap(),
        ));
        let device = xila::file_system::MemoryDevice::<512>::new_static(1024 * 512);
        let fs =
            xila::little_fs::FileSystem::new_format(device, xila::little_fs::Options::new(256))
                .unwrap();
        let vfs = Box::leak(Box::new(
            xila::virtual_file_system::initialize(task_manager, users_manager, time_manager, fs)
                .unwrap(),
        ));
        let task = task_manager.get_current_task_identifier().await;
        vfs.create_directory(task, &"/sandbox").await.unwrap();
        vfs.create_directory(task, &"/sandbox/sub").await.unwrap();
        xila::virtual_file_system::File::write_to_path(vfs, task, "/sandbox/sub/data", b"hello")
            .await
            .unwrap();
        let context = Box::leak(Box::new(xila::executable::ExecutableContext {
            task_manager,
            users_manager,
            virtual_file_system: vfs,
            graphics_manager: None,
            network_manager: None,
            formats: &[],
            time_manager,
        }));
        let mut wasi = WasiContext {
            files: Default::default(),
            next_fd: 4,
            arguments: vec![],
            environment: vec![],
            task,
            prestats: Default::default(),
            exit_code: None,
        };
        wasi.files.insert(
            3,
            FileSystemItem::Directory(
                DirectoryVariant::preopen(vfs, task, "/sandbox")
                    .await
                    .unwrap(),
            )
            .into(),
        );
        let engine = Engine::new(&crate::host::engine_configuration(
            crate::host::Translation::Eager,
        ));
        let mut linker = Linker::new(&engine);
        crate::host::wasi::register::add_wasi_to_linker(&mut linker).unwrap();
        let word = if cfg!(feature = "memory_64") {
            "i64"
        } else {
            "i32"
        };
        let bytes = wat::parse_str(alloc::format!(r#"(module
            (import "wasi_snapshot_preview1" "path_filestat_get" (func $stat (param i32 i32 {word} {word} {word}) (result i32)))
            (import "wasi_snapshot_preview1" "path_rename" (func $rename (param i32 {word} {word} i32 {word} {word}) (result i32)))
            (import "wasi_snapshot_preview1" "path_link" (func $link (param i32 i32 {word} {word} i32 {word} {word}) (result i32)))
            (import "wasi_snapshot_preview1" "path_symlink" (func $symlink (param {word} {word} i32 {word} {word}) (result i32)))
            (memory (export "memory") 1)
            (func (export "stat") (param {word} {word}) (result i32)
                i32.const 3 i32.const 0 local.get 0 local.get 1 {word}.const 128 call $stat)
            (func (export "rename") (param {word} {word} {word} {word}) (result i32)
                i32.const 3 local.get 0 local.get 1 i32.const 3 local.get 2 local.get 3 call $rename)
            (func (export "link") (param {word} {word} {word} {word}) (result i32)
                i32.const 3 i32.const 0 local.get 0 local.get 1 i32.const 3 local.get 2 local.get 3 call $link)
            (func (export "symlink") (param {word} {word} {word} {word}) (result i32)
                local.get 0 local.get 1 i32.const 3 local.get 2 local.get 3 call $symlink)
        )"#)).unwrap();
        let module = Module::new(&engine, &bytes[..]).unwrap();
        let mut store = Store::new(
            &engine,
            GlobalStore {
                resource_limits: Default::default(),
                control: Default::default(),
                context,
                #[cfg(feature = "graphics")]
                graphics: crate::host::graphics::GraphicsState::new(None),
                pending: None,
                #[cfg(feature = "task_metrics")]
                task_metrics: Default::default(),
                wasi,
            },
        );
        let instance = linker.instantiate_and_start(&mut store, &module).unwrap();
        let memory = instance.get_memory(&store, "memory").unwrap();
        let stat = instance
            .get_typed_func::<(WasmUsize, WasmUsize), i32>(&store, "stat")
            .unwrap();
        let rename = instance
            .get_typed_func::<(WasmUsize, WasmUsize, WasmUsize, WasmUsize), i32>(&store, "rename")
            .unwrap();
        let link = instance
            .get_typed_func::<(WasmUsize, WasmUsize, WasmUsize, WasmUsize), i32>(&store, "link")
            .unwrap();
        let symlink = instance
            .get_typed_func::<(WasmUsize, WasmUsize, WasmUsize, WasmUsize), i32>(&store, "symlink")
            .unwrap();

        // Below the limit, an existing path resolves.
        memory.data_mut(&mut store)[1024..1032].copy_from_slice(b"sub/data");
        assert_eq!(call(stat, &mut store, (1024, 8)).await, 0);

        // At the limit with an out-of-bounds pointer the call reaches the memory
        // access and fails with EFAULT, so the length check let it through.
        assert_eq!(
            call(stat, &mut store, (65_536, MAXIMUM_PATH_BYTES as WasmUsize)).await,
            Error::Fault as i32
        );

        // Above the limit the call fails with ENAMETOOLONG even with an
        // out-of-bounds pointer: the check runs before any copy or allocation.
        assert_eq!(
            call(
                stat,
                &mut store,
                (65_536, (MAXIMUM_PATH_BYTES + 1) as WasmUsize)
            )
            .await,
            Error::Nametoolong as i32
        );
        memory.data_mut(&mut store)[2048..2048 + MAXIMUM_PATH_BYTES + 1].fill(b'a');
        assert_eq!(
            call(
                stat,
                &mut store,
                (2048, (MAXIMUM_PATH_BYTES + 1) as WasmUsize)
            )
            .await,
            Error::Nametoolong as i32
        );

        // A two-path call checks both lengths before copying either path: an
        // over-limit path in either position fails with ENAMETOOLONG and the
        // rename does not happen.
        let over_limit = (MAXIMUM_PATH_BYTES + 1) as WasmUsize;
        assert_eq!(
            call(rename, &mut store, (1024, 8, 2048, over_limit)).await,
            Error::Nametoolong as i32
        );
        assert_eq!(
            call(rename, &mut store, (2048, over_limit, 1024, 8)).await,
            Error::Nametoolong as i32
        );
        assert!(
            vfs.get_statistics_for_task(task, &"/sandbox/sub/data")
                .await
                .is_ok()
        );

        // An invalid first path pointer together with an over-limit second
        // length must still be ENAMETOOLONG, not EFAULT: both lengths are
        // checked before either path is copied. Covers rename, link, symlink.
        for errno in [
            call(rename, &mut store, (65_536, 8, 2048, over_limit)).await,
            call(link, &mut store, (65_536, 8, 2048, over_limit)).await,
            call(symlink, &mut store, (65_536, 8, 2048, over_limit)).await,
            call(rename, &mut store, (2048, over_limit, 65_536, 8)).await,
            call(link, &mut store, (2048, over_limit, 65_536, 8)).await,
            call(symlink, &mut store, (2048, over_limit, 65_536, 8)).await,
        ] {
            assert_eq!(errno, Error::Nametoolong as i32);
        }
    }

    #[task::test]
    async fn cancelling_a_pending_path_call_applies_nothing() {
        use crate::host::wasi::{DirectoryVariant, FileSystemItem, WasiContext};
        use alloc::{boxed::Box, vec};
        use core::num::NonZeroU32;
        use portable_atomic::{AtomicBool, Ordering};
        use portable_atomic_util::Arc;
        use wasmi::{Engine, Linker, Module, Store};
        let task_manager = xila::task::test_manager();
        let users_manager = Box::leak(Box::new(xila::users::Manager::new()));
        let time_manager = Box::leak(Box::new(
            xila::time::Manager::new(&testing_support::TimeDevice).unwrap(),
        ));
        let device = xila::file_system::MemoryDevice::<512>::new_static(1024 * 512);
        let fs =
            xila::little_fs::FileSystem::new_format(device, xila::little_fs::Options::new(256))
                .unwrap();
        let vfs = Box::leak(Box::new(
            xila::virtual_file_system::initialize(task_manager, users_manager, time_manager, fs)
                .unwrap(),
        ));
        let task = task_manager.get_current_task_identifier().await;
        let spawner = task_manager.get_spawner(task).unwrap();
        vfs.create_directory(task, &"/sandbox").await.unwrap();
        xila::virtual_file_system::File::write_to_path(vfs, task, "/sandbox/keep", b"data")
            .await
            .unwrap();
        let context = Box::leak(Box::new(xila::executable::ExecutableContext {
            task_manager,
            users_manager,
            virtual_file_system: vfs,
            graphics_manager: None,
            network_manager: None,
            formats: &[],
            time_manager,
        }));
        // Open the preopen before the file system gets busy: opening it also
        // waits for the namespace lock.
        let mut wasi = WasiContext {
            files: Default::default(),
            next_fd: 4,
            arguments: vec![],
            environment: vec![],
            task,
            prestats: Default::default(),
            exit_code: None,
        };
        wasi.files.insert(
            3,
            FileSystemItem::Directory(
                DirectoryVariant::preopen(vfs, task, "/sandbox")
                    .await
                    .unwrap(),
            )
            .into(),
        );

        // Another task keeps the virtual file system busy: it holds the
        // namespace lock that every path operation waits for.
        let vfs: &'static xila::virtual_file_system::VirtualFileSystem = vfs;
        let locked = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let (holder, _) = task_manager
            .spawn(task, "namespace holder", Some(spawner), {
                let locked = locked.clone();
                let release = release.clone();
                async move |_| {
                    vfs.hold_namespace_lock(async move {
                        locked.store(true, Ordering::Release);
                        while !release.load(Ordering::Acquire) {
                            xila::task::yield_now().await;
                        }
                    })
                    .await
                }
            })
            .await
            .unwrap();
        for _ in 0..1000 {
            if locked.load(Ordering::Acquire) {
                break;
            }
            xila::task::yield_now().await;
        }
        assert!(locked.load(Ordering::Acquire));

        let word = if cfg!(feature = "memory_64") {
            "i64"
        } else {
            "i32"
        };
        let bytes = wat::parse_str(alloc::format!(r#"(module
            (import "test" "enter" (func $enter))
            (import "wasi_snapshot_preview1" "path_create_directory" (func $create (param i32 {word} {word}) (result i32)))
            (import "wasi_snapshot_preview1" "path_rename" (func $rename (param i32 {word} {word} i32 {word} {word}) (result i32)))
            (import "wasi_snapshot_preview1" "path_unlink_file" (func $unlink (param i32 {word} {word}) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 16) "made")
            (data (i32.const 32) "keep")
            (data (i32.const 48) "moved")
            (func (export "create") (result i32)
                call $enter i32.const 3 {word}.const 16 {word}.const 4 call $create)
            (func (export "rename") (result i32)
                call $enter i32.const 3 {word}.const 32 {word}.const 4 i32.const 3 {word}.const 48 {word}.const 5 call $rename)
            (func (export "unlink") (result i32)
                call $enter i32.const 3 {word}.const 32 {word}.const 4 call $unlink)
        )"#)).unwrap();
        let engine = Engine::new(&crate::host::engine_configuration(
            crate::host::Translation::Eager,
        ));
        let entries = Arc::new(portable_atomic::AtomicUsize::new(0));
        let mut linker = Linker::new(&engine);
        crate::host::wasi::register::add_wasi_to_linker(&mut linker).unwrap();
        linker
            .func_wrap("test", "enter", {
                let entries = entries.clone();
                move || {
                    entries.fetch_add(1, Ordering::Release);
                }
            })
            .unwrap();
        let module = Module::new(&engine, &bytes[..]).unwrap();
        let mut store = Store::new(
            &engine,
            GlobalStore {
                resource_limits: Default::default(),
                control: Default::default(),
                context,
                #[cfg(feature = "graphics")]
                graphics: crate::host::graphics::GraphicsState::new(None),
                pending: None,
                #[cfg(feature = "task_metrics")]
                task_metrics: Default::default(),
                wasi,
            },
        );
        let instance = linker.instantiate_and_start(&mut store, &module).unwrap();

        for (index, name) in ["create", "rename", "unlink"].iter().enumerate() {
            let function = instance.get_typed_func::<(), i32>(&store, name).unwrap();
            // Each round gets a fresh cancellation token.
            store.data_mut().control = Default::default();

            // A third task cancels the execution while the guest waits for the
            // busy file system.
            let control = store.data().control.clone();
            let (ticker, _) = task_manager
                .spawn(task, "canceller", Some(spawner), {
                    let entries = entries.clone();
                    let wanted = index + 1;
                    async move |_| {
                        while entries.load(Ordering::Acquire) < wanted {
                            xila::task::yield_now().await;
                        }
                        for _ in 0..10 {
                            xila::task::yield_now().await;
                        }
                        control.request_stop();
                    }
                })
                .await
                .unwrap();

            let result = crate::host::execution::run_with_arguments(
                &mut store,
                function,
                (),
                NonZeroU32::new(100_000).unwrap(),
            )
            .await;
            assert!(
                matches!(result, Err(crate::host::error::Error::Interrupted)),
                "{name} was not interrupted: {result:?}"
            );
            assert!(store.data().pending.is_none(), "{name} kept a pending call");
            ticker.join().await;
        }

        release.store(true, Ordering::Release);
        holder.join().await;

        // The cancelled operations applied nothing: no entry was created,
        // renamed or removed, and none was duplicated or half applied.
        assert!(
            vfs.get_statistics_for_task(task, &"/sandbox/made")
                .await
                .is_err()
        );
        assert!(
            vfs.get_statistics_for_task(task, &"/sandbox/moved")
                .await
                .is_err()
        );
        let statistics = vfs
            .get_statistics_for_task(task, &"/sandbox/keep")
            .await
            .unwrap();
        assert_eq!(statistics.size, 4);
    }
}
