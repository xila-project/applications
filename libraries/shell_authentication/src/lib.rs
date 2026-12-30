#![no_std]

//! Password checks that the shells and Settings share: the retry limit, and the
//! password operations that need the root identity.

extern crate alloc;

use alloc::vec::Vec;
use core::{cell::RefCell, future::Future, hash::Hasher, time::Duration};
use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex};
use pbkdf2::hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use task::TaskIdentifier;
use users::{GroupIdentifier, UserIdentifier};
use zeroize::Zeroizing;

const MAXIMUM_ENTRIES: usize = 16;
const FAILURES_BEFORE_DELAY: u8 = 3;
const FIRST_DELAY: Duration = Duration::from_secs(30);
const MAXIMUM_DELAY: Duration = Duration::from_secs(5 * 60);
const INACTIVE_LIMIT: Duration = Duration::from_secs(10 * 60);
/// Time of each refused login over the network, and of a host on the console. It
/// hides the difference between the accounts only when the check takes less than
/// this time. The check has one
/// key derivation and the reads of the account record. Two checks at the same
/// time share the processor, and at 64 MHz they need about 1.02 s.
const REFUSAL_TIME: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Account {
    Registered(UserIdentifier),
    /// An account in the logins over the network. These logins have their own
    /// count, so that a remote client cannot refuse the login on the console.
    Network(UserIdentifier),
    Unknown(u32),
}

impl Account {
    fn unknown(name: &str) -> Self {
        // Remember repeated unknown names without allocating space for their text.
        // A collision can only share the retry limit of two unknown names.
        let mut hasher = fnv::FnvHasher::default();
        hasher.write(name.as_bytes());
        Self::Unknown(hasher.finish() as u32)
    }
}

struct Entry {
    account: Account,
    /// In seconds of the monotonic clock.
    last_failure: u32,
    failures: u8,
    active: bool,
}

// The table stays on the heap for as long as an account has failures.
const _: () = assert!(size_of::<Option<Entry>>() == 16);

impl Entry {
    fn new(account: Account) -> Self {
        Self {
            account,
            last_failure: 0,
            failures: 0,
            active: false,
        }
    }

    fn last_failure(&self) -> Duration {
        Duration::from_secs(self.last_failure.into())
    }

