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
use users::UserIdentifier;

impl Session<'_> {
    /// Whether the host has not signed in.
    pub(super) fn is_locked(&self) -> bool {
        matches!(
            self.state,
            SessionState::AccountRequired | SessionState::SignInRequired
        )
    }

    /// Whether the session has the rights of a user. Without the marker file, it
    /// has none.
    pub(super) fn has_rights(&self) -> bool {
        matches!(
            self.state,
            SessionState::Unprivileged | SessionState::Privileged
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
        match message {
            Message::Hello { .. } | Message::Describe | Message::End => true,
            Message::Authenticate { .. } | Message::CreateFirstAccount { .. } => self.is_locked(),
            Message::Enable => self.state == SessionState::Disabled,
            _ => self.has_rights(),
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
        // The user after a correct password, and the event for the log.
        let signed_in = match message {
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
                // Neither the answer nor the log shows the reason. The fixed time
                // of a refusal limits the number of these lines.
                let Some(user) = result.await else {
                    xila::log::warning!("transfer: sign-in refused");
                    return Err((
                        FailureCode::AuthenticationFailed,
                        String::from(t!("errors.authentication")),
                    ));
                };
                Some((user, "signed in"))
            }
            Message::CreateFirstAccount {
                user_name,
                password,
            } => {
                if !password.is_valid_for_new_account() {
                    return Err((
                        FailureCode::InvalidRequest,
                        String::from(t!("errors.password_characters")),
                    ));
                }
                // Core refuses this when an account exists, also when two
                // requests come at the same time. This refusal is fast and has no
                // line in the log: a host could remove the older lines with it.
                let result = Box::pin(authentication::user::create_first_user(
                    &accounts, user_name, password.0,
                ));
                let user = result.await.map_err(|error| {
                    let code = match error {
                        authentication::Error::InvalidUserName => FailureCode::InvalidRequest,
                        _ => FailureCode::Failed,
                    };
                    (code, error.to_string())
                })?;
                Some((user, "created the first account"))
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
        if let Some((user, event)) = signed_in {
            // The task of a member of `sudo` stays root, so the line has the
            // account that signed in. The console of the host can show the log:
            // the line has no text that the host sent.
            self.state = self.open(user).await?;
            let (user, state) = (user.as_u16(), self.state);
            xila::log::information!("transfer: user {user} {event}: {state:?}");
        }
        Ok(self
            .send(&Message::Welcome {
                version: VERSION,
                state: self.state,
                maximum_data: MAXIMUM_DATA as u16,
                services: Services {
                    file_transfer: self.has_rights(),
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
    /// [`None`] is an error. The task then is still root, and can already have the
    /// variables and the group of the user. The state of the session does not
    /// change, so the host gets no right.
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
