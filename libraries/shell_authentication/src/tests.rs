extern crate std;

use super::*;
use alloc::{boxed::Box, string::String};
use core::cell::Cell;

testing_support::instantiate_global_allocator!();

std::thread_local! {
    /// Derivations of this test without a record.
    pub(super) static DERIVATIONS: Cell<usize> = const { Cell::new(0) };
}

const ALICE: Account = Account::Registered(UserIdentifier::new(1));
const BOB: Account = Account::Registered(UserIdentifier::new(2));

fn seconds(value: u64) -> Duration {
    Duration::from_secs(value)
}

fn fail(limiter: &mut Limiter, account: Account, at: u64) {
    let index = limiter.admit(account, seconds(at)).unwrap();
    limiter.record_failure(index, seconds(at));
    limiter.finish(index);
}

#[test]
fn delays_grow_and_success_releases_the_entry() {
    let mut limiter = Limiter::new();
    for at in [0, 1, 2] {
        fail(&mut limiter, ALICE, at);
    }

    assert_eq!(
        limiter.admit(ALICE, seconds(2)),
        Err(Refusal::LockedOut(seconds(30)))
    );
    assert_eq!(
        limiter.admit(ALICE, seconds(31)),
        Err(Refusal::LockedOut(seconds(1)))
    );
    let bob = limiter.admit(BOB, seconds(2)).unwrap();
    limiter.finish(bob);

    for (at, delay) in [(32, 60), (92, 120), (212, 240), (452, 300), (752, 300)] {
        fail(&mut limiter, ALICE, at);
        assert_eq!(
            limiter.admit(ALICE, seconds(at)),
            Err(Refusal::LockedOut(seconds(delay)))
        );
    }

    let alice = limiter.admit(ALICE, seconds(1052)).unwrap();
    limiter.record_failure(alice, seconds(1052));
    limiter.record_success(alice);
    limiter.finish(alice);
    assert_eq!(limiter.entries.capacity(), 0);
    fail(&mut limiter, ALICE, 1053);
    assert!(limiter.admit(ALICE, seconds(1053)).is_ok());
}

#[test]
fn unknown_accounts_have_the_same_delay_and_keep_separate_counts() {
    let mut limiter = Limiter::new();
    let unknown = Account::unknown("absent");
    for account in [unknown, ALICE] {
        for at in [0, 1, 2] {
            fail(&mut limiter, account, at);
        }
        assert_eq!(
            limiter.admit(account, seconds(2)),
            Err(Refusal::LockedOut(seconds(30)))
        );
    }
    assert!(
        limiter
            .admit(Account::unknown("another"), seconds(2))
            .is_ok()
    );
}

#[test]
fn an_active_check_keeps_its_slot_until_it_ends() {
    let mut limiter = Limiter::new();
    let index = limiter.admit(ALICE, seconds(0)).unwrap();
    assert_eq!(limiter.admit(ALICE, INACTIVE_LIMIT), Err(Refusal::Busy));
    limiter.finish(index);
    assert!(limiter.entries.is_empty());

    fail(&mut limiter, ALICE, 0);
    fail(&mut limiter, ALICE, 1);
    let index = limiter.admit(ALICE, seconds(2)).unwrap();
    limiter.record_failure(index, seconds(2));
    limiter.finish(index);
    assert_eq!(
        limiter.admit(ALICE, seconds(2)),
        Err(Refusal::LockedOut(seconds(30)))
    );
}

#[test]
fn invented_names_cannot_refuse_an_account() {
    let mut limiter = Limiter::new();
    for at in [0, 1, 2] {
        fail(&mut limiter, BOB, at);
    }
    for name in 0..2 * MAXIMUM_ENTRIES as u32 {
        fail(&mut limiter, Account::Unknown(name), 3 + u64::from(name));
    }
    assert_eq!(limiter.entries.len(), MAXIMUM_ENTRIES);
    // The names do not clear the count of an account.
    assert!(matches!(
        limiter.admit(BOB, seconds(31)),
        Err(Refusal::LockedOut(_))
    ));
    // The oldest name gives way, and the newest one keeps its count.
    fail(&mut limiter, ALICE, 40);
    let newest = Account::Unknown(2 * MAXIMUM_ENTRIES as u32 - 1);
    assert!(
        limiter
            .entries
            .iter()
            .flatten()
            .any(|entry| entry.account == newest)
    );
}

