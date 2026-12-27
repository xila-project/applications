use super::{Error, descriptor_map::DescriptorMap, error::kind_error, rights};
use alloc::{
    boxed::Box,
    string::{String, ToString},
    vec::Vec,
};
use xila::{
    executable::{ExecutableContext, Standard},
    file_system::{AccessFlags, Entry, Path, PathOwned},
    task::TaskIdentifier,
    virtual_file_system::{SynchronousDirectory, SynchronousFile, VirtualFileSystem},
};

/// Largest descriptor number a Preview 1 call can return (`i32::MAX`).
const MAXIMUM_DESCRIPTOR: u32 = i32::MAX as u32;
/// The most descriptors that a guest has open, the standard streams and the
/// preopened directories included. A TCP client holds about 2.5 KiB and an MQTT
/// session about 7.2 KiB on a 32-bit target (record 0093).
pub(crate) const MAXIMUM_OPEN_DESCRIPTORS: usize = 32;

pub struct WasiContext {
    pub files: DescriptorMap<Descriptor>,
    pub next_fd: u32,
    pub arguments: Vec<String>,
    pub environment: Vec<(String, String)>,
    pub task: TaskIdentifier,
    /// Preopen names by descriptor. They follow their descriptor when it is renumbered.
    pub prestats: DescriptorMap<Prestat>,
    pub exit_code: Option<i32>,
}

impl WasiContext {
    /// The WASI state of a new guest.
    ///
    /// The arguments are the executable path, then `guest_arguments`. The
    /// environment is the environment of the task. The standard streams are
    /// the descriptors 0 to 2. The root directory, if it opened, is the
    /// preopened descriptor 3 named `/`. Without it, the guest runs with no
    /// file system.
    pub(crate) fn new(
        context: &'static ExecutableContext,
        task: TaskIdentifier,
        standard: Standard<'static>,
        path: &str,
        guest_arguments: Vec<String>,
        root_directory: xila::io_error::Result<DirectoryVariant>,
    ) -> crate::host::error::Result<Self> {
        let mut arguments = alloc::vec![path.to_string()];
        arguments.extend(guest_arguments);
        let environment = context
            .task_manager
            .get_environment_variables(task)?
            .into_iter()
            .map(|variable| {
                (
                    variable.get_name().to_string(),
                    variable.get_value().to_string(),
                )
            })
            .collect();
        let (input, output, error) = standard.split();
        let mut files = DescriptorMap::default();
        let file = input.into_synchronous_file();
        files.insert(
            0,
            FileSystemItem::StandardInput(FileVariant { file }).into(),
        );
        let file = output.into_synchronous_file();
        files.insert(
            1,
            FileSystemItem::StandardOutput(FileVariant { file }).into(),
        );
        let file = error.into_synchronous_file();
        files.insert(
            2,
            FileSystemItem::StandardError(FileVariant { file }).into(),
        );
        let mut wasi = Self {
            files,
            next_fd: 3,
            arguments,
            environment,
            task,
            prestats: DescriptorMap::default(),
            exit_code: None,
        };
        match root_directory {
            Err(error) => {
                // Without a confined root the guest gets no file system at all.
                xila::log::warning!(
                    "WebAssembly guest runs without a preopened directory: {error}"
                );
            }
            Ok(root_directory) => {
                wasi.files
                    .insert(3, FileSystemItem::Directory(root_directory).into());
                wasi.next_fd = 4;
                wasi.prestats.insert(
                    3,
                    Prestat {
                        name: b"/".to_vec(),
                    },
                );
            }
        }
        Ok(wasi)
    }

    /// Allocate a descriptor with the existing host grant.
    pub fn insert_file_system_item(&mut self, item: FileSystemItem) -> Option<u32> {
        self.insert_descriptor(item.into())
    }

    /// The number that `insert_descriptor` gives next, or `None` if no number
    /// below 2^31 is free or the guest is at `MAXIMUM_OPEN_DESCRIPTORS`.
    /// Preview 1 returns descriptors as signed 32-bit values. `path_open` checks
    /// this before it opens the path, so a full table never changes the file
    /// system (xila-project/applications#338).
    pub(crate) fn available_descriptor(&self) -> Option<u32> {
        if self.files.len() >= MAXIMUM_OPEN_DESCRIPTORS {
            return None;
        }
        let mut fd = self.next_fd;
        // Descriptors are only ever created here, but a table filled directly
        // (tests, embedders) may already hold the next number.
        while self.files.contains_key(&fd) {
            fd = fd.checked_add(1)?;
        }
        (fd <= MAXIMUM_DESCRIPTOR).then_some(fd)
    }

