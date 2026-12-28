use crate::{Result, Shell, error::Error, execution::write_all};
use alloc::{format, string::String};
use shell_authentication::LoginError;
use xila::{
    authentication,
    file_system::character_device::{
        GET_TERMINAL_ATTRIBUTES, SET_TERMINAL_ATTRIBUTES, TerminalAttributes,
    },
    internationalization::t,
};

/// Whether `error` means that standard input has no terminal attributes.
///
/// A device or file that does not implement the control command reports
/// `Unsupported`; a file that is not a terminal at all reports
/// `InappropriateIoControl`.
const fn is_unsupported(error: xila::io_error::Kind) -> bool {
    matches!(
        error,
        xila::io_error::Kind::Unsupported | xila::io_error::Kind::InappropriateIoControl
    )
}

/// Longest login line in bytes, the same as for the passwords of `sudo`.
const LOGIN_LINE_CAPACITY: usize = crate::sudo::MAXIMUM_PASSWORD_BYTES;

/// Longest user name in bytes, the limit of a new account.
const NAME_LINE_CAPACITY: usize = 32;

/// A line of the login, overwritten when it is dropped.
///
/// Its buffer is allocated once, so the line never grows and no copy is left
/// behind by a reallocation.
struct SecretLine(String);

impl SecretLine {
    fn new() -> Self {
        Self(String::with_capacity(LOGIN_LINE_CAPACITY))
    }

    /// For a user name. A frame with a password can arrive in its place.
    fn for_name() -> Self {
        Self(String::with_capacity(NAME_LINE_CAPACITY))
    }
}

impl Drop for SecretLine {
    fn drop(&mut self) {
        wipe_text(&mut self.0);
    }
}

/// Overwrite the buffer of `text` and empty it.
fn wipe_text(text: &mut String) {
    // SAFETY: `wipe` leaves the buffer empty, which is valid UTF-8.
    crate::sudo::wipe(unsafe { text.as_mut_vec() });
}

#[cfg(feature = "console-management")]
mod console_management;

impl Shell {
    /// Read one line of UTF-8 text. Return `false` at the end of the input.
    ///
    /// Unlike `Standard::read_line`, a login prompt must stop at the end of the
    /// input and not retry a closed input (for example `docker run` without `-i`).
    /// A refused line is read to its end, so that the next prompt does not take
    /// the rest of a password as a user name, with echo on.
    ///
    /// The capacity of `buffer` limits the line, so that the buffer never grows.
    ///
    /// With `console-management`, a `Hello` of the console protocol gives
    /// [`Error::ConsoleManagement`], and each other frame is discarded. In the
    /// line of a name (`is_name`), a frame can follow other text.
    async fn read_login_line(&mut self, buffer: &mut String, is_name: bool) -> Result<bool> {
        #[cfg(not(feature = "console-management"))]
        let _ = is_name;
        buffer.clear();
        let mut refusal = None;
        let mut character = [0u8; 4];
        let mut length = 0;
        loop {
            let byte = &mut character[length];
            let count = self.read_input_byte(core::array::from_mut(byte)).await?;
            if matches!(count, None | Some(0)) {
                return refusal.map_or(Ok(false), Err);
            }
            if *byte == b'\n' {
                if length > 0 {
                    refusal.get_or_insert(Error::InvalidUtf8Input);
                }
                #[cfg(feature = "console-management")]
                {
                    if refusal.is_none()
                        && let Some(hello) = console_management::find_hello(buffer)
                    {
                        return Err(Error::ConsoleManagement(hello.into()));
                    }
                    if console_management::is_frame(buffer) {
                        wipe_text(buffer);
                        (refusal, length) = (None, 0);
                        continue;
                    }
                }
                return refusal.map_or(Ok(true), Err);
            }
            if refusal.is_some() {
                continue;
            }
            match core::str::from_utf8(&character[..=length]) {
                Ok(text) if buffer.len() + text.len() > buffer.capacity() => {
                    refusal = Some(Error::LineTooLong);
                }
                Ok(text) => {
                    buffer.push_str(text);
                    length = 0;
                    #[cfg(feature = "console-management")]
                    if is_name {
                        console_management::start_frame(buffer);
                    }
                }
                // The character is not complete.
                Err(error) if error.error_len().is_none() => length += 1,
                Err(_) => refusal = Some(Error::InvalidUtf8Input),
            }
        }
    }