#[test]
fn a_table_of_accounts_refuses_new_entries_until_a_slot_is_available() {
    let mut limiter = Limiter::new();
    for user in 0..MAXIMUM_ENTRIES as u16 {
        let account = Account::Registered(UserIdentifier::new(1000 + user));
        fail(&mut limiter, account, 0);
    }
    assert_eq!(limiter.entries.len(), MAXIMUM_ENTRIES);
    assert_eq!(limiter.admit(ALICE, seconds(1)), Err(Refusal::Busy));
    assert!(limiter.admit(ALICE, INACTIVE_LIMIT).is_ok());
}

#[test]
fn network_failures_do_not_refuse_the_console() {
    let mut limiter = Limiter::new();
    let network = Account::Network(UserIdentifier::new(1));
    for at in [0, 1, 2] {
        fail(&mut limiter, network, at);
    }
    assert_eq!(
        limiter.admit(network, seconds(2)),
        Err(Refusal::LockedOut(seconds(30)))
    );
    let console = limiter.admit(ALICE, seconds(2)).unwrap();
    limiter.record_failure(console, seconds(2));
    limiter.finish(console);

    // A table of network counts gives way to the console, not to the network.
    let mut limiter = Limiter::new();
    for user in 0..MAXIMUM_ENTRIES as u16 {
        let account = Account::Network(UserIdentifier::new(1000 + user));
        fail(&mut limiter, account, 0);
    }
    assert_eq!(limiter.admit(network, seconds(1)), Err(Refusal::Busy));
    assert!(limiter.admit(ALICE, seconds(1)).is_ok());
}

#[test]
fn each_refusal_of_a_password_has_one_derivation() {
    use authentication::Error;
    for error in [
        Error::FailedToOpenUserFile(io_error::Kind::NotFound),
        Error::LoginDisabled,
        Error::PasswordNotSet,
    ] {
        assert!(skipped_derivation(&Err(error)));
    }
    // Core derived the key of these checks.
    assert!(!skipped_derivation(&Ok(UserIdentifier::new(1))));
    assert!(!skipped_derivation(&Err(Error::InvalidPassword)));
}

#[test]
fn each_refusal_shows_one_error() {
    use authentication::Error;
    for error in [
        Error::InvalidPassword,
        Error::LoginDisabled,
        Error::FailedToGetUserFilePath,
        Error::FailedToOpenUserFile(io_error::Kind::NotFound),
        Error::FailedToGetUserIdentifier(users::Error::InvalidUserIdentifier),
    ] {
        assert!(matches!(refusal(error), Error::InvalidPassword));
    }
    assert!(matches!(
        refusal(Error::PasswordNotSet),
        Error::PasswordNotSet
    ));
    // Another password does not repair the storage.
    assert!(matches!(
        refusal(Error::FailedToOpenUserFile(io_error::Kind::InputOutput)),
        Error::FailedToOpenUserFile(io_error::Kind::InputOutput)
    ));
}

/// A context with the account `alice` in memory and no account records.
async fn fixture() -> (
    authentication::Context<'static>,
    &'static time::Manager<'static>,
) {
    let task_manager = task::test_manager();
    let users_manager = Box::leak(Box::new(users::Manager::new()));
    users_manager
        .add_user(
            UserIdentifier::new(1000),
            "alice",
            GroupIdentifier::ROOT,
            "/",
        )
        .unwrap();
    let time = &*Box::leak(Box::new(
        time::Manager::new(&testing_support::TimeDevice).unwrap(),
    ));
    let file_system = little_fs::FileSystem::new_format(
        file_system::MemoryDevice::<512>::new_static(64 * 1024),
        little_fs::Options::new(256),
    )
    .unwrap();
    let virtual_file_system = Box::leak(Box::new(
        virtual_file_system::initialize(task_manager, users_manager, time, file_system, 1).unwrap(),
    ));
    let context = authentication::Context {
        virtual_file_system,
        task_manager,
        users_manager,
        task: task_manager.get_current_task_identifier().await,
    };
    (context, time)
}

