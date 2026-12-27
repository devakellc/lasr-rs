//! The metadata of the run (IO-11): what is kept of it, within a bound (D135),
//! and what is on its way, with the reads that wait for it.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{Delivery, Object, Told, Version, from_start, slice};
use crate::batch::Asked;
use crate::error::Error;
use crate::location::Url;

/// An object as the metadata of the run names it. One of S3 and the same URL
/// given as a URL are two: the first is asked with signed requests, the second
/// without, and neither may get the answer of the other (IO-4).
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct CacheName {
    pub(super) url: Url,
    pub(super) of_s3: bool,
}

/// What metadata is asked for by, while it is on its way. A read of a whole
/// object that takes more bytes than another does not wait for the request of
/// that one, which may be refused what this one takes. Nor does a read of a
/// source that knows the length of its object wait for one of a source that
/// does not, or that knows another: an answer that is right for one may tell
/// the other that the object changed (IO-1); and so with its version (D219).
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct CacheKey {
    pub(super) name: CacheName,
    pub(super) asked: Asked,
    pub(super) known: Option<u64>,
    pub(super) version: Option<Version>,
}

/// A read that waits for metadata, and the object of its source, which learns
/// what the answer says.
pub(super) struct Waiter {
    pub(super) delivery: Delivery,
    pub(super) object: Arc<Object>,
}

/// Metadata that a request is to bring.
#[derive(Default)]
pub(super) struct Expected {
    /// `Job::left` of that request.
    pub(super) left: Arc<AtomicBool>,
    /// The reads that wait for it. They may all have gone while the request
    /// serves another range too: a read that comes then joins it.
    pub(super) reads: Vec<Waiter>,
}

/// Metadata received, kept for the run (IO-11).
pub(super) struct Cached {
    /// Where its bytes start in the object: 0 for a whole object.
    pub(super) start: u64,
    pub(super) whole: bool,
    pub(super) bytes: Vec<u8>,
    /// What its answer said of the object.
    told: Told,
    /// When it was last used: its place in [`Cache::order`].
    used: u64,
}

impl Cached {
    /// Whether it holds every byte asked for: a whole object holds those of
    /// any range, also of one past its end, which has none. One whose answer
    /// did not give its length does not: the answer to the range would.
    fn holds(&self, asked: &Asked) -> bool {
        match asked {
            Asked::Whole { .. } => self.whole,
            Asked::Range(_) if self.whole => self.told.length.is_some(),
            Asked::Range(range) => {
                self.start <= range.start && range.end <= self.start + self.bytes.len() as u64
            }
        }
    }
}

/// What the cache holds for an entry beside its bytes and its URL: more than
/// the two maps take, so that many small entries are bounded as few large ones.
const ENTRY: u64 = 512;

/// The metadata of the run: what was received, and what is on its way with
/// the reads that wait for it. What was received is bounded (D135): what was
/// used longest ago goes first.
#[derive(Default)]
pub(super) struct Cache {
    /// The most bytes that are kept, and those that are, both with what an
    /// entry takes beside its bytes ([`cost`]).
    most: u64,
    kept: u64,
    pub(super) ready: HashMap<CacheName, Vec<Cached>>,
    /// The entries of `ready` by when each was last used, the longest ago
    /// first; and the number of uses so far.
    order: BTreeMap<u64, CacheName>,
    uses: u64,
    /// The metadata that requests are to bring, each from the submission of
    /// its request until that ends or the last of all its reads goes.
    pub(super) pending: HashMap<CacheKey, Expected>,
}

/// What an entry of `bytes` counts for against the bound.
fn cost(name: &CacheName, bytes: &[u8]) -> u64 {
    bytes.len() as u64 + name.url.request_uri().len() as u64 + ENTRY
}

impl Cache {
    /// A cache that keeps `most` bytes at most.
    pub(super) fn new(most: u64) -> Self {
        Self {
            most,
            ..Self::default()
        }
    }

    /// The bytes that it keeps, with what they cost beside.
    #[cfg(test)]
    pub(super) fn kept(&self) -> u64 {
        self.kept
    }

    /// The bytes asked for of `object`, which learns what their answer said,
    /// when metadata received holds them all; or the error of a whole object
    /// longer than the read takes. What contradicts the length that `object`
    /// knows, or came with an `ETag` or a `Last-Modified` that it does not know,
    /// is passed over: its own request tells whether the object changed.
    pub(super) fn get(&mut self, object: &Object, asked: &Asked) -> Option<Result<Vec<u8>, Error>> {
        let entries = self.ready.get_mut(&object.name)?;
        let mut holding = (entries.iter_mut())
            .filter(|cached| cached.holds(asked) && object.versions.knows(cached.told.stamp));
        let (cached, bytes) = holding.find_map(|cached| {
            let bytes = slice(&cached.bytes, cached.start, asked);
            let learned = object.learn(cached.told, bytes.len() as u64, asked.range());
            learned.ok()?;
            (object.versions).learn(cached.told.stamp, from_start(&bytes, asked));
            Some((cached, bytes))
        })?;
        self.uses += 1;
        if let Some(name) = self.order.remove(&cached.used) {
            self.order.insert(self.uses, name);
        }
        cached.used = self.uses;
        Some(object.check_whole(bytes, asked))
    }

    /// Lets go of what is kept of the object `name`, or of that part of it
    /// that lies in `range`.
    pub(super) fn forget(&mut self, name: &CacheName, range: Option<&Range<u64>>) {
        self.drop_entries(name, |cached| {
            let end = cached.start + cached.bytes.len() as u64;
            range.is_none_or(|range| range.start <= cached.start && end <= range.end)
        });
    }

