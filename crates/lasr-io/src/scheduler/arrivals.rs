//! The bytes of point data that a run holds and that arrive (IO-14): what
//! decides when no other request starts, and which requests in flight are
//! stopped when more arrives than was expected.
//!
//! A request reserves what it is expected to bring when it starts, so that
//! what is known beforehand never passes the bound. Only a whole object whose
//! length nobody knew can bring more. Once what is held and what has arrived
//! pass the bound, such requests are stopped, those needed last first, each at
//! the next bytes that it receives: its bytes are dropped, and it is asked for
//! again when there is room, with what is now known of its length reserved, so
//! that none is asked for again without end. Two are not stopped, so that no
//! reader waits for ever: one that a reader waits for ([`Ticket::is_urgent`]),
//! and the one needed first while nothing is held. Once something is held a
//! reader has it to decode, or to take, before it waits: if the one needed
//! first went on then, bodies that arrive one after the other would each be the
//! first in their turn, and all be held.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::queue::{Need, Ticket};

/// The point data held and in flight, of a scheduler.
#[derive(Debug)]
pub(super) struct Arrivals {
    /// The bound of IO-14.
    most: u64,
    /// The bytes received and not yet decoded: those that readers have not
    /// taken, and those taken and still in use.
    held: AtomicU64,
    /// The bytes that requests in flight have received.
    arrived: AtomicU64,
    /// Those of them beyond what the requests reserved.
    beyond: AtomicU64,
    in_flight: Mutex<BTreeMap<Need, Arc<Arriving>>>,
}

/// A request in flight.
#[derive(Debug)]
struct Arriving {
    received: AtomicU64,
    reserved: u64,
}

impl Arrivals {
    pub(super) fn new(most: u64) -> Self {
        Self {
            most,
            held: AtomicU64::new(0),
            arrived: AtomicU64::new(0),
            beyond: AtomicU64::new(0),
            in_flight: Mutex::default(),
        }
    }

    /// `bytes` are held for a reader, until [`Arrivals::let_go`].
    pub(super) fn hold(&self, bytes: u64) {
        self.held.fetch_add(bytes, Ordering::Relaxed);
    }

    pub(super) fn let_go(&self, bytes: u64) {
        self.held.fetch_sub(bytes, Ordering::Relaxed);
    }

    pub(super) fn held(&self) -> u64 {
        self.held.load(Ordering::Relaxed)
    }

    pub(super) fn beyond(&self) -> u64 {
        self.beyond.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(super) fn arrived(&self) -> u64 {
        self.arrived.load(Ordering::Relaxed)
    }

    /// Whether a request that reserves `size` fits beside what is held, what
    /// arrived beyond the reservations, and `reserved`, those of the requests
    /// in flight.
    pub(super) fn fits(&self, reserved: u64, size: u64) -> bool {
        self.held()
            .saturating_add(self.beyond())
            .saturating_add(reserved)
            .saturating_add(size)
            <= self.most
    }

    fn in_flight(&self) -> MutexGuard<'_, BTreeMap<Need, Arc<Arriving>>> {
        self.in_flight
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

/// An attempt of a request of point data, from its start to its end: what it
/// receives counts until then. From then on it is held for its readers, or
/// dropped.
#[derive(Debug)]
pub(super) struct Arrival<'a> {
    of: &'a Arrivals,
    ticket: &'a Ticket,
    this: Arc<Arriving>,
    /// Whether the body that arrives is that of the object, and its length
    /// when the headers gave it.
    answered: AtomicBool,
    announced: AtomicU64,
}

/// Stands for a length that the headers did not give.
const UNKNOWN: u64 = u64::MAX;

impl<'a> Arrival<'a> {
    pub(super) fn start(of: &'a Arrivals, ticket: &'a Ticket, reserved: u64) -> Self {
        let this = Arc::new(Arriving {
            received: AtomicU64::new(0),
            reserved,
        });
        of.in_flight().insert(ticket.need(), Arc::clone(&this));
        Self {
            of,
            ticket,
            this,
            answered: AtomicBool::new(false),
            announced: AtomicU64::new(UNKNOWN),
        }
    }

    pub(super) fn received(&self) -> u64 {
        self.this.received.load(Ordering::Relaxed)
    }

    /// `bytes` arrived. Called by the thread that makes the attempt alone.
    pub(super) fn add(&self, bytes: u64) {
        let before = self.this.received.fetch_add(bytes, Ordering::Relaxed);
        self.of.arrived.fetch_add(bytes, Ordering::Relaxed);
        let beyond = |received: u64| received.saturating_sub(self.this.reserved);
        let more = beyond(before.saturating_add(bytes)) - beyond(before);
        self.of.beyond.fetch_add(more, Ordering::Relaxed);
    }

    /// The headers of the answer that gives the object came, with its length
    /// when they gave it.
    pub(super) fn answered(&self, length: Option<u64>) {
        let length = length.unwrap_or(UNKNOWN);
        self.announced.store(length, Ordering::Relaxed);
        self.answered.store(true, Ordering::Relaxed);
    }

