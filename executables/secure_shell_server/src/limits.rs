//! What a client can use before its sign-in.
//!
//! Everyone on the network can reach the server. Each client costs memory, and
//! each key exchange and each signature costs processor time.

use core::{cell::Cell, time::Duration};
use embassy_sync::{blocking_mutex::raw::NoopRawMutex, signal::Signal};
use xila::network::IpAddress;

/// Connections at the same time. Each one uses at most 16 KB until its shell is
/// open. The programs of the shell use more.
pub const MAXIMUM_CONNECTIONS: usize = 2;

/// Seconds from the connection to the key proposal of the client. The device
/// sends a lost packet again after 1, 2 and 4 seconds, so three losses in turn
/// take 7 seconds.
///
/// It does not include the answer of the client. OpenSSH asks its user about an
/// unknown host key before it answers.
pub(crate) const KEY_EXCHANGE_LIMIT: u8 = 15;
/// Seconds from the connection to the sign-in. In this time, a person compares
/// the fingerprint and types the password. An owner who lost the link waits for
/// it, because the address stays occupied.
pub(crate) const SIGN_IN_LIMIT: u8 = 60;
/// Time from the sign-in to the request of a shell or a command.
pub(crate) const REQUEST_LIMIT: Duration = Duration::from_secs(30);

/// Input to the key proposal of the client. OpenSSH sends about 3 KB with the
/// hybrid key exchange.
const KEY_EXCHANGE_BYTES: usize = 4096;
/// Input from there to the sign-in. The library gives no event for a false
/// signature, so this is the limit of the signature checks: about 18.
const SIGN_IN_BYTES: usize = 4096;
/// Refused keys and passwords.
const MAXIMUM_REFUSALS: u8 = 6;
/// Keys that a client shows, with the accepted ones. Each one reads a file.
const MAXIMUM_KEYS: u8 = 12;

/// An address stays out for this time after a connection without a sign-in.
const PAUSE: Duration = Duration::from_secs(1);
/// Addresses that the server keeps out at the same time.
const PAUSED_ADDRESSES: usize = 4;
/// Time between two clients with an unknown address, for the complete server.
const UNKNOWN_INTERVAL: Duration = Duration::from_millis(500);
/// Addresses of the last sign-ins. They never give way to an unknown address.
const KNOWN_ADDRESSES: usize = 2;

/// The input and the attempts of one connection.
pub(crate) struct Allowance {
    /// `None`: the client signed in and has no limit.
    bytes: Cell<Option<usize>>,
    exchanged: Cell<bool>,
    keys: Cell<u8>,
    refusals: Cell<u8>,
    signed_in: Signal<NoopRawMutex, ()>,
}

/// The client used all of its allowance.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Exhausted;

impl Allowance {
    pub(crate) const fn new() -> Self {
        Self {
            bytes: Cell::new(Some(KEY_EXCHANGE_BYTES)),
            exchanged: Cell::new(false),
            keys: Cell::new(0),
            refusals: Cell::new(0),
            signed_in: Signal::new(),
        }
    }

    /// The bytes that the server can read now, at most `wanted`.
    pub(crate) fn readable(&self, wanted: usize) -> usize {
        self.bytes.get().map_or(wanted, |bytes| bytes.min(wanted))
    }

    pub(crate) fn read(&self, count: usize) {
        let left = self.bytes.get().map(|bytes| bytes.saturating_sub(count));
        self.bytes.set(left);
    }

    /// The client asks for a signature of the host key. A client that signed in
    /// can ask again for new keys.
    pub(crate) fn exchange_keys(&self) -> Result<(), Exhausted> {
        if self.is_signed_in() {
            return Ok(());
        }
        if self.exchanged.replace(true) {
            return Err(Exhausted);
        }
        self.bytes.set(Some(SIGN_IN_BYTES));
        Ok(())
    }