    /// Allocate and insert the next available descriptor.
    pub(crate) fn insert_descriptor(&mut self, descriptor: Descriptor) -> Option<u32> {
        self.next_fd = self.available_descriptor()?;
        let fd = allocate_descriptor_id(&mut self.next_fd)?;
        self.files.insert(fd, descriptor);
        Some(fd)
    }

    pub fn get_file_system_item(&mut self, fd: u32) -> Option<&mut FileSystemItem> {
        self.files
            .get_mut(&fd)
            .map(|descriptor| &mut descriptor.item)
    }

    pub fn get_synchronous_file(&mut self, fd: u32) -> Option<&mut SynchronousFile<'static>> {
        self.get_file_system_item(fd)
            .and_then(FileSystemItem::as_synchronous_file_mut)
    }

    /// The open file `fd`: `EBADF` when closed, `EISDIR` for a directory.
    pub(crate) fn file(&mut self, fd: i32) -> Result<&mut SynchronousFile<'static>, Error> {
        match self.get_file_system_item(fd as u32) {
            None => Err(Error::Badf),
            Some(item) => item.as_synchronous_file_mut().ok_or(Error::Isdir),
        }
    }

    /// The open file `fd`, if its access mode permits a read, or a write if
    /// `write` is set. `EBADF` if not.
    pub(crate) fn file_for_transfer(
        &mut self,
        fd: i32,
        write: bool,
    ) -> Result<&mut SynchronousFile<'static>, Error> {
        let needed = if write {
            AccessFlags::Write
        } else {
            AccessFlags::Read
        };
        let file = self.file(fd)?;
        if !file.get_access().map_err(kind_error)?.contains(needed) {
            return Err(Error::Badf);
        }
        Ok(file)
    }

    pub fn is_directory(&self, fd: u32) -> bool {
        matches!(
            self.files.get(&fd).map(|descriptor| &descriptor.item),
            Some(FileSystemItem::Directory(_))
        )
    }

    pub fn get_synchronous_directory(
        &mut self,
        fd: u32,
    ) -> Option<&mut SynchronousDirectory<'static>> {
        self.get_file_system_item(fd)
            .and_then(FileSystemItem::as_synchronous_directory_mut)
    }

    pub fn pop_file_system_item(&mut self, fd: u32) -> Option<FileSystemItem> {
        self.files.remove(&fd).map(|descriptor| descriptor.item)
    }
}

/// A file system item and the rights held by its guest descriptor.
pub struct Descriptor {
    pub(crate) item: FileSystemItem,
    pub(crate) rights: (u32, u32),
}

impl From<FileSystemItem> for Descriptor {
    fn from(item: FileSystemItem) -> Self {
        Self {
            item,
            rights: (rights::ALL, rights::ALL),
        }
    }
}

pub struct Prestat {
    pub name: Vec<u8>,
}

pub struct FileVariant {
    pub file: SynchronousFile<'static>,
}

pub struct DirectoryVariant {
    /// Original preopen authority retained by directories opened through a guest path.
    pub confinement_root: Option<PathOwned>,
    pub path: PathOwned,
    pub directory: SynchronousDirectory<'static>,
    /// The cookie at which the live cursor continues, or 0 after a failed seek
    /// and before the first read.
    pub(crate) cursor_cookie: usize,
    /// The entry that the last `fd_readdir` wrote in part.
    pub(crate) partial_entry: Option<Box<PartialEntry>>,
}

/// An entry that did not fit the guest buffer. The guest reads it again with
/// the same cookie, so the host keeps it: a seek of LittleFS starts at the
/// first metadata block of the directory (xila-project/applications#330).
pub(crate) struct PartialEntry {
    pub(super) cookie: u64,
    pub(super) next: u64,
    pub(super) entry: Entry,
}

impl DirectoryVariant {
    /// Open `path` as a preopened directory.
    ///
    /// The path is resolved once, following symbolic links, to the canonical
    /// root that every later `*_beneath` lookup revalidates without following
    /// links. The directory itself is then opened beneath that root, so a link
    /// swapped in after the resolution cannot redirect it.
    pub async fn preopen(
        virtual_file_system: &'static VirtualFileSystem,
        task: TaskIdentifier,
        path: impl AsRef<Path>,
    ) -> xila::io_error::Result<Self> {
        let root = virtual_file_system
            .resolve_directory_root(task, path)
            .await?;
        let directory = virtual_file_system
            .open_directory_beneath_with_lookup(task, &Path::new(""), &root, false)
            .await?
            .into_synchronous_directory();
        Ok(Self {
            confinement_root: Some(root.clone()),
            path: root,
            directory,
            cursor_cookie: 0,
            partial_entry: None,
        })
    }
}

