use alloc::{string::String, vec, vec::Vec};
use core::cell::Cell;
use embassy_futures::yield_now;
use xila::{
    file_system::{AccessFlags, CreateFlags, Flags, Kind, Path, Permissions, Size},
    io_error::{self, Result},
    task::TaskIdentifier,
    virtual_file_system::VirtualFileSystem,
};

use crate::Error;

const MAX_PATH: usize = 1023;
const COPY_BUFFER_SIZE: usize = 1024;
const PRIVATE_DIRECTORY: Permissions = match Permissions::from_octal(0o700) {
    Some(permissions) => permissions,
    None => unreachable!(),
};

/// The part of an operation that runs.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Stage {
    /// The action that the user selected.
    #[default]
    Action,
    /// A move across file systems removes its source after the complete copy.
    RemoveSource,
    /// A copy that failed removes what it created. This stage does not stop.
    Cleanup,
}

/// The state that a long operation shares with the dialog that shows it. The counters only grow.
#[derive(Default)]
pub(super) struct Progress {
    /// The user asked to stop.
    pub cancelled: Cell<bool>,
    pub stage: Cell<Stage>,
    /// Complete entries of the copy.
    pub copied: Cell<u32>,
    /// Bytes that the copy wrote.
    pub bytes: Cell<u64>,
    /// Entries that a deletion, or a later stage of a copy or a move, removed.
    pub removed: Cell<u32>,
}

impl Progress {
    fn count(counter: &Cell<u32>) {
        counter.set(counter.get() + 1);
    }

    /// Let other tasks and the dialog run, then stop a cancelled operation.
    async fn step(&self) -> Result<()> {
        yield_now().await;
        if self.cancelled.get() && self.stage.get() != Stage::Cleanup {
            return Err(io_error::Kind::Interrupted);
        }
        Ok(())
    }

    /// The entries that the present stage copied or removed.
    pub fn items(&self) -> u32 {
        match self.stage.get() {
            // A copy removes nothing in this stage, and a deletion copies nothing.
            Stage::Action => self.copied.get() + self.removed.get(),
            Stage::RemoveSource | Stage::Cleanup => self.removed.get(),
        }
    }

    /// Whether `error` comes from the cancellation.
    pub fn stopped(&self, error: io_error::Kind) -> bool {
        self.cancelled.get() && error == io_error::Kind::Interrupted
    }
}

pub(super) struct Files<'a>(
    pub &'a VirtualFileSystem,
    pub TaskIdentifier,
    pub &'a Progress,
);

pub(super) fn split(path: &str) -> (&str, &str) {
    let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
    (if parent.is_empty() { "/" } else { parent }, name)
}

fn append(path: &mut String, name: &str) -> Result<()> {
    if name.is_empty() || matches!(name, "." | "..") || name.contains(['/', '\0']) {
        return Err(io_error::Kind::InvalidPath);
    }
    let separator = usize::from(!path.ends_with('/'));
    if path.len() + separator + name.len() > MAX_PATH {
        return Err(io_error::Kind::NameTooLong);
    }
    if separator != 0 {
        path.push('/');
    }
    path.push_str(name);
    Ok(())
}