    /// The client shows a key, with or without a signature.
    pub(crate) fn show_key(&self) -> Result<(), Exhausted> {
        Self::count(&self.keys, MAXIMUM_KEYS)
    }

    /// The server refused a key or a password. The last refusal ends the
    /// connection.
    pub(crate) fn refuse(&self) -> Result<(), Exhausted> {
        Self::count(&self.refusals, MAXIMUM_REFUSALS - 1)
    }

    fn count(counter: &Cell<u8>, maximum: u8) -> Result<(), Exhausted> {
        if counter.get() >= maximum {
            return Err(Exhausted);
        }
        counter.set(counter.get() + 1);
        Ok(())
    }

    pub(crate) fn sign_in(&self) {
        self.bytes.set(None);
        self.signed_in.signal(());
    }

    pub(crate) async fn wait_for_sign_in(&self) {
        self.signed_in.wait().await;
    }

    pub(crate) fn has_exchanged(&self) -> bool {
        self.exchanged.get()
    }

    pub(crate) fn is_signed_in(&self) -> bool {
        self.bytes.get().is_none()
    }
}

#[derive(PartialEq, Eq)]
enum State {
    SigningIn,
    /// The shell did not write its prompt, or the command its first output.
    SignedIn,
    /// The programs have the memory that they need for their start.
    Open,
    /// The shell ended. The connection ends when the client has the last bytes.
    Finished,
}

/// One connection. `start` is a time of the monotonic clock.
struct Place {
    address: IpAddress,
    start: Duration,
    state: State,
}

/// The connections, and the addresses that must wait.
///
/// The pause belongs to the address and not to the place: with occupied places,
/// two clients could keep all others out. An attacker with many addresses gets
/// past the pause. The interval of the unknown addresses limits the processor
/// time of these clients, and the known addresses keep the owner in.
pub(crate) struct Places {
    places: [Option<Place>; MAXIMUM_CONNECTIONS],
    /// Each address with the end of its pause.
    paused: [Option<(IpAddress, Duration)>; PAUSED_ADDRESSES],
    /// The last address comes first.
    known: [Option<IpAddress>; KNOWN_ADDRESSES],
    /// The server admits no unknown address before this time.
    next_unknown: Duration,
}

impl Places {
    pub(crate) const fn new() -> Self {
        Self {
            places: [const { None }; MAXIMUM_CONNECTIONS],
            paused: [const { None }; PAUSED_ADDRESSES],
            known: [const { None }; KNOWN_ADDRESSES],
            next_unknown: Duration::ZERO,
        }
    }

    /// The place for a new client of `address`, or `None` to refuse it.
    ///
    /// The place can have a connection: a finished one, or the oldest one
    /// without a sign-in, which must end first. Without memory for the
    /// connections of `has_memory`, a free place does not help.
    pub(crate) fn admit(
        &self,
        address: &IpAddress,
        now: Duration,
        has_memory: impl FnOnce(usize) -> bool,
    ) -> Option<usize> {
        let paused = self
            .paused
            .iter()
            .flatten()
            .any(|(paused, end)| paused == address && now < *end);
        let mut signing_in = self.signing_in();
        let early = now < self.next_unknown && !self.is_known(address);
        if paused || early || signing_in.any(|(_, place)| place.address == *address) {
            return None;
        }
        let free = self.places.iter().position(Option::is_none);
        let finished = || (0..MAXIMUM_CONNECTIONS).find(|index| self.is_finished(*index));
        free.filter(|_| has_memory(self.starting() + 1))
            .or_else(finished)
            .or_else(|| self.oldest_unknown())
            // `occupy` refuses this client.
            .or(free)
    }

    /// The connections that can still take the memory of a new session.
    fn starting(&self) -> usize {
        let places = self.places.iter().flatten();
        places
            .filter(|place| matches!(place.state, State::SigningIn | State::SignedIn))
            .count()
    }

