use super::{Error, rights};
use alloc::{collections::btree_map::BTreeMap, string::String, vec::Vec};
use xila::{
    file_system::{Path, PathOwned},
    task::TaskIdentifier,
    virtual_file_system::{SynchronousDirectory, SynchronousFile, VirtualFileSystem},
};

/// Largest descriptor number a Preview 1 call can return (`i32::MAX`).
const MAXIMUM_DESCRIPTOR: u32 = i32::MAX as u32;

pub struct WasiContext {
    pub files: BTreeMap<u32, Descriptor>,
    pub next_fd: u32,
    pub arguments: Vec<String>,
    pub environment: Vec<(String, String)>,
    pub task: TaskIdentifier,
    /// Preopen names by descriptor. They follow their descriptor when it is renumbered.
    pub prestats: BTreeMap<u32, Prestat>,
    pub exit_code: Option<i32>,
}

impl WasiContext {
    /// Allocate a descriptor with the existing host grant.
    pub fn insert_file_system_item(&mut self, item: FileSystemItem) -> Option<u32> {
        self.insert_descriptor(item.into())
    }

    /// The number that `insert_descriptor` gives next, or `None` if no number
    /// below 2^31 is free. Preview 1 returns descriptors as signed 32-bit
    /// values. `path_open` checks this before it opens the path, so a full
    /// table never changes the file system (xila-project/applications#338).
    pub(crate) fn available_descriptor(&self) -> Option<u32> {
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