impl Files<'_> {
    pub async fn rename(&self, source: &str, name: &str) -> Result<()> {
        let (parent, old_name) = split(source);
        if name == old_name {
            return Ok(());
        }
        let mut destination = String::from(parent);
        append(&mut destination, name)?;
        self.0
            .rename_exclusive(self.1, &source, &destination.as_str())
            .await
    }

    pub async fn delete(&self, mut path: String) -> Result<()> {
        let root_length = path.len();
        loop {
            self.2.step().await?;
            match self.0.remove(self.1, Path::from_str(&path)).await {
                Ok(()) => {
                    Progress::count(&self.2.removed);
                    if path.len() == root_length {
                        return Ok(());
                    }
                    path.truncate(split(&path).0.len());
                }
                Err(io_error::Kind::DirectoryNotEmpty) => {
                    // Try removal before descending. The VFS rejects removal
                    // of a mount or its ancestors before it checks emptiness.
                    let name = self
                        .read_child(&path, &mut 0)
                        .await?
                        .ok_or(io_error::Kind::DirectoryNotEmpty)?;
                    append(&mut path, &name)?;
                }
                Err(error) => return Err(error),
            }
        }
    }

    pub async fn transfer(
        &self,
        source: &str,
        target: &str,
        move_entry: bool,
    ) -> crate::Result<()> {
        let (parent, name) = split(source);
        let mut source = self
            .0
            .resolve_directory_root(self.1, Path::from_str(parent))
            .await?
            .as_str()
            .into();
        append(&mut source, name)?;
        let directory = self
            .0
            .resolve_directory_root(self.1, Path::from_str(target))
            .await?;
        let mut destination = String::from(directory.as_str());
        append(&mut destination, name)?;
        // Checked before the copy, which must not remove an existing destination.
        if source == destination {
            return if move_entry {
                Ok(())
            } else {
                Err(io_error::Kind::AlreadyExists.into())
            };
        }
        if destination
            .strip_prefix(&source)
            .is_some_and(|suffix| suffix.starts_with('/'))
        {
            return Err(io_error::Kind::InvalidArgument.into());
        }

        if move_entry {
            // The rename also refuses a source that holds a mount point, so
            // that such a source is never copied.
            match self
                .0
                .rename_exclusive(self.1, &source.as_str(), &destination.as_str())
                .await
            {
                Err(io_error::Kind::CrossDevice) => {}
                result => return Ok(result?),
            }
        }

        let mut created = false;
        if let Err(error) = self.copy_tree(&source, &destination, &mut created).await {
            if created {
                self.2.stage.set(Stage::Cleanup);
                if self.delete(destination).await.is_err() {
                    return Err(Error::CopyRemains(error));
                }
            }
            return Err(if self.2.stopped(error) {
                Error::CopyCancelled
            } else {
                error.into()
            });
        }
        if move_entry {
            self.2.stage.set(Stage::RemoveSource);
            self.delete(source).await.map_err(Error::SourceRemains)?;
        }
        Ok(())
    }

    async fn read_child(&self, path: &str, position: &mut Size) -> Result<Option<String>> {
        let mut directory = self
            .0
            .open_directory_with_lookup(self.1, &path, false)
            .await?;
        let child: Result<Option<String>> = async {
            directory.set_position(*position).await?;
            while let Some(entry) = directory.read().await? {
                if !matches!(entry.name.as_str(), "." | "..") {
                    *position = directory.get_position().await?;
                    return Ok(Some(entry.name.as_str().into()));
                }
            }
            Ok(None)
        }
        .await;
        let closed = directory.close(self.0).await;
        let child = child?;
        closed?;
        Ok(child)
    }

    async fn copy_tree(&self, source: &str, destination: &str, created: &mut bool) -> Result<()> {
        let mut source = String::from(source);
        let mut destination = String::from(destination);
        let mut positions = Vec::new();
        let mut buffer = vec![0; COPY_BUFFER_SIZE];

        loop {
            self.2.step().await?;
            let from = Path::from_str(&source);
            let to = Path::from_str(&destination);
            let statistics = self.0.get_link_statistics_for_task(self.1, &from).await?;
            match statistics.kind {
                Kind::Directory => {
                    self.0
                        .create_directory_with_permissions(self.1, &to, PRIVATE_DIRECTORY)
                        .await?;
                    positions.push(0);
                }
                Kind::File => {
                    self.copy_file(from, to, statistics.permissions, &mut buffer, created)
                        .await?
                }
                // Symbolic links are not copied: the code costs 4.7 kB of flash.
                _ => return Err(io_error::Kind::Unsupported),
            }

            *created = true;
            // A directory counts below, when its content is complete.
            if statistics.kind != Kind::Directory {
                Progress::count(&self.2.copied);
            }

            // Keep one directory cursor per ancestor and one open directory.
            // MAX_PATH bounds the depth, independent of the number of entries.
            if statistics.kind != Kind::Directory && !positions.is_empty() {
                source.truncate(split(&source).0.len());
                destination.truncate(split(&destination).0.len());
            }
            loop {
                let Some(position) = positions.last_mut() else {
                    return Ok(());
                };
                if let Some(name) = self.read_child(&source, position).await? {
                    append(&mut source, &name)?;
                    append(&mut destination, &name)?;
                    break;
                }
                positions.pop();
                // A new directory is private until its content is complete.
                let permissions = self
                    .0
                    .get_link_statistics_for_task(self.1, &source.as_str())
                    .await?
                    .permissions;
                self.0
                    .set_permissions(self.1, destination.as_str(), permissions)
                    .await?;
                Progress::count(&self.2.copied);
                source.truncate(split(&source).0.len());
                destination.truncate(split(&destination).0.len());
            }
        }
    }

    async fn copy_file(
        &self,
        source: &Path,
        destination: &Path,
        permissions: Permissions,
        buffer: &mut [u8],
        created: &mut bool,
    ) -> Result<()> {
        let mut opened = false;
        // The block holds the two files and closes them when it ends. The future of the removal
        // is large, and it then shares its memory with the files.
        let result: Result<()> = async {
            let mut input = self
                .0
                .open_with_lookup(&source, AccessFlags::Read.into(), self.1, false)
                .await?;
            if input.get_statistics().await?.kind != Kind::File {
                return Err(io_error::Kind::Unsupported);
            }
            let mut output = self
                .0
                .open_with_permissions(
                    &destination,
                    Flags::new(
                        AccessFlags::Write,
                        Some(CreateFlags::CREATE_EXCLUSIVE),
                        None,
                    ),
                    self.1,
                    permissions,
                )
                .await?;
            opened = true;
            loop {
                self.2.step().await?;
                let size = input.read(buffer).await?;
                if size == 0 {
                    break;
                }
                let mut remaining = &buffer[..size];
                while !remaining.is_empty() {
                    let written = output.write(remaining).await?;
                    if written == 0 {
                        return Err(io_error::Kind::WriteZero);
                    }
                    remaining = &remaining[written..];
                }
                self.2.bytes.set(self.2.bytes.get() + size as u64);
            }
            output.flush().await?;
            output.close(self.0).await?;
            input.close(self.0).await
        }
        .await;
        // A part of a file must not look complete. When the removal fails, the caller removes
        // the tree again and reports what remains.
        if result.is_err() && opened {
            self.2.stage.set(Stage::Cleanup);
            match self.0.remove(self.1, destination).await {
                Ok(()) => Progress::count(&self.2.removed),
                Err(_) => *created = true,
            }
        }
        result
    }
}

