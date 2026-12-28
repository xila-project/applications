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
use console_protocol::{FailureCode, MAXIMUM_DATA, Message, Services, SessionState, VERSION};
use embedded_i18n::t;
use shell_authentication::LoginError;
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
        let user = match message {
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
                match result.await {
                    Ok(user) => Some(user),
                    Err(LoginError::Wait) => {
                        return Err((
                            FailureCode::RetryLater,
                            String::from(t!("errors.retry_later")),
                        ));
                    }
                    // The answer does not show the reason.
                    Err(LoginError::Authentication(_)) => {
                        return Err((
                            FailureCode::AuthenticationFailed,
                            String::from(t!("errors.authentication")),
                        ));
                    }
                }
            }
            Message::CreateFirstAccount {
                user_name,
                password,
            } => {
                // Nobody can type this character at a prompt.
                if password.0.chars().any(char::is_control) {
                    return Err((
                        FailureCode::InvalidRequest,
                        String::from(t!("errors.control_character")),
                    ));
                }
                // Core refuses this when an account exists, also when two
                // requests come at the same time.
                let result = Box::pin(authentication::user::create_first_user(
                    &accounts, user_name, password.0,
                ));
                match result.await {
                    Ok(user) => Some(user),
                    Err(error) => return Err((FailureCode::Failed, error.to_string())),
                }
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
        if let Some(user) = user {
            self.state = self.open(user).await?;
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
        if !privileged {
            let tasks = context.task_manager;
            let changed = context
                .users_manager
                .get_user_primary_group(user)
                .is_ok_and(|group| tasks.set_group(self.task, group).is_ok())
                && tasks.set_user(self.task, user).is_ok();
            if !changed {
                return Err((
                    FailureCode::Failed,
                    String::from(t!("errors.session_state")),
                ));
            }
        }
        Ok(if !enabled {
            SessionState::Disabled
        } else if privileged {
            SessionState::Privileged
        } else {
            SessionState::Unprivileged
        })
    }
}
