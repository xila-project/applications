#![no_std]

//! Password rules that the shells and Settings share: the retry limit of the
//! password checks and the warning for a short new password.

extern crate alloc;

use alloc::vec::Vec;
use core::{cell::RefCell, hash::Hasher, time::Duration};
use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use users::UserIdentifier;

/// A new password with fewer characters gives a warning.
const RECOMMENDED_PASSWORD_CHARACTERS: usize = 8;

/// Whether a new password needs a warning because it is short.
///
/// This is a warning only: each interface accepts the password, because a
/// device without private data can use a short code. Do not call it for the
/// password of an existing account.
pub fn is_short_password(password: &str) -> bool {
    password.chars().count() < RECOMMENDED_PASSWORD_CHARACTERS
}

const MAXIMUM_ENTRIES: usize = 16;
const FAILURES_BEFORE_DELAY: u8 = 3;
const FIRST_DELAY: Duration = Duration::from_secs(30);
const MAXIMUM_DELAY: Duration = Duration::from_secs(5 * 60);
const INACTIVE_LIMIT: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Account {
    Registered(UserIdentifier),
    Unknown(u64),
}

impl Account {
    fn unknown(name: &str) -> Self {
        // Remember repeated unknown names without allocating space for their text.
        // A collision can only share the retry limit of two unknown names.
        let mut hasher = fnv::FnvHasher::default();
        hasher.write(name.as_bytes());
        Self::Unknown(hasher.finish())
    }
}

struct Entry {
    account: Account,
    last_failure: Duration,
    failures: u8,
    active: bool,
}

impl Entry {
    fn new(account: Account) -> Self {
        Self {
            account,
            last_failure: Duration::ZERO,
            failures: 0,
            active: false,
        }
    }

    fn delay(&self, now: Duration) -> Option<Duration> {
        let doublings = self.failures.checked_sub(FAILURES_BEFORE_DELAY)?;
        let factor = 1_u32.checked_shl(u32::from(doublings)).unwrap_or(u32::MAX);
        let delay = FIRST_DELAY.saturating_mul(factor).min(MAXIMUM_DELAY);
        let remaining = self.last_failure.saturating_add(delay).saturating_sub(now);
        (!remaining.is_zero()).then_some(remaining)
    }
}

/// Why a password check cannot start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    LockedOut(Duration),
    Busy,
}

struct Limiter {
    entries: Vec<Option<Entry>>,
}

impl Limiter {
    const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    fn admit(&mut self, account: Account, now: Duration) -> Result<usize, Refusal> {
        for entry in &mut self.entries {
            if entry.as_ref().is_some_and(|entry| {
                !entry.active && now.saturating_sub(entry.last_failure) >= INACTIVE_LIMIT
            }) {
                *entry = None;
            }
        }

        let index = if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.as_ref().is_some_and(|entry| entry.account == account))
        {
            index
        } else if let Some(index) = self.entries.iter().position(Option::is_none) {
            self.entries[index] = Some(Entry::new(account));
            index
        } else {
            if self.entries.len() == MAXIMUM_ENTRIES {
                return Err(Refusal::Busy);
            }
            self.entries
                .try_reserve_exact(1)
                .map_err(|_| Refusal::Busy)?;
            self.entries.push(Some(Entry::new(account)));
            self.entries.len() - 1
        };
        let entry = self.entry(index);
        if entry.active {
            return Err(Refusal::Busy);
        }
        if let Some(remaining) = entry.delay(now) {
            return Err(Refusal::LockedOut(remaining));
        }
        entry.active = true;
        Ok(index)
    }

    fn entry(&mut self, index: usize) -> &mut Entry {
        self.entries[index].as_mut().expect("active password check")
    }

    fn record_failure(&mut self, index: usize, now: Duration) {
        let entry = self.entry(index);
        entry.failures = entry.failures.saturating_add(1);
        entry.last_failure = now;
    }

    fn record_success(&mut self, index: usize) {
        self.entry(index).failures = 0;
    }

    fn finish(&mut self, index: usize) {
        let entry = self.entry(index);
        entry.active = false;
        if entry.failures == 0 {
            self.entries[index] = None;
            if self.entries.iter().all(Option::is_none) {
                self.entries = Vec::new();
            }
        }
    }
}

static LIMITER: Mutex<CriticalSectionRawMutex, RefCell<Limiter>> =
    Mutex::new(RefCell::new(Limiter::new()));

/// Clear the state between serialized host tests that reuse user identifiers.
#[cfg(feature = "test-harness")]
#[doc(hidden)]
pub fn reset_for_tests() {
    LIMITER.lock(|limiter| *limiter.borrow_mut() = Limiter::new());
}

/// One admitted password check. Dropping it releases the account for retry.
pub struct Attempt(usize);

impl Attempt {
    /// Reserve a password check for a registered account.
    pub fn start(user: UserIdentifier, now: Duration) -> Result<Self, Refusal> {
        Self::admit(Account::Registered(user), now)
    }

    fn admit(account: Account, now: Duration) -> Result<Self, Refusal> {
        LIMITER.lock(|limiter| limiter.borrow_mut().admit(account, now).map(Self))
    }

    /// Count the attempt before the password check, including when it is interrupted.
    pub fn record_failure(&self, now: Duration) {
        LIMITER.lock(|limiter| limiter.borrow_mut().record_failure(self.0, now));
    }

    /// Clear the failed attempts after a correct password.
    pub fn record_success(&self) {
        LIMITER.lock(|limiter| limiter.borrow_mut().record_success(self.0));
    }
}

impl Drop for Attempt {
    fn drop(&mut self) {
        LIMITER.lock(|limiter| limiter.borrow_mut().finish(self.0));
    }
}

/// The result of refusing a login attempt.
#[derive(Debug)]
pub enum LoginError {
    Wait,
    Authentication(authentication::Error),
}

/// Verify the credentials after checking the shared retry limit.
pub async fn authenticate_login(
    context: &authentication::Context<'_>,
    time: &time::Manager<'_>,
    name: &str,
    password: &str,
) -> Result<UserIdentifier, LoginError> {
    let account = match context.users_manager.get_user_identifier(name).await {
        Ok(user) => Account::Registered(user),
        Err(_) => Account::unknown(name),
    };
    let now = time.monotonic_now();
    let attempt = Attempt::admit(account, now).map_err(|_| LoginError::Wait)?;
    attempt.record_failure(now);
    let result = authentication::user::authenticate_user(context, name, password).await;
    // A seeded account has no password to verify. Leave it free to set one.
    if matches!(result, Ok(_) | Err(authentication::Error::PasswordNotSet)) {
        attempt.record_success();
    }
    result.map_err(LoginError::Authentication)
}

#[cfg(test)]
mod tests;
