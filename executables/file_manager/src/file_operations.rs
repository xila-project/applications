use alloc::string::String;
use embassy_futures::yield_now;
use xila::{
    file_system::{Path, Size},
    io_error::{self, Result},
    task::TaskIdentifier,
    virtual_file_system::VirtualFileSystem,
};

const MAX_PATH: usize = 1023;

pub(super) struct Files<'a>(pub &'a VirtualFileSystem, pub TaskIdentifier);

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
            .rename_exclusive(
                self.1,
                &Path::from_str(source),
                &Path::from_str(&destination),
            )
            .await
    }

    pub async fn delete(&self, mut path: String) -> Result<()> {
        let root_length = path.len();
        loop {
            // Let the screen refresh during a large tree.
            yield_now().await;
            match self.0.remove(self.1, Path::from_str(&path)).await {
                Ok(()) if path.len() == root_length => return Ok(()),
                Ok(()) => path.truncate(split(&path).0.len()),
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
}

#[cfg(all(
    test,
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
mod tests {
    use super::*;
    use xila::file_system::{MemoryDevice, Permissions};
    use xila::{task, virtual_file_system::File};

    #[task::test]
    async fn renames_and_removes_nested_entries() {
        let context = testing::initialize(false, false).await.context;
        let vfs = context.virtual_file_system;
        let task = context.task_manager.get_current_task_identifier().await;
        let files = Files(vfs, task);
        for path in ["/tree", "/tree/branch", "/external"] {
            vfs.create_directory(task, &path).await.unwrap();
        }
        File::write_to_path(vfs, task, "/tree/branch/data", b"first entry")
            .await
            .unwrap();
        File::write_to_path(vfs, task, "/tree/other", b"second entry")
            .await
            .unwrap();
        vfs.create_symlink(
            task,
            Path::from_str("/external"),
            Path::from_str("/tree/reference"),
        )
        .await
        .unwrap();
        let external = little_fs::FileSystem::new_format(
            MemoryDevice::<512>::new_static(1024 * 512),
            little_fs::Options::new(256),
        )
        .unwrap();
        vfs.mount_file_system(external, "/external", task)
            .await
            .unwrap();

        assert_eq!(
            files.rename("/tree/other", "branch").await,
            Err(io_error::Kind::AlreadyExists)
        );
        assert_eq!(
            files.rename("/tree/other", "../escape").await,
            Err(io_error::Kind::InvalidPath)
        );
        files.rename("/tree", "renamed").await.unwrap();

        assert_eq!(
            files.delete(String::from("/external")).await,
            Err(io_error::Kind::ResourceBusy)
        );
        files.delete(String::from("/renamed")).await.unwrap();
        for (path, exists) in [("/renamed", false), ("/external", true)] {
            let result = vfs
                .get_link_statistics_for_task(task, &Path::from_str(path))
                .await;
            assert_eq!(result.is_ok(), exists, "{path}");
        }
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
        let user = context
            .users_manager
            .get_user_identifier("administrator")
            .await
            .unwrap();
        context.task_manager.set_user(task, user).unwrap();

        let files = Files(vfs, task);
        assert_eq!(
            files.delete(String::from("/protected/item")).await,
            Err(io_error::Kind::PermissionDenied)
        );
        assert_eq!(
            files.rename("/protected/item", "other").await,
            Err(io_error::Kind::PermissionDenied)
        );
    }
}
