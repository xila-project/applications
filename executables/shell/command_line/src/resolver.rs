//! Resolve external commands from an explicit path or from PATH.

use crate::error::{Error, Result};
use alloc::borrow::ToOwned;
use xila::{
    executable::{ExecutableContext, is_execute_allowed},
    file_system::{Kind, Path, PathOwned},
    io_error,
    task::TaskIdentifier,
    users::UserIdentifier,
};

pub(crate) const SEARCH_PATH_VARIABLE: &str = "PATH";

pub(crate) fn split_search_path(value: &str) -> impl Iterator<Item = &Path> {
    value
        .split(':')
        .map(Path::from_str)
        .filter(|path| path.is_absolute() && path.is_valid())
}

fn resolve_path_word(current_directory: &Path, path: &Path) -> Result<PathOwned> {
    if path.is_absolute() {
        Ok(path.to_owned())
    } else {
        current_directory.join(path).ok_or(Error::FailedToJoinPath)
    }
}

/// Check metadata without opening the executable. The loader verifies its
/// format and applicable launch permissions when starting it.
pub(crate) async fn check_executable(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    user: UserIdentifier,
    path: &Path,
) -> Result<()> {
    let statistics = context
        .virtual_file_system
        .get_statistics_for_task(task, &path)
        .await
        .map_err(|error| match error {
            io_error::Kind::NotFound
            | io_error::Kind::MissingPathComponent
            | io_error::Kind::MissingFinalEntry
            | io_error::Kind::NotADirectory => Error::CommandNotFound,
            io_error::Kind::PermissionDenied => Error::PermissionDenied,
            error => Error::FailedToGetMetadata(error),
        })?;
    if !matches!(statistics.kind, Kind::File | Kind::CharacterDevice) {
        return Err(Error::NotExecutable);
    }
    if !is_execute_allowed(context.users_manager, &statistics, user).await {
        return Err(Error::PermissionDenied);
    }
    Ok(())
}

/// Check one candidate per PATH entry. A later executable can satisfy a
/// lookup after a failed candidate. If none can run, report the first error
/// other than a missing candidate or a candidate of the wrong file kind.
pub(crate) async fn resolve(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    user: UserIdentifier,
    current_directory: &Path,
    command: &str,
    paths: &str,
) -> Result<PathOwned> {
    let command_path = Path::from_str(command);
    if !command_path.is_valid() {
        return Err(Error::InvalidPath);
    }
    if command.contains('/') {
        let candidate = resolve_path_word(current_directory, command_path)?;
        check_executable(context, task, user, &candidate).await?;
        return Ok(candidate);
    }
    if matches!(command, "" | "." | "..") {
        return Err(Error::CommandNotFound);
    }

    let mut failure = Error::CommandNotFound;
    for directory in split_search_path(paths) {
        let candidate = directory
            .join(command_path)
            .ok_or(Error::FailedToJoinPath)?;
        match check_executable(context, task, user, &candidate).await {
            Ok(()) => return Ok(candidate),
            Err(Error::CommandNotFound | Error::NotExecutable) => {}
            Err(error) if matches!(failure, Error::CommandNotFound) => failure = error,
            Err(_) => {}
        }
    }
    Err(failure)
}

/// Resolve a command using the user's task identity.
pub(crate) async fn resolve_for_task(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    current_directory: &Path,
    command: &str,
    paths: &str,
) -> Result<PathOwned> {
    let user = context
        .task_manager
        .get_user(task)
        .await
        .map_err(Error::FailedToGetTaskUser)?;
    resolve(context, task, user, current_directory, command, paths).await
}

#[cfg(test)]
mod tests {
    use super::{resolve, split_search_path};
    use crate::Error;
    testing_support::instantiate_global_allocator!();

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    use xila::task;
    use xila::{
        file_system::{AccessFlags, CreateFlags, Flags, Path, Permissions},
        virtual_file_system::{Directory, File},
    };

    async fn create_file(
        context: &'static xila::executable::ExecutableContext,
        path: &str,
        permissions: Permissions,
    ) {
        let virtual_file_system = &context.virtual_file_system;
        let task = context.task_manager.get_current_task_identifier().await;

        let file = File::open(
            virtual_file_system,
            task,
            Path::from_str(path),
            Flags::new(AccessFlags::Write, Some(CreateFlags::Create), None),
        )
        .await
        .unwrap();

        file.close(virtual_file_system).await.unwrap();
        virtual_file_system
            .set_permissions(task, Path::from_str(path), permissions)
            .await
            .unwrap();
    }

    async fn create_executable(context: &'static xila::executable::ExecutableContext, path: &str) {
        create_file(context, path, Permissions::EXECUTABLE).await;
    }