#[task::test]
async fn refused_network_logins_have_the_same_work_and_duration() {
    let (context, time) = fixture().await;
    // `alice` has no record, so each password is wrong.
    let wrong = alloc::format!("{:?}", std::time::Instant::now());
    let (empty, wrong) = wrong.split_at(0);
    let login = async |name: &str, password: &str| {
        DERIVATIONS.set(0);
        let result = authenticate(&context, time, name, password, Account::Network, false).await;
        (matches!(result, Err(LoginError::Wait)), DERIVATIONS.get())
    };

    for name in ["alice", "absent"] {
        for _ in 0..FAILURES_BEFORE_DELAY {
            assert_eq!(login(name, wrong).await, (false, 1));
        }
        assert_eq!(login(name, wrong).await, (true, 1));
        assert_eq!(login(name, empty).await, (true, 0));
    }

    // Other names displace the count of the invented name only. The answers
    // differ, and a remote client must not see that in their time.
    for name in 0..MAXIMUM_ENTRIES {
        login(&alloc::format!("other{name}"), wrong).await;
    }
    assert_eq!(login("alice", wrong).await, (true, 1));
    assert_eq!(login("absent", wrong).await, (false, 1));

    let refused = async |name: &str, password: &str| {
        let start = time.monotonic_now();
        let result = authenticate_network_login(&context, time, name, password).await;
        assert!(result.is_err());
        let duration = time.monotonic_now() - start;
        assert!(duration >= REFUSAL_TIME, "{name}: {duration:?}");
    };
    // The name is not busy while its first client waits for the answer.
    let second_client = async {
        task::Manager::sleep(REFUSAL_TIME / 2).await;
        let result = authenticate(&context, time, "absent", wrong, Account::Network, false).await;
        assert!(matches!(result, Err(LoginError::Authentication(_))));
    };
    embassy_futures::join::join4(
        refused("alice", wrong),
        refused("absent", wrong),
        refused("another", empty),
        second_client,
    )
    .await;
}

/// The limit keeps the count of an account and forgets the one of an invented
/// name. A host sees no difference in the answer or in its time.
#[task::test]
async fn a_host_does_not_see_the_limit_of_an_account() {
    let (context, time) = fixture().await;
    let wrong = alloc::format!("{:?}", std::time::Instant::now());
    let (empty, wrong) = wrong.split_at(0);
    let login = async |name: &str| {
        authenticate(&context, time, name, wrong, Account::Registered, false).await
    };
    for name in ["alice", "absent"] {
        for _ in 0..FAILURES_BEFORE_DELAY {
            assert!(login(name).await.is_err());
        }
    }
    for name in 0..MAXIMUM_ENTRIES {
        let _ = login(&alloc::format!("other{name}")).await;
    }
    assert!(matches!(login("alice").await, Err(LoginError::Wait)));
    let refused = async |name: &str, password: &str| {
        let start = time.monotonic_now();
        let user = authenticate_host(&context, time, name, password).await;
        assert_eq!(user, None);
        let duration = time.monotonic_now() - start;
        assert!(duration >= REFUSAL_TIME, "{name}: {duration:?}");
    };
    // An empty password has no derivation.
    embassy_futures::join::join4(
        refused("alice", wrong),
        refused("absent", wrong),
        refused("alice", empty),
        refused("another", empty),
    )
    .await;
}

#[test]
fn only_a_login_prompt_forgives_an_account_without_a_password() {
    let result = Err(authentication::Error::PasswordNotSet);
    assert!(clears_failures(true, &result));
    assert!(!clears_failures(false, &result));
    assert!(clears_failures(false, &Ok(UserIdentifier::new(1))));
}

#[test]
fn the_derivation_without_a_record_yields_as_often_as_core() {
    let password = alloc::format!("{:?}", std::time::Instant::now());
    let mut derivation = core::pin::pin!(derive_for_nothing(&password, Duration::ZERO));
    let mut context = core::task::Context::from_waker(core::task::Waker::noop());
    let mut yields = 0;
    while derivation.as_mut().poll(&mut context).is_pending() {
        yields += 1;
    }
    // Core yields before iteration 64 and each 64th one after it, up to 1984.
    assert_eq!(yields, 31);
}

#[test]
fn the_derivation_without_a_record_computes_pbkdf2() {
    // Longer than a block of SHA-256, so that HMAC hashes the password first.
    let password = alloc::format!("{:?}", std::time::Instant::now()).repeat(3);
    assert!(password.len() > 64);
    let salt: [u8; 32] = core::array::from_fn(|index| password.as_bytes()[index]);
    let mut expected = [0; 32];
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(password.as_bytes(), &salt, ITERATIONS, &mut expected);
    assert_eq!(*task::block_on(derive(&password, &salt)), expected);
}

#[test]
fn the_derivation_has_the_iterations_of_the_records() {
    let records =
        authentication::offline::create_account_records("alice", "password", [0; 16], false)
            .unwrap();
    let hash = alloc::format!("pbkdf2-sha256${ITERATIONS}$");
    assert!(
        String::from_utf8(records.user_record)
            .unwrap()
            .contains(&hash)
    );
}
