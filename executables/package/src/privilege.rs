use alloc::{format, string::String};
use xila::{
    executable::ExecutableContext, internationalization::t, task::TaskIdentifier,
    users::UserIdentifier,
};

/// Require root before a command changes packages or repositories.
pub async fn require_root(context: &ExecutableContext, task: TaskIdentifier) -> Result<(), String> {
    let user = context
        .task_manager
        .get_user(task)
        .await
        .map_err(|error| format!("cannot determine the user: {error}"))?;
    if user == UserIdentifier::ROOT {
        Ok(())
    } else {
        Err(t!("errors.root_required").into())
    }
}
