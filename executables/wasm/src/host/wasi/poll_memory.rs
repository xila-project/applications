//! Portable marshalling of the subscriptions and events of `poll_oneoff`.

use crate::host::translation::{
    GuestMemory, GuestPointer, GuestSlice, GuestValue, WasmUsize, sealed::Sealed,
};
use alloc::vec::Vec;
use core::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PollError {
    Fault,
    Invalid,
    Io,
    NotSupported,
    Overflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Subscription {
    pub userdata: u64,
    pub tag: u8,
    /// The clock identifier, or the descriptor.
    pub target: u32,
    pub timeout: u64,
    pub precision: u64,
    pub flags: u16,
}
impl Sealed for Subscription {}
impl GuestValue for Subscription {
    const SIZE: usize = 48;
    fn decode(bytes: &[u8]) -> Self {
        Self {
            userdata: u64::decode(&bytes[..8]),
            tag: bytes[8],
            target: u32::decode(&bytes[16..20]),
            timeout: u64::decode(&bytes[24..32]),
            precision: u64::decode(&bytes[32..40]),
            flags: u16::decode(&bytes[40..42]),
        }
    }
    fn encode(self, bytes: &mut [u8]) {
        bytes.fill(0);
        self.userdata.encode(&mut bytes[..8]);
        bytes[8] = self.tag;
        self.target.encode(&mut bytes[16..20]);
        self.timeout.encode(&mut bytes[24..32]);
        self.precision.encode(&mut bytes[32..40]);
        self.flags.encode(&mut bytes[40..42]);
    }
}

/// The most subscriptions of one call: the two directions of each descriptor
/// that a guest can have open (record 0093).
const MAXIMUM_SUBSCRIPTIONS: WasmUsize = 64;

/// The tag of a clock subscription.
const CLOCK: u8 = 0;
/// The tag of a subscription for a descriptor that can be read.
pub const READ: u8 = 1;
/// The tag of a subscription for a descriptor that can be written.
pub const WRITE: u8 = 2;

/// The flag of an event whose peer closed its side.
pub const HANGUP: u16 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PollEvent {
    pub userdata: u64,
    /// The errno of the subscription, or zero.
    pub error: u16,
    /// The tag of the subscription.
    pub tag: u8,
    /// The number of bytes that wait in a pipe, or zero if the host does not
    /// know a number.
    pub bytes: u32,
    pub flags: u16,
}
impl Sealed for PollEvent {}
impl GuestValue for PollEvent {
    const SIZE: usize = 32;
    fn decode(bytes: &[u8]) -> Self {
        Self {
            userdata: u64::decode(&bytes[..8]),
            error: u16::decode(&bytes[8..10]),
            tag: bytes[10],
            bytes: u32::decode(&bytes[16..20]),
            flags: u16::decode(&bytes[24..26]),
        }
    }
    fn encode(self, bytes: &mut [u8]) {
        bytes.fill(0);
        self.userdata.encode(&mut bytes[..8]);
        self.error.encode(&mut bytes[8..10]);
        bytes[10] = self.tag;
        // The count has 64 bits in the record. The upper half stays zero.
        self.bytes.encode(&mut bytes[16..20]);
        self.flags.encode(&mut bytes[24..26]);
    }
}

/// The index of the real-time clock in the clock readings.
pub const REALTIME: usize = 0;
/// The index of the monotonic clock in the clock readings.
pub const MONOTONIC: usize = 1;

/// The longest delay until an absolute deadline on the real-time clock, in
/// nanoseconds. The user or the network can set that clock during the sleep,
/// and the sleep uses the monotonic clock. The poll then sees the new time
/// after at most this duration (xila-project/applications#380).
const REALTIME_DELAY_LIMIT: u64 = 1_000_000_000;

/// A subscription that the host checked.
#[derive(Debug)]
struct Entry {
    userdata: u64,
    /// The time when a clock subscription is due.
    deadline: u64,
    /// The clock of `deadline`, [`REALTIME`] or [`MONOTONIC`], or the descriptor.
    target: u32,
    tag: u8,
}

/// The subscriptions of one `poll_oneoff` call, and where its results go.
#[derive(Debug)]
pub struct PollRequest {
    entries: Vec<Entry>,
    events: GuestSlice<PollEvent>,
    written: GuestPointer<WasmUsize>,
    has_zero_relative_timeout: bool,
}

impl PollRequest {
    pub fn prepare(
        memory: &GuestMemory<'_>,
        input: WasmUsize,
        events: WasmUsize,
        count: WasmUsize,
        written: WasmUsize,
        mut now: impl FnMut(usize) -> Result<u64, PollError>,
    ) -> Result<Self, PollError> {
        if count == 0 || count > MAXIMUM_SUBSCRIPTIONS {
            return Err(PollError::Invalid);
        }
        let events = GuestSlice::new(events, count);
        let written = GuestPointer::new(written);
        memory.validate_slice(events).ok_or(PollError::Fault)?;
        memory.validate_pointer(written).ok_or(PollError::Fault)?;
        let subscriptions = memory
            .values(GuestSlice::<Subscription>::new(input, count))
            .ok_or(PollError::Fault)?;
        let mut entries = Vec::with_capacity(count as usize);
        let mut monotonic = None;
        let mut has_zero_relative_timeout = false;
        for subscription in subscriptions {
            let Subscription {
                userdata,
                tag,
                target,
                ..
            } = subscription;
            if tag == READ || tag == WRITE {
                // The guest leaves the other fields undefined.
                entries.push(Entry {
                    userdata,
                    deadline: 0,
                    target,
                    tag,
                });
                continue;
            }
            if tag != CLOCK || target > MONOTONIC as u32 {
                return Err(PollError::NotSupported);
            }
            if subscription.flags > 1 {
                return Err(PollError::Invalid);
            }
            let (target, deadline) = if subscription.flags == 1 {
                (target, subscription.timeout)
            } else {
                // A relative timeout is a duration. A change of the wall clock
                // must not shorten or extend it, so it always uses the
                // monotonic clock (as POSIX `clock_nanosleep`).
                has_zero_relative_timeout |= subscription.timeout == 0;
                let current = match monotonic {
                    Some(current) => current,
                    None => *monotonic.insert(now(MONOTONIC)?),
                };
                let deadline = current
                    .checked_add(subscription.timeout)
                    .ok_or(PollError::Overflow)?;
                (MONOTONIC as u32, deadline)
            };
            entries.push(Entry {
                userdata,
                deadline,
                target,
                tag,
            });
        }
        Ok(Self {
            entries,
            events,
            written,
            has_zero_relative_timeout,
        })
    }

    pub fn has_zero_relative_timeout(&self) -> bool {
        self.has_zero_relative_timeout
    }

    /// Whether the call waits for a descriptor.
    pub fn has_descriptors(&self) -> bool {
        self.entries.iter().any(|entry| entry.tag != CLOCK)
    }

    fn clocks(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|entry| entry.tag == CLOCK)
    }

    /// Clocks used by this poll. Only an absolute subscription uses the
    /// real-time clock.
    pub fn required_clocks(&self) -> [bool; 2] {
        let mut required = [false; 2];
        for clock in self.clocks() {
            required[clock.target as usize] = true;
        }
        required
    }

    /// The time to wait before the next check of the clocks, or `None` without
    /// a clock subscription. A deadline on the real-time clock is checked again
    /// after at most one second.
    pub fn delay(&self, now: [u64; 2]) -> Option<Duration> {
        self.clocks()
            .map(|clock| {
                let clock_index = clock.target as usize;
                let delay = clock.deadline.saturating_sub(now[clock_index]);
                if clock_index == REALTIME {
                    delay.min(REALTIME_DELAY_LIMIT)
                } else {
                    delay
                }
            })
            .min()
            .map(Duration::from_nanos)
    }

    /// Writes the event of each subscription that is ready, then their number.
    ///
    /// `probe` tells whether a descriptor is ready for the direction of the
    /// tag of the event. It completes the event.
    pub fn complete(
        &self,
        memory: &mut GuestMemory<'_>,
        now: [u64; 2],
        mut probe: impl FnMut(u32, &mut PollEvent) -> bool,
    ) -> Result<usize, PollError> {
        // Revalidate after suspension; memory may have been replaced by an embedder.
        memory.validate_slice(self.events).ok_or(PollError::Fault)?;
        memory
            .validate_pointer(self.written)
            .ok_or(PollError::Fault)?;
        let mut count = 0;
        for entry in &self.entries {
            let mut event = PollEvent {
                userdata: entry.userdata,
                error: 0,
                tag: entry.tag,
                bytes: 0,
                flags: 0,
            };
            let ready = if entry.tag == CLOCK {
                entry.deadline <= now[entry.target as usize]
            } else {
                probe(entry.target, &mut event)
            };
            if !ready {
                continue;
            }
            let pointer = self
                .events
                .pointer_at(count as WasmUsize)
                .expect("bounded ready count");
            memory.write(pointer, event).expect("validated event range");
            count += 1;
        }
        memory
            .write(self.written, count as WasmUsize)
            .expect("validated count range");
        Ok(count)
    }
}