    /// Drops the entries of an object for which `goes` holds.
    fn drop_entries(&mut self, name: &CacheName, goes: impl Fn(&Cached) -> bool) {
        let Some(entries) = self.ready.get_mut(name) else {
            return;
        };
        for cached in entries.extract_if(.., |cached| goes(cached)) {
            self.kept -= cost(name, &cached.bytes);
            self.order.remove(&cached.used);
        }
        if entries.is_empty() {
            self.ready.remove(name);
        }
    }

    /// Makes `waiter` wait for the metadata of `key`. Returns whether a
    /// request for it is already on its way; if not, the caller makes one.
    pub(super) fn wait(&mut self, key: CacheKey, waiter: Waiter) -> bool {
        match self.pending.entry(key) {
            Entry::Occupied(mut waiting) => {
                waiting.get_mut().reads.push(waiter);
                true
            }
            Entry::Vacant(entry) => {
                entry.insert(Expected {
                    reads: vec![waiter],
                    ..Expected::default()
                });
                false
            }
        }
    }

    /// Lets go of the reads whose batch was dropped or given up. A request that
    /// lost its last read is left: what it was to bring is expected no more.
    /// Returns whether one was.
    pub(super) fn leave(&mut self) -> bool {
        let mut lost = false;
        for Expected { reads, .. } in self.pending.values_mut() {
            let before = reads.len();
            reads.retain(|read| read.delivery.wanted());
            lost |= before > 0 && reads.is_empty();
        }
        if !lost {
            return false;
        }
        let awaited: HashSet<*const AtomicBool> = (self.pending.values())
            .filter(|expected| !expected.reads.is_empty())
            .map(|expected| Arc::as_ptr(&expected.left))
            .collect();
        let before = self.pending.len();
        self.pending.retain(|_, Expected { left, .. }| {
            let stays = awaited.contains(&Arc::as_ptr(left));
            left.store(!stays, Ordering::Relaxed);
            stays
        });
        self.pending.len() < before
    }

    /// The metadata of `key` arrived, by a request that was not left. When no
    /// read waits for this part of it any more, it is not kept: no reader is
    /// left to give it back (D74).
    pub(super) fn arrived(&mut self, key: CacheKey, bytes: Vec<u8>, told: Told) {
        let reads = self.pending.get(&key).map(|expected| &expected.reads);
        if reads.is_some_and(|reads| !reads.is_empty()) {
            self.resolve(key, bytes, told);
        } else {
            self.pending.remove(&key);
        }
    }

    /// The metadata of `key` is given to the reads that wait for it, whose
    /// objects learn what the answer said, a copy each, and kept, not copied
    /// again. One that would take more than a quarter of what may be kept is
    /// not, and the last read gets the bytes themselves. A whole object takes the
    /// place of what was kept of it, and nothing is kept beside one that serves
    /// its ranges, nor beside bytes that say another length. One whose answer did
    /// not say its length may have been cut short: it gives way to one that says
    /// it. So does one of another version to the same bytes of the one received.
    pub(super) fn resolve(&mut self, key: CacheKey, bytes: Vec<u8>, told: Told) {
        let range = key.asked.range();
        let expected = self.pending.remove(&key).unwrap_or_default();
        let cost = cost(&key.name, &bytes);
        let is_kept = cost <= self.most / 4;
        let mut bytes = Some(bytes);
        let mut reads = expected.reads.into_iter().peekable();
        while let Some(Waiter { delivery, object }) = reads.next() {
            let given = match reads.peek() {
                None if !is_kept => bytes.take(),
                _ => bytes.clone(),
            };
            let given = given.unwrap_or_default();
            let learned = object.learn(told, given.len() as u64, range.clone());
            let learned = learned.and_then(|()| {
                (object.versions).learn(told.stamp, from_start(&given, &key.asked));
                // The attempt compared it for the version of the key. An object
                // that learned one since by another request is not that far.
                let is_known = object.version() == key.version || object.versions.knows(told.stamp);
                (is_known.then_some(())).ok_or_else(|| object.replaced(range.clone()))
            });
            delivery.send(learned.map(|()| given));
        }
        if told.length.is_some() {
            self.drop_entries(&key.name, |c| match c.told.length {
                None => c.whole && range.is_none(),
                length => length != told.length,
            });
        }
        self.drop_entries(&key.name, |c| {
            c.told.stamp.differs(told.stamp) && c.holds(&key.asked)
        });
        let entries = self.ready.get(&key.name);
        let is_held = |entries: &Vec<Cached>| entries.iter().any(|c| c.holds(&key.asked));
        let Some(mut bytes) = bytes.filter(|_| is_kept && !entries.is_some_and(is_held)) else {
            return;
        };
        if range.is_none() {
            self.drop_entries(&key.name, |_| true);
        }
        // A body of unknown length leaves room behind it.
        bytes.shrink_to_fit();
        self.kept += cost;
        self.uses += 1;
        self.order.insert(self.uses, key.name.clone());
        self.ready.entry(key.name).or_default().push(Cached {
            start: range.as_ref().map_or(0, |range| range.start),
            whole: range.is_none(),
            bytes,
            told,
            used: self.uses,
        });
        while self.kept > self.most
            && let Some((used, name)) = self.order.pop_first()
        {
            self.drop_entries(&name, |cached| cached.used == used);
        }
    }

    /// The metadata of `key` could not be read: each read that waits gets
    /// the error, and nothing is kept, so that it is asked for again.
    pub(super) fn fail(&mut self, key: &CacheKey, error: &dyn Fn() -> Error) {
        for waiter in self.pending.remove(key).unwrap_or_default().reads {
            waiter.delivery.send(Err(error()));
        }
    }
}
