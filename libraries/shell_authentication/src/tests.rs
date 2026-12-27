use super::*;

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
fn a_password_of_fewer_than_8_characters_is_short() {
    assert!(is_short_password(&"a".repeat(7)));
    assert!(!is_short_password(&"a".repeat(8)));
    // Characters count, not bytes: 7 characters of 2 and of 3 bytes.
    assert!(is_short_password(&"é".repeat(7)));
    assert!(is_short_password(&"密".repeat(7)));
    assert!(!is_short_password(&"é".repeat(8)));
}