    /// Read the password with terminal echo turned off.
    ///
    /// When standard input does not support terminal attributes (a host
    /// console, a pipe or a file: getting or setting them answers
    /// `UnsupportedOperation`), the password is read as before, without any
    /// message. Any other failure to turn echo off fails the authentication
    /// before the password is read, so it is never echoed by mistake.
    ///
    /// The previous terminal attributes are restored whatever the outcome of
    /// the read; see [`Self::restore_terminal_attributes`]. With echo off, the
    /// terminal still writes the line break on Enter, so the prompt is left the
    /// same way in both cases.
    pub(crate) async fn read_password_line(&mut self, buffer: &mut String) -> Result<bool> {
        let input = self.standard.input();
        let attributes = match input.control(GET_TERMINAL_ATTRIBUTES, &()).await {
            Ok(attributes) => Some(attributes),
            Err(error) if is_unsupported(error) => None,
            Err(error) => return Err(Error::FailedToHidePassword(error)),
        };

        let mut restore = None;
        if let Some(attributes) = attributes
            && attributes.is_echo_enabled()
        {
            match input
                .control(SET_TERMINAL_ATTRIBUTES, &attributes.with_echo(false))
                .await
            {
                Ok(()) => restore = Some(attributes),
                Err(error) if is_unsupported(error) => {}
                Err(error) => return Err(Error::FailedToHidePassword(error)),
            }
        }

        let result = self.read_login_line(buffer, false).await;

        if let Some(attributes) = restore {
            self.restore_terminal_attributes(attributes).await;
        }
        result
    }

    /// Restore the terminal attributes saved before reading the password.
    ///
    /// A failed restore is retried once. If it still fails, echo stays off
    /// and the error is reported on standard error, without discarding the
    /// password that was read.
    pub(crate) async fn restore_terminal_attributes(&mut self, attributes: TerminalAttributes) {
        let input = self.standard.input();
        if input
            .control(SET_TERMINAL_ATTRIBUTES, &attributes)
            .await
            .is_ok()
        {
            return;
        }
        if let Err(error) = input.control(SET_TERMINAL_ATTRIBUTES, &attributes).await {
            self.diagnostic(Error::FailedToRestoreTerminalEcho(error))
                .await;
        }
    }

    /// Read a new password and its confirmation, with echo off.
    ///
    /// Returns `None` at the end of standard input. An empty password or a
    /// confirmation that is different is an error, and no password is set.
    /// Both lines are overwritten when they are dropped.
    async fn read_new_password(&mut self) -> Result<Option<SecretLine>> {
        let mut new_password = SecretLine::new();
        let mut confirmation = SecretLine::new();
        for (prompt, buffer) in [
            (
                t!("authentication.prompts.new_password"),
                &mut new_password.0,
            ),
            (
                t!("authentication.prompts.confirm_password"),
                &mut confirmation.0,
            ),
        ] {
            write_all(self.standard.out(), prompt.as_bytes()).await?;
            let _ = self.standard.out().flush().await;
            if !self.read_password_line(buffer).await? {
                return Ok(None);
            }
        }
        if new_password.0.is_empty() {
            return Err(Error::AuthenticationFailed(
                authentication::Error::EmptyPassword,
            ));
        }
        if new_password.0 != confirmation.0 {
            return Err(Error::PasswordsDoNotMatch);
        }
        Ok(Some(new_password))
    }