    fn delay(&self, now: Duration) -> Option<Duration> {
        let doublings = self.failures.checked_sub(FAILURES_BEFORE_DELAY)?;
        let factor = 1_u32.checked_shl(u32::from(doublings)).unwrap_or(u32::MAX);
        let delay = FIRST_DELAY.saturating_mul(factor).min(MAXIMUM_DELAY);
        let remaining = self
            .last_failure()
            .saturating_add(delay)
            .saturating_sub(now);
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
                !entry.active && now.saturating_sub(entry.last_failure()) >= INACTIVE_LIMIT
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
        } else if self.entries.len() == MAXIMUM_ENTRIES {
            // An unknown name has no password to find, so its count gives way.
            // If not, invented names could refuse the login of each account.
            // The count of a network login gives way to the console only.
            let console = matches!(account, Account::Registered(_));
            let (_, _, index) = self
                .entries
                .iter()
                .enumerate()
                .filter_map(|(index, entry)| Some((entry.as_ref()?, index)))
                .filter(|(entry, _)| !entry.active)
                .filter_map(|(entry, index)| match entry.account {
                    Account::Unknown(_) => Some((false, entry.last_failure, index)),
                    Account::Network(_) if console => Some((true, entry.last_failure, index)),
                    _ => None,
                })
                .min()
                .ok_or(Refusal::Busy)?;
            self.entries[index] = Some(Entry::new(account));
            index
        } else {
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
        entry.last_failure = now.as_secs() as u32;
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
///
/// Each refused password that is not empty costs one key derivation. An absent,
/// disabled or locked account thus needs about the time of a wrong password.
pub async fn authenticate_login(
    context: &authentication::Context<'_>,
    time: &time::Manager<'_>,
    name: &str,
    password: &str,
) -> Result<UserIdentifier, LoginError> {
    authenticate(context, time, name, password, Account::Registered, true).await
}

/// Verify the credentials that a host sends over the console, with the retry
/// limit of [`authenticate_login`].
///
/// A refusal has no reason and takes [`REFUSAL_TIME`], or longer when the check
/// itself takes longer. Invented names make the limit forget another invented
/// name, but not an account. A host that sees the limit, or the time of a check,
/// could thus find the accounts. The host cannot set the first password of an
/// account: an account without a password counts as each other refusal.
pub async fn authenticate_host(
    context: &authentication::Context<'_>,
    time: &time::Manager<'_>,
    name: &str,
    password: &str,
) -> Option<UserIdentifier> {
    authenticate_in_equal_time(context, time, name, password, Account::Registered)
        .await
        .ok()
}

/// Verify the credentials of a remote client, as [`authenticate_login`] does.
///
/// The failures count only for the logins over the network. Each refusal takes
/// the same time, because a remote client can measure the reads of an account
/// record. The caller can accept other clients in this time.
pub async fn authenticate_network_login(
    context: &authentication::Context<'_>,
    time: &time::Manager<'_>,
    name: &str,
    password: &str,
) -> Result<UserIdentifier, LoginError> {
    authenticate_in_equal_time(context, time, name, password, Account::Network).await
}

/// Verify the credentials. Each refusal takes [`REFUSAL_TIME`]. This hides the time
/// of the check only when the check takes less.
async fn authenticate_in_equal_time(
    context: &authentication::Context<'_>,
    time: &time::Manager<'_>,
    name: &str,
    password: &str,
    registered: fn(UserIdentifier) -> Account,
) -> Result<UserIdentifier, LoginError> {
    let start = time.monotonic_now();
    let result = authenticate(context, time, name, password, registered, false).await;
    // The attempt is over: the wait does not make its account busy.
    if result.is_err() {
        let elapsed = time.monotonic_now().saturating_sub(start);
        task::Manager::sleep(REFUSAL_TIME.saturating_sub(elapsed)).await;
    }
    result
}

async fn authenticate(
    context: &authentication::Context<'_>,
    time: &time::Manager<'_>,
    name: &str,
    password: &str,
    registered: fn(UserIdentifier) -> Account,
    sets_password: bool,
) -> Result<UserIdentifier, LoginError> {
    let account = match context.users_manager.get_user_identifier(name) {
        Ok(user) => registered(user),
        Err(_) => Account::unknown(name),
    };
    let now = time.monotonic_now();
    let Ok(attempt) = Attempt::admit(account, now) else {
        // The limit can forget an invented name before an account. A fast
        // refusal would then show that the account exists.
        derive_for_nothing(password, now).await;
        return Err(LoginError::Wait);
    };
    attempt.record_failure(now);
    let result = authentication::user::authenticate_user(context, name, password).await;
    if skipped_derivation(&result) {
        derive_for_nothing(password, now).await;
    }
    if clears_failures(sets_password, &result) {
        attempt.record_success();
    }
    result.map_err(|error| LoginError::Authentication(refusal(error)))
}

/// The error to show for a sign-in that Core refused with `error`.
///
/// Each cause that depends on the name, the password or the account gives
/// [`authentication::Error::InvalidPassword`], and the shells show one message for it. The other
/// causes stay: another password does not repair the storage or a damaged record, and the user of an
/// account without a password must set one.
pub fn refusal(error: authentication::Error) -> authentication::Error {
    use authentication::Error;
    match error {
        Error::InvalidPassword
        | Error::LoginDisabled
        | Error::FailedToGetUserFilePath
        | Error::FailedToOpenUserFile(io_error::Kind::NotFound)
        | Error::FailedToGetUserIdentifier(users::Error::InvalidUserIdentifier) => {
            Error::InvalidPassword
        }
        error => error,
    }
}

fn clears_failures(sets_password: bool, result: &authentication::Result<UserIdentifier>) -> bool {
    match result {
        Ok(_) => true,
        // A seeded account has no password to verify. Leave it free to set one.
        // Only a person at a login prompt can do that. For the others, an account
        // without a limit would be different.
        Err(authentication::Error::PasswordNotSet) => sets_password,
        Err(_) => false,
    }
}

/// Iterations of the password records that Core writes.
const ITERATIONS: u32 = 2_000;

/// Iterations between two yields of a derivation, as in Core.
const ITERATIONS_PER_POLL: u32 = 64;

/// Whether the check ended before it derived a key.
fn skipped_derivation(result: &authentication::Result<UserIdentifier>) -> bool {
    !matches!(result, Ok(_) | Err(authentication::Error::InvalidPassword))
}

/// Do the work of a password check without a record.
///
/// Core refuses an empty password of each account without a derivation. Core
/// also yields during a derivation, so this function yields as often. If not,
/// the two refusals take different times while other tasks run.
async fn derive_for_nothing(password: &str, now: Duration) {
    if password.is_empty() {
        return;
    }
    #[cfg(test)]
    tests::DERIVATIONS.with(|count| count.set(count.get() + 1));
    // Nobody keeps the result, so the salt needs no random bytes. This salt and
    // the longer one of Core both fit in one block of SHA-256: the work is equal.
    let salt = now.as_nanos().to_be_bytes();
    core::hint::black_box(&*derive(password, &salt).await);
}

/// Derive a key as Core does for a password record: PBKDF2 with HMAC-SHA-256 and
/// one block of output.
///
/// This function makes the HMAC key one time, as Core does.
/// `pbkdf2::pbkdf2_hmac` makes it at each call. Then a derivation in parts takes
/// more time than the derivation of Core for a long password, and the time shows
/// which accounts exist.
async fn derive(password: &str, salt: &[u8]) -> Zeroizing<[u8; 32]> {
    // The password can be correct, so do not leave in memory what comes from it.
    // The `zeroize` feature of `sha2` erases the key state when it is dropped.
    let key = Hmac::<Sha256>::new_from_slice(password.as_bytes())
        .expect("HMAC accepts a key of any length");
    let mut round = Zeroizing::new(hmac_sha256(&key, &[salt, &1_u32.to_be_bytes()]));
    let mut derived = Zeroizing::new(*round);
    for iteration in 1..ITERATIONS {
        if iteration % ITERATIONS_PER_POLL == 0 {
            task::yield_now().await;
        }
        *round = hmac_sha256(&key, &[&*round]);
        for (derived, round) in derived.iter_mut().zip(&*round) {
            *derived ^= round;
        }
    }
    derived
}

/// Return the HMAC of `parts`, one after the other.
fn hmac_sha256(key: &Hmac<Sha256>, parts: &[&[u8]]) -> [u8; 32] {
    let mut state = key.clone();
    for part in parts {
        state.update(part);
    }
    state.finalize().into_bytes().into()
}

/// Run `operation` in a short-lived task with the root identity and wait for
/// it.
///
/// Account records are readable by root only. The new task is a child of
/// `parent` and runs nothing but `operation`. The identity of `parent` does not
/// change: the root identity ends with the new task, also when `operation`
/// fails or the caller drops this future. Return `None` when the task cannot
/// start or cannot take the root identity.
pub async fn run_as_root<T, F, R>(
    task_manager: &'static task::Manager,
    parent: TaskIdentifier,
    name: &str,
    operation: F,
) -> Option<T>
where
    T: 'static,
    F: FnOnce(TaskIdentifier) -> R + 'static,
    R: Future<Output = T> + 'static,
{
    let spawned = task_manager
        .spawn(parent, name, None, move |task| async move {
            if task_manager.set_user(task, UserIdentifier::ROOT).is_err()
                || task_manager.set_group(task, GroupIdentifier::ROOT).is_err()
            {
                return None;
            }
            Some(operation(task).await)
        })
        .await;
    match spawned {
        Ok((handle, _)) => handle.join().await,
        Err(_) => None,
    }
}

/// Why [`change_own_password`] did not change the password.
#[derive(Debug)]
pub enum PasswordChangeError {
    /// The retry limit refuses a check for now.
    Wait,
    /// The current password is wrong.
    WrongPassword,
    /// The check or the change did not work.
    System,
}

/// Change the password of the user that runs `context.task`.
///
/// One root task checks `current` and sets `new` in one operation of Core, with
/// the retry limit of the logins. The user comes from the identity of the task,
/// so a caller cannot name another user. The root account has no password record.
pub async fn change_own_password<P>(
    context: authentication::Context<'static>,
    time: &'static time::Manager<'static>,
    current: P,
    new: P,
) -> Result<(), PasswordChangeError>
where
    P: AsRef<str> + 'static,
{
    let user = context
        .task_manager
        .get_user(context.task)
        .map_err(|_| PasswordChangeError::System)?;
    if user == UserIdentifier::ROOT {
        return Err(PasswordChangeError::System);
    }

    run_as_root(
        context.task_manager,
        context.task,
        "Password change",
        move |task| async move {
            let context = authentication::Context { task, ..context };
            let now = time.monotonic_now();
            let attempt = Attempt::start(user, now).map_err(|_| PasswordChangeError::Wait)?;
            // Counted before the check, and cleared only by a success.
            attempt.record_failure(now);
            let result = authentication::user::verify_and_change_user_password(
                &context,
                user,
                current.as_ref(),
                new.as_ref(),
            )
            .await;
            // As for a login, an account without a password stays free to set one.
            if matches!(result, Ok(_) | Err(authentication::Error::PasswordNotSet)) {
                attempt.record_success();
            }
            result.map_err(|error| match error {
                authentication::Error::InvalidPassword => PasswordChangeError::WrongPassword,
                _ => PasswordChangeError::System,
            })
        },
    )
    .await
    .unwrap_or(Err(PasswordChangeError::System))
}

#[cfg(test)]
mod tests;
