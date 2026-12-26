//! The choice to lock the session after the screen turned off (Cargo feature
//! `session-lock`).
//!
//! The choice belongs to the user. A file in the home directory holds it: the
//! lock is on when the file exists. The graphical shell reads it each time the
//! screen turns off.

use alloc::vec::Vec;
use xila::{
    authentication,
    executable::ExecutableContext,
    file_system::PathOwned,
    io_error::{Kind, Result},
    log::warning,
    task::TaskIdentifier,
    users::UserIdentifier,
    virtual_file_system::File,
};

const FILE_NAME: &str = ".session_lock";

async fn path(context: &ExecutableContext, task: TaskIdentifier) -> Result<PathOwned> {
    let user = context.task_manager.get_user(task)?;
    context
        .virtual_file_system
        .get_user_home(user)
        .await?
        .append(FILE_NAME)
        .ok_or(Kind::InvalidPath)
}

/// Whether the user of `task` selected the lock. An error other than a file that
/// does not exist locks the session, because the choice is not known.
pub async fn session_lock_is_enabled(context: &ExecutableContext, task: TaskIdentifier) -> bool {
    let result = match path(context, task).await {
        Ok(path) => context.virtual_file_system.get_statistics(&path).await,
        Err(error) => Err(error),
    };
    match result {
        Ok(_) => true,
        Err(Kind::NotFound) => false,
        Err(error) => {
            warning!("Could not read the choice of the session lock: {}", error);
            true
        }
    }
}

/// Why [`set_session_lock`] did not store the choice.
#[derive(Debug)]
pub enum SessionLockError {
    /// The account has no password that could open the session.
    PasswordNotSet,
    Storage(Kind),
}

impl From<Kind> for SessionLockError {
    fn from(error: Kind) -> Self {
        Self::Storage(error)
    }
}

/// Whether the account of `user` has a password. Only root reads the record.
async fn has_password(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    user: UserIdentifier,
) -> Result<bool> {
    let name = context.users_manager.get_user_name(user)?;
    shell_authentication::run_as_root(
        context.task_manager,
        task,
        "Session lock",
        move |task| async move {
            let context = authentication::Context {
                virtual_file_system: context.virtual_file_system,
                task_manager: context.task_manager,
                users_manager: context.users_manager,
                task,
            };
            authentication::user::read_user_file(&context, &mut Vec::new(), &name)
                .await
                .map(|record| !record.has_no_password())
                .ok()
        },
    )
    .await
    .flatten()
    .ok_or(Kind::PermissionDenied)
}

/// Store the choice of the user of `task`. An account without a password
/// cannot select the lock.
pub async fn set_session_lock(
    context: &'static ExecutableContext,
    task: TaskIdentifier,
    enabled: bool,
) -> core::result::Result<(), SessionLockError> {
    let path = path(context, task).await?;
    let file_system = context.virtual_file_system;
    if enabled {
        let user = context.task_manager.get_user(task).map_err(Kind::from)?;
        if !has_password(context, task, user).await? {
            return Err(SessionLockError::PasswordNotSet);
        }
        file_system.ensure_user_home(task, user).await?;
        File::write_to_path(file_system, task, &path, b"on").await?;
    } else {
        match file_system.remove(task, &path).await {
            Ok(()) | Err(Kind::NotFound) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}