    /// Whether the attempt is to be stopped now, as the module says. By its
    /// place, as long as those needed later stop too; whatever its place, once
    /// a quarter more than the bound has arrived, since one that receives
    /// nothing cannot be stopped and keeps what it has.
    pub(super) fn is_surplus(&self) -> bool {
        let of = self.of;
        let received = self.received();
        let all = |arrived: u64| of.held().saturating_add(arrived);
        let total = all(of.arrived.load(Ordering::Relaxed));
        if total <= of.most
            || received <= self.this.reserved
            || received >= self.announced.load(Ordering::Relaxed)
            || !self.answered.load(Ordering::Relaxed)
            || self.ticket.is_urgent()
        {
            return false;
        }
        let in_flight = of.in_flight();
        let need = self.ticket.need();
        let is_first = in_flight.first_key_value().is_none_or(|(n, _)| *n == need);
        if is_first && of.held() == 0 {
            return false;
        }
        let up_to_this = in_flight.range(..=need);
        let sum = up_to_this.map(|(_, a)| a.received.load(Ordering::Relaxed));
        all(sum.sum()) > of.most || total > of.most.saturating_add(of.most / 4)
    }

    /// What the request is to reserve when it is made again: the length that
    /// the headers gave, or twice what arrived, so that one without a length is
    /// made again a few times at most.
    pub(super) fn expected(&self) -> u64 {
        match self.announced.load(Ordering::Relaxed) {
            UNKNOWN => self.received().saturating_mul(2),
            length => length,
        }
    }
}

impl Drop for Arrival<'_> {
    fn drop(&mut self) {
        let received = self.received();
        let beyond = received.saturating_sub(self.this.reserved);
        self.of.beyond.fetch_sub(beyond, Ordering::Relaxed);
        self.of.arrived.fetch_sub(received, Ordering::Relaxed);
        self.of.in_flight().remove(&self.ticket.need());
    }
}

#[cfg(test)]
mod tests {
    use super::super::queue::Queue;
    use super::*;

    /// Requests in flight that reserve nothing and gave no length, needed in
    /// this order, each with what it received.
    fn arrivals<'a, const N: usize>(
        of: &'a Arrivals,
        tickets: &'a [Ticket; N],
        received: [u64; N],
    ) -> [Arrival<'a>; N] {
        std::array::from_fn(|i| {
            let arrival = Arrival::start(of, &tickets[i], 0);
            arrival.answered(None);
            arrival.add(received[i]);
            arrival
        })
    }

    fn tickets<const N: usize>() -> [Ticket; N] {
        std::array::from_fn(|i| Ticket::new(None, i as u64))
    }

    /// Those needed last are stopped first; the one needed first is too, once
    /// something is held, or bodies sent in turn would all come in.
    #[test]
    fn what_is_needed_last_is_stopped_first() {
        let (of, tickets) = (Arrivals::new(100), tickets());
        let all = arrivals(&of, &tickets, [60, 30, 20]);
        assert_eq!(
            all.each_ref().map(Arrival::is_surplus),
            [false, false, true]
        );
        all[0].add(200);
        assert_eq!(all.each_ref().map(Arrival::is_surplus), [false, true, true]);
        of.hold(1);
        assert_eq!(all.each_ref().map(Arrival::is_surplus), [true, true, true]);
    }

    /// One that a reader waits for is not stopped, whatever is held.
    #[test]
    fn what_a_reader_waits_for_is_not_stopped() {
        let (of, tickets) = (Arrivals::new(100), tickets());
        let all = arrivals(&of, &tickets, [60, 60, 60]);
        of.hold(500);
        assert!(all[2].is_surplus());
        Queue::<()>::new().urge(&tickets[2]);
        assert_eq!(all.each_ref().map(Arrival::is_surplus), [true, true, false]);
    }

    /// Those needed later that receive nothing now cannot be stopped: once a
    /// quarter more than the bound is there, the others stop in their place.
    #[test]
    fn a_quarter_more_stops_what_is_needed_before_it_too() {
        let (of, tickets) = (Arrivals::new(100), tickets());
        let all = arrivals(&of, &tickets, [10, 20, 95]);
        assert_eq!(
            all.each_ref().map(Arrival::is_surplus),
            [false, false, true]
        );
        all[2].add(1);
        assert_eq!(all.each_ref().map(Arrival::is_surplus), [false, true, true]);
    }

    /// Not stopped either: what was reserved, a body that is there whole, and
    /// one that is not the object, such as an error page.
    #[test]
    fn what_was_expected_is_not_stopped() {
        let (of, tickets) = (Arrivals::new(100), tickets::<3>());
        of.hold(500);
        let reserved = Arrival::start(&of, &tickets[0], 50);
        reserved.answered(None);
        reserved.add(50);
        assert!(!reserved.is_surplus());
        reserved.add(1);
        assert!(reserved.is_surplus());
        let whole = Arrival::start(&of, &tickets[1], 0);
        whole.answered(Some(50));
        whole.add(49);
        assert!(whole.is_surplus());
        assert_eq!((whole.expected(), reserved.expected()), (50, 102));
        whole.add(1);
        assert!(!whole.is_surplus());
        let page = Arrival::start(&of, &tickets[2], 0);
        page.add(50);
        assert!(!page.is_surplus());
    }
}