pub enum FileSystemItem {
    StandardInput(FileVariant),
    StandardOutput(FileVariant),
    StandardError(FileVariant),
    File(FileVariant),
    Directory(DirectoryVariant),
}

/// Builds the variant of [`FileSystemItem`] that holds a file.
pub(crate) type ItemConstructor = fn(FileVariant) -> FileSystemItem;

impl FileSystemItem {
    pub fn file_type(&self) -> u8 {
        match self {
            FileSystemItem::StandardInput(_)
            | FileSystemItem::StandardOutput(_)
            | FileSystemItem::StandardError(_) => descriptor_type(DescriptorKind::CharacterDevice),
            FileSystemItem::File(_) => descriptor_type(DescriptorKind::RegularFile),
            FileSystemItem::Directory(_) => descriptor_type(DescriptorKind::Directory),
        }
    }

    pub fn as_synchronous_file_mut(&mut self) -> Option<&mut SynchronousFile<'static>> {
        match self {
            FileSystemItem::StandardInput(file) => Some(&mut file.file),
            FileSystemItem::StandardOutput(file) => Some(&mut file.file),
            FileSystemItem::StandardError(file) => Some(&mut file.file),
            FileSystemItem::File(file) => Some(&mut file.file),
            FileSystemItem::Directory(_) => None,
        }
    }

    /// The file and the variant that held it, or `None` for a directory.
    pub(crate) fn into_file(self) -> Option<(FileVariant, ItemConstructor)> {
        match self {
            FileSystemItem::StandardInput(file) => Some((file, Self::StandardInput)),
            FileSystemItem::StandardOutput(file) => Some((file, Self::StandardOutput)),
            FileSystemItem::StandardError(file) => Some((file, Self::StandardError)),
            FileSystemItem::File(file) => Some((file, Self::File)),
            FileSystemItem::Directory(_) => None,
        }
    }

    pub fn as_synchronous_directory_mut(&mut self) -> Option<&mut SynchronousDirectory<'static>> {
        match self {
            FileSystemItem::Directory(dir) => Some(&mut dir.directory),
            _ => None,
        }
    }

    /// Compatibility name for borrowing the contained file.
    #[allow(
        clippy::wrong_self_convention,
        reason = "Preserve the existing public borrowed-view API"
    )]
    pub fn into_synchronous_file(&mut self) -> Option<&mut SynchronousFile<'static>> {
        self.as_synchronous_file_mut()
    }

    /// Compatibility name for borrowing the contained directory.
    #[allow(
        clippy::wrong_self_convention,
        reason = "Preserve the existing public borrowed-view API"
    )]
    pub fn into_synchronous_directory(&mut self) -> Option<&mut SynchronousDirectory<'static>> {
        self.as_synchronous_directory_mut()
    }
}

#[derive(Clone, Copy)]
enum DescriptorKind {
    CharacterDevice,
    RegularFile,
    Directory,
}

fn descriptor_type(kind: DescriptorKind) -> u8 {
    match kind {
        DescriptorKind::CharacterDevice => 2,
        DescriptorKind::Directory => 3,
        DescriptorKind::RegularFile => 4,
    }
}

fn allocate_descriptor_id(next_fd: &mut u32) -> Option<u32> {
    let fd = *next_fd;
    *next_fd = next_fd.checked_add(1)?;
    Some(fd)
}

#[cfg(test)]
mod tests {
    #[test]
    fn descriptor_ids_increase_without_wrapping() {
        let mut next_fd = 3u32;
        assert_eq!(super::allocate_descriptor_id(&mut next_fd), Some(3));
        assert_eq!(super::allocate_descriptor_id(&mut next_fd), Some(4));

        next_fd = u32::MAX;
        assert_eq!(super::allocate_descriptor_id(&mut next_fd), None);
    }

    #[test]
    fn descriptor_kinds_match_wasi_filetype_values() {
        assert_eq!(
            super::descriptor_type(super::DescriptorKind::RegularFile),
            4
        );
        assert_eq!(super::descriptor_type(super::DescriptorKind::Directory), 3);
        assert_eq!(
            super::descriptor_type(super::DescriptorKind::CharacterDevice),
            2
        );
    }
}