#[cfg(all(
    test,
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
mod tests {
    use super::*;
    use embassy_futures::select::{Either, select};
    use xila::file_system::MemoryDevice;
    use xila::{task, virtual_file_system::File};

    #[task::test]
    async fn copies_moves_and_removes_nested_entries() {
        let context = testing::initialize(false, false).await.context;
        let vfs = context.virtual_file_system;
        let task = context.task_manager.get_current_task_identifier().await;
        let progress = Progress::default();
        let files = Files(vfs, task, &progress);
        for path in ["/tree", "/tree/branch", "/target", "/external"] {
            vfs.create_directory(task, &path).await.unwrap();
        }
        let shared = Permissions::from_octal(0o755).unwrap();
        vfs.set_permissions(task, "/tree/branch", shared)
            .await
            .unwrap();
        let bytes = vec![63; COPY_BUFFER_SIZE * 3 + 17];
        File::write_to_path(vfs, task, "/tree/branch/data", &bytes)
            .await
            .unwrap();
        File::write_to_path(vfs, task, "/tree/other", b"second entry")
            .await
            .unwrap();
        assert!(matches!(
            files.transfer("/tree", "/tree/branch", false).await,
            Err(Error::FileSystem(io_error::Kind::InvalidArgument))
        ));
        let mut actual = Vec::new();
        files.transfer("/tree", "/target", false).await.unwrap();
        assert!(matches!(
            files.transfer("/tree", "/target", false).await,
            Err(Error::FileSystem(io_error::Kind::AlreadyExists))
        ));
        File::read_from_path(vfs, task, "/target/tree/branch/data", &mut actual)
            .await
            .unwrap();
        assert_eq!(actual, bytes);
        File::read_from_path(vfs, task, "/target/tree/other", &mut actual)
            .await
            .unwrap();
        assert_eq!(actual, b"second entry");
        assert_eq!(
            vfs.get_link_statistics_for_task(task, &Path::from_str("/target/tree/branch"))
                .await
                .unwrap()
                .permissions,
            shared
        );
        // A rename keeps a symbolic link.
        vfs.create_symlink(
            task,
            Path::from_str("branch/data"),
            Path::from_str("/target/tree/reference"),
        )
        .await
        .unwrap();
        files.rename("/target/tree", "renamed").await.unwrap();
        assert_eq!(
            files.rename("/target/renamed", "../escape").await,
            Err(io_error::Kind::InvalidPath)
        );
        files.transfer("/target/renamed", "/", true).await.unwrap();
        let external = little_fs::FileSystem::new_format(
            MemoryDevice::<512>::new_static(1024 * 512),
            little_fs::Options::new(256),
        )
        .unwrap();
        vfs.mount_file_system(external, "/external", task)
            .await
            .unwrap();
        // A move to another file system does not copy the content of a mount.
        vfs.create_directory(task, &"/renamed/mounted")
            .await
            .unwrap();
        let mounted = little_fs::FileSystem::new_format(
            MemoryDevice::<512>::new_static(1024 * 512),
            little_fs::Options::new(256),
        )
        .unwrap();
        vfs.mount_file_system(mounted, "/renamed/mounted", task)
            .await
            .unwrap();
        assert!(matches!(
            files.transfer("/renamed", "/external", true).await,
            Err(Error::FileSystem(io_error::Kind::ResourceBusy))
        ));
        assert_eq!(
            vfs.get_link_statistics_for_task(task, &Path::from_str("/external/renamed"))
                .await,
            Err(io_error::Kind::NotFound)
        );
        vfs.unmount("/renamed/mounted", false).await.unwrap();
        // A copy to another file system refuses the link and leaves nothing.
        assert!(matches!(
            files.transfer("/renamed", "/external", true).await,
            Err(Error::FileSystem(io_error::Kind::Unsupported))
        ));
        assert_eq!(
            vfs.get_link_statistics_for_task(task, &Path::from_str("/external/renamed"))
                .await,
            Err(io_error::Kind::NotFound)
        );
        files
            .delete(String::from("/renamed/reference"))
            .await
            .unwrap();
        files.transfer("/renamed", "/external", true).await.unwrap();
        assert_eq!(
            vfs.get_link_statistics_for_task(task, &Path::from_str("/renamed"))
                .await,
            Err(io_error::Kind::NotFound)
        );
        File::read_from_path(vfs, task, "/external/renamed/branch/data", &mut actual)
            .await
            .unwrap();
        assert_eq!(actual, bytes);

        assert_eq!(
            files.delete(String::from("/external")).await,
            Err(io_error::Kind::ResourceBusy)
        );
        files
            .delete(String::from("/external/renamed"))
            .await
            .unwrap();
        files.delete(String::from("/tree")).await.unwrap();
    }