    async fn create_directory(context: &'static xila::executable::ExecutableContext, path: &str) {
        let virtual_file_system = &context.virtual_file_system;
        let task = context.task_manager.get_current_task_identifier().await;

        Directory::create(virtual_file_system, task, Path::from_str(path))
            .await
            .unwrap();
    }

    async fn resolve_in(
        context: &'static xila::executable::ExecutableContext,
        command: &str,
        paths: &str,
    ) -> crate::Result<xila::file_system::PathOwned> {
        let task = context.task_manager.get_current_task_identifier().await;
        let user = context.task_manager.get_user(task).await.unwrap();
        resolve(context, task, user, Path::from_str("/"), command, paths).await
    }

    #[test]
    fn split_search_path_drops_empty_and_invalid_entries() {
        let entries: alloc::vec::Vec<&Path> =
            split_search_path(":/a::relative:/bad path:/b:").collect();
        let names: alloc::vec::Vec<&str> = entries.iter().map(|path| path.as_str()).collect();
        assert_eq!(names, ["/a", "/b"]);
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[task::test]
    async fn resolve_uses_path_words_directly_without_searching_the_search_path() {
        let standard = testing::initialize(false, false).await;
        let executable_context = standard.context;

        create_directory(executable_context, "/resolver_paths_word").await;
        create_executable(executable_context, "/resolver_paths_word/tool").await;
        create_directory(executable_context, "/resolver_paths_word/sub").await;
        create_executable(executable_context, "/resolver_paths_word/sub/tool").await;

        // An absolute word is not searched, even when a search-path entry holds the same name.
        let result = resolve_in(executable_context, "/abs/tool", "/resolver_paths_word").await;
        assert!(matches!(result, Err(Error::CommandNotFound)));
        let result = resolve_in(executable_context, "/resolver_paths_word/tool", "")
            .await
            .unwrap();
        assert_eq!(result.as_str(), "/resolver_paths_word/tool");

        let task = executable_context
            .task_manager
            .get_current_task_identifier()
            .await;
        let user = executable_context
            .task_manager
            .get_user(task)
            .await
            .unwrap();

        // A relative word containing `/` is joined to the current directory.
        let result = resolve(
            executable_context,
            task,
            user,
            Path::from_str("/resolver_paths_word"),
            "sub/tool",
            "",
        )
        .await
        .unwrap();
        assert_eq!(result.as_str(), "/resolver_paths_word/sub/tool");

        // A bare name is not resolved against the current directory: without
        // an implicit current-directory fallback, it is only searched in the
        // search path.
        let result = resolve(
            executable_context,
            task,
            user,
            Path::from_str("/resolver_paths_word"),
            "tool",
            "/elsewhere",
        )
        .await;
        assert!(matches!(result, Err(Error::CommandNotFound)));
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[task::test]
    async fn resolve_returns_path_from_later_search_directory() {
        let standard = testing::initialize(false, false).await;
        let executable_context = standard.context;

        create_directory(executable_context, "/resolver_test_a").await;
        create_directory(executable_context, "/resolver_test_b").await;
        create_executable(executable_context, "/resolver_test_b/hello").await;

        let result = resolve_in(
            executable_context,
            "hello",
            "/resolver_test_a:/resolver_test_b",
        )
        .await
        .unwrap();

        assert_eq!(result.as_str(), "/resolver_test_b/hello");
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[task::test]
    async fn resolve_prefers_first_matching_directory() {
        let standard = testing::initialize(false, false).await;
        let executable_context = standard.context;

        create_directory(executable_context, "/resolver_test_first").await;
        create_directory(executable_context, "/resolver_test_second").await;
        create_executable(executable_context, "/resolver_test_first/tool").await;
        create_executable(executable_context, "/resolver_test_second/tool").await;

        let result = resolve_in(
            executable_context,
            "tool",
            "/resolver_test_first:/resolver_test_second",
        )
        .await
        .unwrap();

        assert_eq!(result.as_str(), "/resolver_test_first/tool");
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[task::test]
    async fn resolve_returns_command_not_found_for_unknown_command() {
        let standard = testing::initialize(false, false).await;
        let executable_context = standard.context;

        create_directory(executable_context, "/resolver_test_empty").await;

        // Also when every search-path entry is missing.
        for paths in ["/resolver_test_empty", "/resolver_test_missing", ""] {
            let result = resolve_in(executable_context, "missing_command", paths).await;
            assert!(matches!(result, Err(Error::CommandNotFound)));
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[task::test]
    async fn resolve_rejects_command_tokens_that_are_not_plain_names() {
        let standard = testing::initialize(false, false).await;
        let executable_context = standard.context;

        for command in ["", ".", ".."] {
            let result = resolve_in(executable_context, command, "/").await;
            assert!(
                matches!(result, Err(Error::CommandNotFound)),
                "command {command:?} must be rejected"
            );
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[task::test]
    async fn resolve_skips_a_directory_matching_the_command_in_an_earlier_search_directory() {
        let standard = testing::initialize(false, false).await;
        let executable_context = standard.context;

        create_directory(executable_context, "/resolver_shadow").await;
        // A directory with the command's name must not shadow the executable.
        create_directory(executable_context, "/resolver_shadow/tool").await;
        create_directory(executable_context, "/resolver_real").await;
        create_executable(executable_context, "/resolver_real/tool").await;

        let result = resolve_in(
            executable_context,
            "tool",
            "/resolver_shadow:/resolver_real",
        )
        .await
        .unwrap();

        assert_eq!(result.as_str(), "/resolver_real/tool");
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[task::test]
    async fn resolve_skips_a_non_executable_match_and_falls_back_to_a_later_entry() {
        let standard = testing::initialize(false, false).await;
        let executable_context = standard.context;

        create_directory(executable_context, "/resolver_plain").await;
        create_directory(executable_context, "/resolver_executable").await;
        // A regular file without the execute permission does not shadow the
        // executable of the same name in a later entry.
        create_file(
            executable_context,
            "/resolver_plain/tool",
            Permissions::FILE_DEFAULT,
        )
        .await;
        create_executable(executable_context, "/resolver_executable/tool").await;

        let result = resolve_in(
            executable_context,
            "tool",
            "/resolver_plain:/resolver_executable",
        )
        .await
        .unwrap();

        assert_eq!(result.as_str(), "/resolver_executable/tool");
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[task::test]
    async fn resolve_reports_permission_denied_when_only_non_executable_matches_exist() {
        let standard = testing::initialize(false, false).await;
        let executable_context = standard.context;

        create_directory(executable_context, "/resolver_denied").await;
        create_file(
            executable_context,
            "/resolver_denied/tool",
            Permissions::FILE_DEFAULT,
        )
        .await;

        let result = resolve_in(executable_context, "tool", "/resolver_denied").await;

        assert!(matches!(result, Err(Error::PermissionDenied)));
    }

    struct Mounted;
    impl xila::executable::ExecutableTrait for Mounted {
        fn main(
            _: xila::executable::Standard<'static>,
            _: alloc::vec::Vec<alloc::string::String>,
        ) -> xila::executable::MainFuture {
            alloc::boxed::Box::pin(async { Ok(()) })
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[task::test]
    async fn resolve_skips_empty_and_invalid_segments_and_resolves_a_mounted_executable() {
        let standard = testing::initialize(false, false).await;
        let executable_context = standard.context;
        let task = executable_context
            .task_manager
            .get_current_task_identifier()
            .await;

        create_directory(executable_context, "/resolver_mounted").await;
        xila::executable::mount_executables!(
            executable_context,
            executable_context.virtual_file_system,
            task,
            &[(&"/resolver_mounted/package", Mounted)]
        )
        .await
        .unwrap();

        let user = executable_context
            .task_manager
            .get_user(task)
            .await
            .unwrap();
        let result = resolve(
            executable_context,
            task,
            user,
            Path::from_str("/"),
            "package",
            ":/bad path:/resolver_mounted",
        )
        .await
        .unwrap();

        assert_eq!(result.as_str(), "/resolver_mounted/package");

        // `mount_executables!` mounts a character device, which stays resolvable.
        let statistics = executable_context
            .virtual_file_system
            .get_statistics(&"/resolver_mounted/package")
            .await
            .unwrap();
        assert_eq!(statistics.kind, xila::file_system::Kind::CharacterDevice);
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    #[task::test]
    async fn resolve_uses_the_search_path_it_is_given_on_each_call() {
        let standard = testing::initialize(false, false).await;
        let executable_context = standard.context;

        create_directory(executable_context, "/resolver_change_a").await;
        create_directory(executable_context, "/resolver_change_b").await;
        create_executable(executable_context, "/resolver_change_a/tool").await;
        create_executable(executable_context, "/resolver_change_b/tool").await;

        // The same command resolves differently when the search path changes.
        let first = resolve_in(executable_context, "tool", "/resolver_change_a")
            .await
            .unwrap();
        assert_eq!(first.as_str(), "/resolver_change_a/tool");
        let second = resolve_in(executable_context, "tool", "/resolver_change_b")
            .await
            .unwrap();
        assert_eq!(second.as_str(), "/resolver_change_b/tool");
        let gone = resolve_in(executable_context, "tool", "/resolver_missing").await;
        assert!(matches!(gone, Err(Error::CommandNotFound)));
    }
}
