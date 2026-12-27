//! The requests that may start, in their order of need, so that the next one
//! is found without a look at the others: a run hands over the reads of all
//! its chunks at once, 100,000 of them on a large dataset, and most of them
//! wait for the bytes held for readers to be decoded (IO-14).
//!
//! The order of need is the place that a caller gives its reads, the index of
//! the chunk they are for, and then the order in which they were handed over.
//! What has no place, metadata among it, goes before all that has one:
//! somebody waits for it now.
//!
//! Three requests can be the next: the first of metadata, which nothing holds
//! back; the first of point data, when its bytes fit; and the first of those
//! that a reader waits for ([`Ticket`]), whether they fit or not. Point data
//! that comes after the first is not let past it when it is smaller and would
//! fit: it is needed later.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::core::{Gate, Job};
use crate::batch::ReadKind;

/// The place of a request in the order of need.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Need {
    /// The place that the caller gave; `None`, which comes first, for none.
    place: Option<u64>,
    /// The order of submission.
    seq: u64,
}

/// What the reader of a request keeps of it, to hurry it or to give it up.
#[derive(Debug)]
pub(crate) struct Ticket {
    need: Need,
    /// A reader waits for it and for nothing that would come without it: it
    /// starts however many bytes are held, and is not stopped (IO-14).
    urgent: AtomicBool,
    /// Nobody waits for it any more: it is not retried.
    given_up: AtomicBool,
}

impl Ticket {
    pub(crate) fn new(place: Option<u64>, seq: u64) -> Self {
        Self {
            need: Need { place, seq },
            urgent: AtomicBool::new(false),
            given_up: AtomicBool::new(false),
        }
    }

    pub(crate) fn need(&self) -> Need {
        self.need
    }

    pub(crate) fn is_urgent(&self) -> bool {
        self.urgent.load(Ordering::Relaxed)
    }

    pub(crate) fn is_given_up(&self) -> bool {
        self.given_up.load(Ordering::Relaxed)
    }

    pub(super) fn give_up(&self) {
        self.given_up.store(true, Ordering::Relaxed);
    }
}

/// The requests that may start.
#[derive(Debug)]
pub(crate) struct Queue<J> {
    metadata: BTreeMap<Need, Job<J>>,
    points: BTreeMap<Need, Job<J>>,
    /// Those of `points` that a reader waits for.
    urgent: BTreeSet<Need>,
}

impl<J> Queue<J> {
    pub(super) fn new() -> Self {
        Self {
            metadata: BTreeMap::new(),
            points: BTreeMap::new(),
            urgent: BTreeSet::new(),
        }
    }

    pub(super) fn insert(&mut self, job: Job<J>) {
        let need = job.ticket().need();
        match job.kind() {
            ReadKind::Metadata => self.metadata.insert(need, job),
            ReadKind::Points => {
                if job.ticket().is_urgent() {
                    self.urgent.insert(need);
                }
                self.points.insert(need, job)
            }
        };
    }

    pub(super) fn remove(&mut self, need: Need) -> Option<Job<J>> {
        self.urgent.remove(&need);
        let job = self.points.remove(&need);
        job.or_else(|| self.metadata.remove(&need))
    }

    /// The first request that `gate` lets start or drops, and which of the two.
    pub(super) fn next(&self, mut gate: impl FnMut(&J) -> Gate) -> Option<(Need, Gate)> {
        let urgent = self.urgent.first();
        let mut first = [
            self.metadata.first_key_value(),
            self.points.first_key_value(),
            urgent.and_then(|need| self.points.get_key_value(need)),
        ];
        first.sort_unstable_by_key(|entry| entry.map(|(need, _)| *need));
        first.into_iter().flatten().find_map(|(need, job)| {
            let gate = match gate(&job.data) {
                Gate::Hold if urgent == Some(need) => Gate::Start,
                gate => gate,
            };
            (gate != Gate::Hold).then_some((*need, gate))
        })
    }

    /// A reader waits for the request of `ticket`, now or when it is queued
    /// again. Gives it when it is queued.
    pub(super) fn urge(&mut self, ticket: &Ticket) -> Option<&Job<J>> {
        ticket.urgent.store(true, Ordering::Relaxed);
        let job = self.points.get(&ticket.need)?;
        self.urgent.insert(ticket.need);
        Some(job)
    }

    /// Takes out the requests of metadata for which `unwanted` holds.
    pub(super) fn withdraw(&mut self, mut unwanted: impl FnMut(&J) -> bool) -> Vec<Job<J>> {
        let left = self
            .metadata
            .extract_if(.., |_, job| unwanted(&job.data))
            .map(|(_, job)| job);
        left.collect()
    }

    /// Takes out every request.
    pub(super) fn take(&mut self) -> Vec<Job<J>> {
        self.urgent.clear();
        let mut jobs: Vec<_> = std::mem::take(&mut self.metadata).into_values().collect();
        jobs.extend(std::mem::take(&mut self.points).into_values());
        jobs.sort_by_key(|job| job.ticket().need());
        jobs
    }

    pub(super) fn len(&self) -> usize {
        self.metadata.len() + self.points.len()
    }

    pub(super) fn jobs(&self) -> impl Iterator<Item = &Job<J>> {
        self.metadata.values().chain(self.points.values())
    }
}

/// A ticket of its own, for what holds one and is not queued.
#[cfg(test)]
impl Default for Ticket {
    fn default() -> Self {
        Self::new(None, 0)
    }
}

/// The tickets of requests, each once.
pub(crate) fn needs<'a>(tickets: impl IntoIterator<Item = &'a Arc<Ticket>>) -> BTreeSet<Need> {
    let tickets = tickets.into_iter();
    tickets.map(|ticket| ticket.need()).collect()
}