    #[task::test]
    async fn removes_a_partial_copy_after_an_error() {
        let context = testing::initialize(false, false).await.context;
        let vfs = context.virtual_file_system;
        let task = context.task_manager.get_current_task_identifier().await;
        for path in ["/tree", "/target", "/locked", "/locked/branch"] {
            vfs.create_directory(task, &path).await.unwrap();
        }
        for path in [
            "/tree/readable",
            "/tree/secret",
            "/locked/branch/data",
            "/locked/secret",
        ] {
            File::write_to_path(vfs, task, path, b"data").await.unwrap();
        }
        for path in ["/tree/secret", "/locked/secret"] {
            vfs.set_permissions(task, path, Permissions::from_octal(0).unwrap())
                .await
                .unwrap();
        }
        // The copy of a read-only directory cannot be emptied again.
        vfs.set_permissions(
            task,
            "/locked/branch",
            Permissions::from_octal(0o555).unwrap(),
        )
        .await
        .unwrap();
        vfs.set_permissions(task, "/target", Permissions::from_octal(0o777).unwrap())
            .await
            .unwrap();
        let user = context
            .users_manager
            .get_user_identifier("administrator")
            .unwrap();
        context.task_manager.set_user(task, user).unwrap();

        assert!(matches!(
            Files(vfs, task, &Progress::default())
                .transfer("/tree", "/target", false)
                .await,
            Err(Error::FileSystem(io_error::Kind::PermissionDenied))
        ));
        assert_eq!(
            vfs.get_link_statistics_for_task(task, &Path::from_str("/target/tree"))
                .await,
            Err(io_error::Kind::NotFound)
        );
        assert!(matches!(
            Files(vfs, task, &Progress::default())
                .transfer("/locked", "/target", false)
                .await,
            Err(Error::CopyRemains(io_error::Kind::PermissionDenied))
        ));
        vfs.get_link_statistics_for_task(task, &Path::from_str("/target/locked/branch/data"))
            .await
            .unwrap();
    }

