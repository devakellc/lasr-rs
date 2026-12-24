//! Whether a remote object is still the one whose start was read (IO-1, D219).
//!
//! An answer carries what the server says of the version it sends, its `ETag`
//! and its `Last-Modified` ([`Stamp`]). The first answer that begins at the
//! start of the object fixes both that and the start itself ([`Start`]): for a
//! LAS file its header. A later answer with another stamp is of another file, or
//! of the same one behind a server that names it otherwise, as the servers
//! behind a balancer do: the start is read again and tells. All of it is told
//! by hashes, so that the catalog keeps a few numbers for each file.

use std::hash::{DefaultHasher, Hasher};
use std::ops::Range;
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::error::Error;
use crate::http::Stamp;

/// The most bytes of the start of an object that are compared: what the first
/// read of a LAS file asks for (IO-33).
const START: usize = crate::las::HEADER_READ as usize;

/// How often the start of one object is read again. A server that names every
/// answer otherwise would else cost a request more for each: after as many
/// that found the same, what it says is taken to mean nothing.
const MAX_CHECKS: u32 = 8;

/// The start of an object: how many bytes, and their hash.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Start {
    bytes: u64,
    sum: u64,
}

impl Start {
    /// The start of an object, given its bytes from the first on.
    fn of(bytes: &[u8]) -> Self {
        let bytes = &bytes[..bytes.len().min(START)];
        let mut hasher = DefaultHasher::new();
        hasher.write(bytes);
        Self {
            bytes: bytes.len() as u64,
            sum: hasher.finish(),
        }
    }

    /// The bytes to read to compare it.
    pub(super) fn range(self) -> Range<u64> {
        0..self.bytes
    }

    /// Whether `bytes`, those of an object from the first on, begin so; `None`
    /// when they are too few to tell.
    fn begins(self, bytes: &[u8]) -> Option<bool> {
        let start = bytes.get(..usize::try_from(self.bytes).ok()?)?;
        Some(Self::of(start) == self)
    }
}

/// What tells an object from another that takes its place: what the answer
/// that gave its start said, and that start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Version {
    stamp: Stamp,
    start: Start,
}

/// What an answer means for the object.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Seen {
    /// The same object, or nothing tells.
    Same,
    /// Another one.
    Other,
    /// Its start is to be read again. The number is that of the times that this
    /// failed before.
    Unknown(Start, u32),
}

/// The version of an object as one source of it knows it.
#[derive(Default)]
pub(super) struct Versions {
    state: Mutex<State>,
    /// Held while the start is read again, so that the answers that come
    /// together have it read once.
    checking: Mutex<()>,
}

#[derive(Default)]
struct State {
    first: Option<Version>,
    /// What other answers with the same start said.
    others: Vec<Stamp>,
    checks: u32,
    is_replaced: bool,
    /// The times that the start could not be read again, and the last error.
    failures: u32,
    failure: Option<Error>,
}

impl State {
    fn knows(&self, stamp: Stamp) -> bool {
        let Some(first) = self.first else {
            return true;
        };
        !stamp.differs(first.stamp) || self.others.iter().any(|&other| !stamp.differs(other))
    }
}

impl Versions {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What it is known by, once an answer said it.
    pub(super) fn first(&self) -> Option<Version> {
        self.state().first
    }

    /// The object is the one that another open of it knows so.
    pub(super) fn expect(&self, version: Version) {
        self.state().first.get_or_insert(version);
    }

    /// Whether an answer with this stamp is known to be of the object, or
    /// nothing is known to compare it with. It is asked of what was kept.
    pub(super) fn knows(&self, stamp: Stamp) -> bool {
        self.state().knows(stamp)
    }

    /// Learns the version from an answer, whose bytes `from_start` are when it
    /// begins at the start of the object; and that of a known start.
    pub(super) fn learn(&self, stamp: Stamp, from_start: Option<&[u8]>) {
        if let Some(bytes) = from_start.filter(|bytes| !bytes.is_empty())
            && stamp != Stamp::default()
        {
            let mut state = self.state();
            if state.first.is_none() {
                state.first = Some(Version {
                    stamp,
                    start: Start::of(bytes),
                });
            }
        }
    }

    /// What an answer of the server means, `from_start` as for
    /// [`learn`](Self::learn): one that brings the start itself is compared
    /// without another request.
    pub(super) fn look(&self, stamp: Stamp, from_start: Option<&[u8]>) -> Seen {
        self.learn(stamp, from_start);
        let mut state = self.state();
        let Some(first) = state.first.filter(|_| !state.knows(stamp)) else {
            return Seen::Same;
        };
        if state.is_replaced {
            return Seen::Other;
        }
        match from_start.and_then(|bytes| first.start.begins(bytes)) {
            Some(true) => {
                state.others.truncate(MAX_CHECKS as usize);
                state.others.push(stamp);
                Seen::Same
            }
            Some(false) => {
                state.is_replaced = true;
                Seen::Other
            }
            None if state.checks >= MAX_CHECKS => Seen::Same,
            None => Seen::Unknown(first.start, state.failures),
        }
    }