    /// The oldest connection without a sign-in from an unknown address.
    pub(crate) fn oldest_unknown(&self) -> Option<usize> {
        self.signing_in()
            .filter(|(_, place)| !self.is_known(&place.address))
            .min_by_key(|(_, place)| place.start)
            .map(|(index, _)| index)
    }

    fn is_known(&self, address: &IpAddress) -> bool {
        self.known.iter().flatten().any(|known| known == address)
    }

    fn signing_in(&self) -> impl Iterator<Item = (usize, &Place)> {
        let places = self.places.iter().enumerate();
        places
            .filter_map(|(index, place)| Some((index, place.as_ref()?)))
            .filter(|(_, place)| place.state == State::SigningIn)
    }

    /// Returns false without memory for this connection and the others that
    /// start. The caller then releases the place.
    #[must_use]
    pub(crate) fn occupy(
        &mut self,
        index: usize,
        address: IpAddress,
        now: Duration,
        has_memory: impl FnOnce(usize) -> bool,
    ) -> bool {
        if !self.is_known(&address) {
            self.next_unknown = now.saturating_add(UNKNOWN_INTERVAL);
        }
        self.places[index] = Some(Place {
            address,
            start: now,
            state: State::SigningIn,
        });
        has_memory(self.starting())
    }

    pub(crate) fn sign_in(&mut self, index: usize) {
        let Some(place) = &mut self.places[index] else {
            return;
        };
        place.state = State::SignedIn;
        if self.known[0].as_ref() != Some(&place.address) {
            self.known.rotate_right(1);
            self.known[0] = Some(place.address.clone());
        }
    }

    /// The shell or the command wrote output, or it read input.
    pub(crate) fn open(&mut self, index: usize) {
        if let Some(place) = &mut self.places[index] {
            place.state = State::Open;
        }
    }

    /// The shell of the connection ended.
    pub(crate) fn finish(&mut self, index: usize) {
        if let Some(place) = &mut self.places[index] {
            place.state = State::Finished;
        }
    }

    /// The connection ended.
    pub(crate) fn release(&mut self, index: usize, now: Duration) {
        let Some(place) = self.places[index].take() else {
            return;
        };
        if place.state != State::SigningIn {
            return;
        }
        // An entry without a pause is the first one, then the oldest one.
        let entry = self
            .paused
            .iter_mut()
            .min_by_key(|entry| entry.as_ref().map(|(_, end)| *end));
        if let Some(entry) = entry {
            *entry = Some((place.address, now.saturating_add(PAUSE)));
        }
    }

    pub(crate) fn is_free(&self, index: usize) -> bool {
        self.places[index].is_none()
    }

    fn has_state(&self, index: usize, state: State) -> bool {
        let place = self.places[index].as_ref();
        place.is_some_and(|place| place.state == state)
    }

    /// Whether the client signed in, also after the end of its shell.
    pub(crate) fn is_signed_in(&self, index: usize) -> bool {
        !self.is_free(index) && !self.has_state(index, State::SigningIn)
    }

    pub(crate) fn is_finished(&self, index: usize) -> bool {
        self.has_state(index, State::Finished)
    }

