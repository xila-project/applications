//! Sign-in of a host with frames.
//!
//! The login shell runs as root before the login, and starts the responder with
//! this identity. Before the sign-in, the rights thus come only from
//! [`Session::state`], and never from the identity of a task.

use super::{Failure, Session, is_privileged};
use alloc::{
    boxed::Box,
    string::{String, ToString},
};
use console_protocol::{
    FRAME_PREFIX, FailureCode, MAXIMUM_DATA, Message, Services, SessionState, VERSION,
};
use embedded_i18n::t;
use users::UserIdentifier;

impl Session<'_> {
    /// Whether the host has not signed in.
    pub(super) fn is_locked(&self) -> bool {
        matches!(
            self.state,
            SessionState::AccountRequired | SessionState::SignInRequired
        )
    }

    /// When the session ends without another request.
    pub(super) fn deadline(&self) -> embassy_time::Instant {
        task::deadline_after_nanoseconds(if self.signs_in && !self.is_locked() {
            super::SIGNED_IN_TIMEOUT_NANOSECONDS
        } else {
            super::IDLE_TIMEOUT_NANOSECONDS
        })
    }

    /// Whether the state of the session permits the request.
    pub(super) fn permits(&self, message: &Message<'_>) -> bool {
        let locked = self.is_locked();
        let disabled = self.state == SessionState::Disabled;
        match message {
            Message::Hello { .. } | Message::End => true,
            Message::Describe => !disabled,
            Message::Authenticate { .. } | Message::CreateFirstAccount { .. } => locked,
            Message::Enable => disabled,
            _ => !locked && !disabled,
        }
    }

    /// Answer `Hello` and the requests of the sign-in: change the state of the
    /// session, then send it.
    pub(super) async fn change_state(
        &mut self,
        message: Message<'_>,
    ) -> Result<Result<(), String>, Failure> {
        let standard = &*self.standard;
        let context = standard.context;
        let accounts = authentication::Context {
            virtual_file_system: context.virtual_file_system,
            task_manager: context.task_manager,
            users_manager: context.users_manager,
            task: self.task,
        };
        // The name of an account, and its user after a correct password.
        let account = match message {
            Message::Authenticate {
                user_name,
                password,
            } => {
                // In its own block, which exists only during the check.
                let result = Box::pin(shell_authentication::authenticate_host(
                    &accounts,
                    context.time_manager,
                    user_name,
                    password.0,
                ));
                // The answer does not show the reason.
                let user = result.await.ok_or_else(|| {
                    (
                        FailureCode::AuthenticationFailed,
                        String::from(t!("errors.authentication")),
                    )
                });
                Some((user_name, user))
            }
            Message::CreateFirstAccount {
                user_name,
                password,
            } => {
                // The login prompt cannot read such a password.
                if password.0.as_bytes().starts_with(FRAME_PREFIX)
                    || password.0.chars().any(char::is_control)
                {
                    return Err((
                        FailureCode::InvalidRequest,
                        String::from(t!("errors.password_characters")),
                    ));
                }
                // Core refuses this when an account exists, also when two
                // requests come at the same time.
                let result = Box::pin(authentication::user::create_first_user(
                    &accounts, user_name, password.0,
                ));
                let user = result
                    .await
                    .map_err(|error| (FailureCode::Failed, error.to_string()));
                Some((user_name, user))
            }
            Message::Enable => {
                // Only a member of the group `sudo` still has the root identity.
                if context.task_manager.get_user(self.task) != Ok(UserIdentifier::ROOT) {
                    return Err((
                        FailureCode::PermissionDenied,
                        String::from(t!("errors.privilege")),
                    ));
                }
                crate::update_marker(standard, self.task, crate::Service::Transfer, true)
                    .await
                    .map_err(|text| (FailureCode::Failed, text))?;
                self.state = SessionState::Privileged;
                None
            }
            // `Hello`. Another interface can create an account during the session.
            _ => {
                if self.is_locked() {
                    self.state = match authentication::has_accounts(&accounts).await {
                        Ok(false) => SessionState::AccountRequired,
                        _ => SessionState::SignInRequired,
                    };
                }
                None
            }
        };
        if let Some((user_name, user)) = account {
            let state = match user {
                Ok(user) => self.open(user).await,
                Err(failure) => Err(failure),
            };
            audit(user_name, state.as_ref().ok());
            self.state = state?;
        }
        Ok(self
            .send(&Message::Welcome {
                version: VERSION,
                state: self.state,
                maximum_data: MAXIMUM_DATA as u16,
                services: Services {
                    file_transfer: matches!(
                        self.state,
                        SessionState::Privileged | SessionState::Unprivileged
                    ),
                    #[cfg(feature = "development_debugging")]
                    debugging: self.debugging_allowed().await,
                    #[cfg(not(feature = "development_debugging"))]
                    debugging: false,
                },
            })
            .await)
    }

    /// Take the identity of `user`, and return the state of their session. A
    /// member of the group `sudo` keeps the root identity of the task. For
    /// another user, the task never becomes root again.
    async fn open(&self, user: UserIdentifier) -> Result<SessionState, Failure> {
        let context = self.standard.context;
        // The user cannot always read the directory of the marker.
        let enabled = crate::is_enabled(self.standard, self.task, crate::Service::Transfer).await;
        let privileged = is_privileged(context.users_manager, user).await;
        let target = if privileged {
            UserIdentifier::ROOT
        } else {
            user
        };
        self.take_identity(target).ok_or_else(|| {
            (
                FailureCode::Failed,
                String::from(t!("errors.session_state")),
            )
        })?;
        Ok(if !enabled {
            SessionState::Disabled
        } else if privileged {
            SessionState::Privileged
        } else {
            SessionState::Unprivileged
        })
    }

    /// Give the task the user, the group and the variables that `sudo` gives.
    /// [`None`] is an error. The task then has the identity from before, or no
    /// right of a group.
    fn take_identity(&self, user: UserIdentifier) -> Option<()> {
        let context = self.standard.context;
        let (users, tasks) = (context.users_manager, context.task_manager);
        let name = users.get_user_name(user).ok()?;
        let home = users.get_user_home(user).ok()?;
        let group = users.get_user_primary_group(user).ok()?;
        for (variable, value) in [("User", &name), ("HOME", &home)] {
            tasks
                .set_environment_variable(self.task, variable, value)
                .ok()?;
        }
        tasks.set_group(self.task, group).ok()?;
        tasks.set_user(self.task, user).ok()
    }
}

/// Write one line to the system log for a sign-in, as `sudo` does.
///
/// The console of the host can show this log. The line thus says no more than the
/// answer: not why a sign-in is refused, and not if the account exists. The host
/// selects the name. The protocol limits its length, and the escape removes the
/// control characters.
fn audit(user_name: &str, state: Option<&SessionState>) {
    let user_name = user_name.escape_debug();
    match state {
        Some(state) => {
            xila::log::information!("transfer: sign-in of \"{user_name}\": {state:?}");
        }
        None => xila::log::warning!("transfer: sign-in of \"{user_name}\": refused"),
    }
}