    #[task::test]
    async fn denies_deletion_and_rename_in_a_protected_directory() {
        let context = testing::initialize(false, false).await.context;
        let vfs = context.virtual_file_system;
        let task = context.task_manager.get_current_task_identifier().await;
        vfs.create_directory_with_permissions(
            task,
            &"/protected",
            Permissions::from_octal(0o755).unwrap(),
        )
        .await
        .unwrap();
        File::write_to_path(vfs, task, "/protected/item", b"data")
            .await
            .unwrap();
        vfs.create_directory(task, &"/external").await.unwrap();
        let external = little_fs::FileSystem::new_format(
            MemoryDevice::<512>::new_static(1024 * 512),
            little_fs::Options::new(256),
        )
        .unwrap();
        vfs.mount_file_system(external, "/external", task)
            .await
            .unwrap();
        vfs.set_permissions(task, "/external", Permissions::from_octal(0o777).unwrap())
            .await
            .unwrap();
        let user = context
            .users_manager
            .get_user_identifier("administrator")
            .unwrap();
        context.task_manager.set_user(task, user).unwrap();

        let progress = Progress::default();
        let files = Files(vfs, task, &progress);
        assert_eq!(
            files.delete(String::from("/protected/item")).await,
            Err(io_error::Kind::PermissionDenied)
        );
        assert_eq!(
            files.rename("/protected/item", "other").await,
            Err(io_error::Kind::PermissionDenied)
        );
        assert!(matches!(
            files.transfer("/protected/item", "/external", true).await,
            Err(Error::SourceRemains(io_error::Kind::PermissionDenied))
        ));
        for path in ["/protected/item", "/external/item"] {
            vfs.get_link_statistics_for_task(task, &Path::from_str(path))
                .await
                .unwrap();
        }
    }

    /// Run `operation`, and cancel it when `started` becomes true.
    async fn cancel<T>(
        progress: &Progress,
        operation: impl Future<Output = T>,
        mut started: impl AsyncFnMut() -> bool,
    ) -> T {
        let canceller = async {
            while !started().await {
                yield_now().await;
            }
            progress.cancelled.set(true);
            core::future::pending::<()>().await
        };
        match select(operation, canceller).await {
            Either::First(result) => result,
            Either::Second(()) => unreachable!("the canceller does not end"),
        }
    }

    #[task::test]
    async fn a_cancelled_or_full_copy_leaves_no_part() {
        let context = testing::initialize(false, false).await.context;
        let vfs = context.virtual_file_system;
        let task = context.task_manager.get_current_task_identifier().await;
        for path in ["/tree", "/target", "/small"] {
            vfs.create_directory(task, &path).await.unwrap();
        }
        let bytes = vec![63; COPY_BUFFER_SIZE * 64];
        for path in ["/tree/first", "/tree/second"] {
            File::write_to_path(vfs, task, path, &bytes).await.unwrap();
        }
        let mut actual = Vec::new();
        let exists = async |path: &str| {
            vfs.get_link_statistics_for_task(task, &Path::from_str(path))
                .await
                .is_ok()
        };

        // A cancelled copy, and a cancelled move to the same place, keep the source only.
        let progress = Progress::default();
        let files = Files(vfs, task, &progress);
        let copy = files.transfer("/tree/first", "/target", false);
        assert!(matches!(
            cancel(&progress, copy, async || progress.bytes.get() > 0).await,
            Err(Error::CopyCancelled)
        ));
        assert!(progress.bytes.get() < bytes.len() as u64);
        assert_eq!(progress.copied.get(), 0);
        assert_eq!(progress.removed.get(), 1);
        assert_eq!(progress.stage.get(), Stage::Cleanup);
        assert!(!exists("/target/first").await);
        File::read_from_path(vfs, task, "/tree/first", &mut actual)
            .await
            .unwrap();
        assert_eq!(actual, bytes);

        let progress = Progress::default();
        let files = Files(vfs, task, &progress);
        let copy = files.transfer("/tree", "/target", false);
        assert!(matches!(
            cancel(&progress, copy, async || exists("/target/tree").await).await,
            Err(Error::CopyCancelled)
        ));
        assert!(!exists("/target/tree").await);

        // A full volume removes the copy too. The source stays.
        let small = little_fs::FileSystem::new_format(
            MemoryDevice::<512>::new_static(1024 * 96),
            little_fs::Options::new(256),
        )
        .unwrap();
        vfs.mount_file_system(small, "/small", task).await.unwrap();
        let progress = Progress::default();
        let files = Files(vfs, task, &progress);
        assert!(matches!(
            files.transfer("/tree", "/small", true).await,
            Err(Error::FileSystem(io_error::Kind::NoSpace))
        ));
        assert!(progress.bytes.get() > 0);
        // One file is complete. The directory is not: its second file has no space.
        assert_eq!(progress.copied.get(), 1);
        assert_eq!(progress.removed.get(), 3);
        assert_eq!(progress.stage.get(), Stage::Cleanup);
        assert!(!exists("/small/tree").await);
        for path in ["/tree/first", "/tree/second"] {
            File::read_from_path(vfs, task, path, &mut actual)
                .await
                .unwrap();
            assert_eq!(actual, bytes);
        }

        // A copy onto the parent of the source finds its own name and removes nothing.
        vfs.create_directory(task, &"/tree/tree").await.unwrap();
        assert!(matches!(
            files.transfer("/tree/tree", "/", false).await,
            Err(Error::FileSystem(io_error::Kind::AlreadyExists))
        ));
        assert!(exists("/tree/tree").await);

        // A cancelled deletion keeps the entries that it did not remove yet.
        let progress = Progress::default();
        let files = Files(vfs, task, &progress);
        let deletion = files.delete(String::from("/tree"));
        let result = cancel(&progress, deletion, async || progress.removed.get() > 0).await;
        assert_eq!(result, Err(io_error::Kind::Interrupted));
        assert_eq!(progress.removed.get(), 1);
        assert!(exists("/tree").await);
    }