    /// Whether open sessions have all places, so that no client can come.
    pub(crate) fn is_full(&self) -> bool {
        (0..MAXIMUM_CONNECTIONS).all(|index| self.is_signed_in(index) && !self.is_finished(index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn seconds(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    fn address(last: u8) -> IpAddress {
        IpAddress::from([192, 0, 2, last])
    }

    /// Admit a client, and end the connection that gives way. The interval of
    /// the unknown addresses has its own test.
    fn connect(places: &mut Places, last: u8, now: Duration) -> Option<usize> {
        places.next_unknown = Duration::ZERO;
        let index = places.admit(&address(last), now, |_| true)?;
        places.release(index, now);
        assert!(places.occupy(index, address(last), now, |_| true));
        Some(index)
    }

    #[test]
    fn false_signatures_and_key_exchanges_have_a_limit() {
        // A packet with a false signature for the user `nobody`.
        const REQUEST: usize = 212;
        let allowance = Allowance::new();
        assert_eq!(allowance.exchange_keys(), Ok(()));
        let mut checks = 0;
        while allowance.readable(REQUEST) == REQUEST {
            allowance.read(REQUEST);
            checks += 1;
        }
        assert_eq!(checks, 19);
        assert_eq!(allowance.exchange_keys(), Err(Exhausted));
    }

    #[test]
    fn a_client_that_signed_in_has_no_limit_of_input() {
        let allowance = Allowance::new();
        allowance.read(KEY_EXCHANGE_BYTES);
        assert_eq!(allowance.readable(100), 0);
        assert_eq!(allowance.exchange_keys(), Ok(()));
        assert_eq!(allowance.readable(100), 100);
        allowance.sign_in();
        allowance.read(10 * SIGN_IN_BYTES);
        assert_eq!(allowance.readable(100), 100);
        assert_eq!(allowance.exchange_keys(), Ok(()));
    }

    #[test]
    fn accepted_keys_also_count() {
        let allowance = Allowance::new();
        for _ in 0..MAXIMUM_KEYS {
            assert_eq!(allowance.show_key(), Ok(()));
        }
        assert_eq!(allowance.show_key(), Err(Exhausted));

        for _ in 1..MAXIMUM_REFUSALS {
            assert_eq!(allowance.refuse(), Ok(()));
        }
        assert_eq!(allowance.refuse(), Err(Exhausted));
    }

    #[test]
    fn silent_clients_give_way_to_a_new_client() {
        let mut places = Places::new();
        assert_eq!(connect(&mut places, 1, seconds(0)), Some(0));
        assert_eq!(connect(&mut places, 2, seconds(1)), Some(1));
        assert!(!places.is_full());
        // The oldest one gives way at each time before its limit, and stays out
        // for one second.
        let last = u64::from(SIGN_IN_LIMIT) - 1;
        assert_eq!(connect(&mut places, 3, seconds(last)), Some(0));
        assert_eq!(connect(&mut places, 1, seconds(last)), None);
        assert_eq!(connect(&mut places, 1, seconds(last + 1)), Some(1));
    }

    #[test]
    fn an_address_has_one_connection_without_a_sign_in() {
        let mut places = Places::new();
        assert_eq!(connect(&mut places, 1, seconds(0)), Some(0));
        assert_eq!(connect(&mut places, 1, seconds(0)), None);
        places.sign_in(0);
        assert_eq!(connect(&mut places, 1, seconds(0)), Some(1));
    }

    #[test]
    fn a_session_never_gives_way() {
        let mut places = Places::new();
        for (index, last) in [1, 2].into_iter().enumerate() {
            assert_eq!(connect(&mut places, last, seconds(0)), Some(index));
            places.sign_in(index);
        }
        assert!(places.is_full());
        assert_eq!(connect(&mut places, 3, seconds(9)), None);
        // The end of a session gives no pause.
        places.release(1, seconds(9));
        assert!(places.is_free(1));
        assert_eq!(connect(&mut places, 4, seconds(9)), Some(1));
        // Only the client without a sign-in gives way.
        assert_eq!(connect(&mut places, 3, seconds(9)), Some(1));
        assert!(places.is_signed_in(0));
    }

    #[test]
    fn a_known_address_never_gives_way() {
        let mut places = Places::new();
        for last in [1, 2, 3] {
            assert_eq!(connect(&mut places, last, seconds(0)), Some(0));
            places.sign_in(0);
            places.release(0, seconds(0));
        }
        // The server knows the last two addresses.
        assert_eq!(connect(&mut places, 1, seconds(1)), Some(0));
        assert_eq!(connect(&mut places, 3, seconds(2)), Some(1));
        assert_eq!(connect(&mut places, 2, seconds(3)), Some(0));
        assert_eq!(connect(&mut places, 4, seconds(4)), None);
        // An attempt that fails has a pause, and the address stays known.
        places.release(1, seconds(4));
        assert_eq!(connect(&mut places, 3, seconds(4)), None);
        assert_eq!(connect(&mut places, 4, seconds(4)), Some(1));
        assert_eq!(connect(&mut places, 3, seconds(5)), Some(1));
    }

    #[test]
    fn unknown_addresses_have_an_interval() {
        let mut places = Places::new();
        assert_eq!(connect(&mut places, 1, seconds(0)), Some(0));
        places.sign_in(0);
        places.release(0, seconds(0));
        assert_eq!(connect(&mut places, 2, seconds(1)), Some(0));
        let early = seconds(1) + UNKNOWN_INTERVAL - Duration::from_millis(1);
        assert_eq!(places.admit(&address(3), early, |_| true), None);
        assert_eq!(places.admit(&address(1), early, |_| true), Some(1));
        let later = seconds(1) + UNKNOWN_INTERVAL;
        assert_eq!(places.admit(&address(3), later, |_| true), Some(1));
    }

    #[test]
    fn a_finished_connection_has_its_place_until_it_ends() {
        let mut places = Places::new();
        for (index, last) in [1, 2].into_iter().enumerate() {
            assert_eq!(connect(&mut places, last, seconds(0)), Some(index));
            places.sign_in(index);
        }
        places.finish(1);
        assert!(!places.is_full());
        assert!(places.is_signed_in(1) && !places.is_free(1));
        assert_eq!(places.admit(&address(1), seconds(0), |_| true), Some(1));
    }

    #[test]
    fn a_connection_that_starts_keeps_its_memory() {
        // The heap has memory for the start of one session.
        let has_memory = |count| count <= 1;
        let mut places = Places::new();
        assert_eq!(connect(&mut places, 1, seconds(0)), Some(0));
        places.sign_in(0);
        places.release(0, seconds(0));

        // An unknown client gives way, although a place is free.
        assert_eq!(connect(&mut places, 2, seconds(1)), Some(0));
        let owner = places.admit(&address(1), seconds(1), has_memory);
        assert_eq!(owner, Some(0));
        places.release(0, seconds(1));
        assert!(places.occupy(0, address(1), seconds(1), has_memory));

        // The owner does not, before and after the sign-in.
        for now in [seconds(3), seconds(5)] {
            assert_eq!(places.admit(&address(3), now, has_memory), Some(1));
            assert!(!places.occupy(1, address(3), now, has_memory));
            places.release(1, now);
            places.sign_in(0);
        }

        // The open shell has its memory, and a check sees what remains.
        places.open(0);
        assert_eq!(places.admit(&address(3), seconds(7), has_memory), Some(1));
        assert!(places.occupy(1, address(3), seconds(7), has_memory));
    }

    #[test]
    fn a_silent_client_can_give_way_after_a_finished_one() {
        let mut places = Places::new();
        assert_eq!(connect(&mut places, 1, seconds(0)), Some(0));
        places.sign_in(0);
        assert_eq!(places.oldest_unknown(), None);
        assert_eq!(connect(&mut places, 2, seconds(0)), Some(1));
        places.finish(0);
        assert_eq!(connect(&mut places, 1, seconds(1)), Some(0));
        assert_eq!(places.oldest_unknown(), Some(1));
    }

    #[test]
    fn the_oldest_pause_makes_room() {
        let mut places = Places::new();
        for last in 0..=PAUSED_ADDRESSES as u8 {
            let now = Duration::from_millis(last.into());
            assert_eq!(connect(&mut places, last, now), Some(0));
            places.release(0, now);
        }
        let now = Duration::from_millis(10);
        assert_eq!(connect(&mut places, 1, now), None);
        assert_eq!(connect(&mut places, 0, now), Some(0));
    }
}