    pub async fn authenticate(&mut self) -> Result<Option<String>> {
        let task_manager = &self.context.task_manager;
        let task = task_manager.get_current_task_identifier().await;
        let authentication_context = authentication::Context {
            virtual_file_system: self.context.virtual_file_system,
            task_manager,
            users_manager: self.context.users_manager,
            task,
        };
        if !authentication::has_accounts(&authentication_context)
            .await
            .map_err(Error::AuthenticationFailed)?
        {
            self.standard
                .out()
                .write_line(t!("authentication.prompts.create_account").as_bytes())
                .await
                .map_err(Error::FailedToWriteFile)?;
            write_all(
                self.standard.out(),
                t!("authentication.prompts.username").as_bytes(),
            )
            .await?;
            let _ = self.standard.out().flush().await;
            let mut user_name = SecretLine::for_name();
            if !self.read_login_line(&mut user_name.0, true).await? {
                return Ok(None);
            }
            let Some(password) = self.read_new_password().await? else {
                return Ok(None);
            };
            let user_identifier = authentication::user::create_first_user(
                &authentication_context,
                &user_name.0,
                &password.0,
            )
            .await
            .map_err(Error::AuthenticationFailed)?;
            self.start_session(task, task_manager, user_identifier, &user_name.0)
                .await?;
            return Ok(Some(core::mem::take(&mut user_name.0)));
        }

        write_all(
            self.standard.out(),
            t!("authentication.prompts.username").as_bytes(),
        )
        .await?;
        let _ = self.standard.out().flush().await;

        let mut user_name = SecretLine::for_name();
        if !self.read_login_line(&mut user_name.0, true).await? {
            return Ok(None);
        }

        write_all(
            self.standard.out(),
            t!("authentication.prompts.password").as_bytes(),
        )
        .await?;
        let _ = self.standard.out().flush().await;

        // Overwritten when the login ends, whatever its outcome.
        let mut password = SecretLine::new();
        if !self.read_password_line(&mut password.0).await? {
            return Ok(None);
        }

        let user_identifier = match shell_authentication::authenticate_login(
            &authentication_context,
            self.context.time_manager,
            &user_name.0,
            &password.0,
        )
        .await
        {
            Ok(user_identifier) => user_identifier,
            // The account has no password: no session starts until the user
            // sets one.
            Err(LoginError::Authentication(error @ authentication::Error::PasswordNotSet)) => {
                write_all(self.standard.out(), format!("{error}\n").as_bytes()).await?;
                let Some(new_password) = self.read_new_password().await? else {
                    return Ok(None);
                };
                authentication::user::set_first_password(
                    &authentication_context,
                    &user_name.0,
                    &new_password.0,
                )
                .await
                .map_err(Error::AuthenticationFailed)?
            }
            Err(LoginError::Authentication(error)) => {
                return Err(Error::AuthenticationFailed(error));
            }
            Err(LoginError::Wait) => return Err(Error::AuthenticationWait),
        };

        self.start_session(task, task_manager, user_identifier, &user_name.0)
            .await?;
        Ok(Some(core::mem::take(&mut user_name.0)))
    }

    async fn start_session(
        &self,
        task: xila::task::TaskIdentifier,
        task_manager: &xila::task::Manager,
        user_identifier: xila::users::UserIdentifier,
        user_name: &str,
    ) -> Result<()> {
        let home = self
            .context
            .virtual_file_system
            .ensure_user_home(task, user_identifier)
            .await
            .map_err(Error::FailedToCreateDirectory)?;
        task_manager
            .set_environment_variable(task, "HOME", home.as_str())
            .map_err(Error::FailedToSetEnvironmentVariable)?;

        // - Set the user
        task_manager
            .set_user(task, user_identifier)
            .map_err(Error::FailedToSetTaskUser)?;

        task_manager
            .set_environment_variable(task, "User", user_name)
            .map_err(Error::FailedToSetEnvironmentVariable)?;

        Ok(())
    }
}