    /// Reads the start again with `read`, which gives its bytes and the stamp
    /// that came with them, for an answer that [`look`](Self::look) could not
    /// place. One answer does so at a time; those that waited meanwhile take
    /// what it found, its error too.
    pub(super) fn check(
        &self,
        stamp: Stamp,
        failures: u32,
        read: impl FnOnce(Range<u64>) -> Result<(Vec<u8>, Stamp), Error>,
    ) -> Result<bool, Error> {
        let _one = self.checking.lock().unwrap_or_else(PoisonError::into_inner);
        let start = match self.look(stamp, None) {
            Seen::Same => return Ok(true),
            Seen::Other => return Ok(false),
            Seen::Unknown(start, _) => start,
        };
        {
            let state = self.state();
            if state.failures > failures
                && let Some(error) = &state.failure
            {
                return Err(super::same_error(error));
            }
        }
        let read = read(start.range());
        let mut state = self.state();
        match read {
            Ok((bytes, now)) => {
                state.checks += 1;
                if start.begins(&bytes) == Some(true) {
                    // What came with it is of this start. `stamp` is not, when
                    // another server answered: it is asked about again.
                    state.others.push(now);
                    return Ok(true);
                }
                state.is_replaced = true;
                Ok(false)
            }
            Err(error) => {
                state.failures += 1;
                state.failure = Some(super::same_error(&error));
                Err(error)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(tag: &str, modified: &str) -> Stamp {
        let given = |text| Some(text).filter(|text: &&str| !text.is_empty());
        Stamp::of(given(tag), given(modified))
    }

    /// Two stamps differ where both have one of the two and it is another. A
    /// weak tag is compared by its text, as HTTP compares tags for a GET.
    #[test]
    fn stamps_differ_in_what_both_have() {
        let a = stamp("\"a\"", "Mon");
        for (other, differs) in [
            (stamp("\"a\"", "Mon"), false),
            (stamp("W/\"a\"", "Mon"), false),
            (stamp("\"a\"", ""), false),
            (stamp("", "Mon"), false),
            (stamp("", ""), false),
            (stamp("\"b\"", "Mon"), true),
            (stamp("W/\"b\"", "Mon"), true),
            (stamp("\"b\"", ""), true),
            (stamp("\"a\"", "Tue"), true),
            (stamp("", "Tue"), true),
        ] {
            assert_eq!(a.differs(other), differs, "{other:?}");
            assert_eq!(other.differs(a), differs, "{other:?}");
        }
        assert_eq!(stamp(" ", " "), Stamp::default());
    }

    /// The start is read again as often as is allowed, and then no more.
    #[test]
    fn a_server_that_names_every_answer_otherwise_is_asked_a_few_times() {
        let versions = Versions::default();
        versions.learn(stamp("0", ""), Some(b"start"));
        let mut reads = 0;
        for answer in 1..100 {
            let stamp = stamp(&format!("a{answer}"), "");
            if let Seen::Unknown(start, failures) = versions.look(stamp, None) {
                assert_eq!(start.range(), 0..5);
                let same = versions.check(stamp, failures, |_| {
                    reads += 1;
                    Ok((b"start".to_vec(), self::stamp(&format!("b{answer}"), "")))
                });
                assert!(same.unwrap());
            }
        }
        assert_eq!(reads, MAX_CHECKS);
    }

    /// Once another start was seen, an answer that is not known is of another
    /// file, and one that is known still serves.
    #[test]
    fn a_replaced_object_stays_so() {
        let versions = Versions::default();
        let (old, new) = (stamp("old", ""), stamp("new", ""));
        versions.learn(old, Some(b"start"));
        assert!(
            !versions
                .check(new, 0, |_| Ok((b"other".to_vec(), new)))
                .unwrap()
        );
        assert_eq!(versions.look(new, None), Seen::Other);
        assert_eq!(
            versions.look(stamp("newer", ""), Some(b"start")),
            Seen::Other
        );
        assert_eq!(versions.look(old, None), Seen::Same);
        // Fewer bytes than the start had.
        let versions = Versions::default();
        versions.learn(old, Some(b"start"));
        assert!(
            !versions
                .check(new, 0, |_| Ok((b"sta".to_vec(), new)))
                .unwrap()
        );
    }

    /// Who waited while the start could not be read takes the error, and does
    /// not ask once more; a later answer does.
    #[test]
    fn a_failure_is_shared_by_those_that_waited() {
        let versions = Versions::default();
        let (old, new) = (stamp("old", ""), stamp("new", ""));
        versions.learn(old, Some(b"start"));
        let fail = |_: Range<u64>| {
            Err(Error::NoNetwork {
                location: String::new(),
            })
        };
        assert!(versions.check(new, 0, fail).is_err());
        assert!(versions.check(new, 0, |_| unreachable!()).is_err());
        let Seen::Unknown(_, failures) = versions.look(new, None) else {
            panic!("it is not known yet");
        };
        assert!(
            versions
                .check(new, failures, |_| Ok((b"start".to_vec(), new)))
                .unwrap()
        );
        assert_eq!(versions.look(new, None), Seen::Same);
    }
}