    #[task::test]
    async fn a_move_counts_forward_and_a_cancelled_one_keeps_each_file() {
        let context = testing::initialize(false, false).await.context;
        let vfs = context.virtual_file_system;
        let task = context.task_manager.get_current_task_identifier().await;
        for path in ["/tree", "/external"] {
            vfs.create_directory(task, &path).await.unwrap();
        }
        let external = little_fs::FileSystem::new_format(
            MemoryDevice::<512>::new_static(1024 * 512),
            little_fs::Options::new(256),
        )
        .unwrap();
        vfs.mount_file_system(external, "/external", task)
            .await
            .unwrap();
        let bytes = vec![63; COPY_BUFFER_SIZE * 8];
        for path in ["/tree/first", "/tree/second"] {
            File::write_to_path(vfs, task, path, &bytes).await.unwrap();
        }

        let progress = Progress::default();
        let files = Files(vfs, task, &progress);
        let changes = Cell::new(0);
        let observer = async {
            let mut last = (0, 0, 0);
            loop {
                let now = (
                    progress.copied.get(),
                    progress.bytes.get(),
                    progress.removed.get(),
                );
                assert!(now.0 >= last.0 && now.1 >= last.1 && now.2 >= last.2);
                if now != last {
                    changes.set(changes.get() + 1);
                }
                last = now;
                yield_now().await;
            }
        };
        let transfer = files.transfer("/tree", "/external", true);
        assert!(matches!(
            select(transfer, observer).await,
            Either::First(Ok(()))
        ));
        // The observer sees the blocks one by one, not only the end of the operation.
        assert!(changes.get() > 8);
        assert_eq!(progress.stage.get(), Stage::RemoveSource);
        assert_eq!(progress.copied.get(), 3);
        assert_eq!(progress.bytes.get(), 2 * bytes.len() as u64);
        assert_eq!(progress.removed.get(), 3);

        // A move back that stops during the removal of its source keeps the complete copy.
        let progress = Progress::default();
        let files = Files(vfs, task, &progress);
        let transfer = files.transfer("/external/tree", "/", true);
        assert!(matches!(
            cancel(&progress, transfer, async || progress.removed.get() > 0).await,
            Err(Error::SourceRemains(io_error::Kind::Interrupted))
        ));
        assert_eq!(progress.removed.get(), 1);
        let mut actual = Vec::new();
        for path in ["/tree/first", "/tree/second"] {
            File::read_from_path(vfs, task, path, &mut actual)
                .await
                .unwrap();
            assert_eq!(actual, bytes);
        }
        vfs.get_link_statistics_for_task(task, &Path::from_str("/external/tree"))
            .await
            .unwrap();
    }
}
