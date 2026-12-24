//! Whether a remote object is still the one whose start was read (IO-1, D219).
//!
//! An answer carries what the server says of the version it sends, its `ETag`
//! and its `Last-Modified` ([`Stamp`]). The first answer that begins at the
//! start of the object fixes both that and the start itself ([`Start`]): for a
//! LAS file its header. A later answer with another stamp is of another file, or
//! of the same one behind a server that names it otherwise, as the servers
//! behind a balancer do: the start is read again and tells, when it comes with
//! the stamp of that answer. All of it is told by hashes, so that the catalog
//! keeps a few numbers for each file.

use std::hash::{DefaultHasher, Hasher};
use std::ops::Range;
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::error::Error;
use crate::http::Stamp;

/// The most bytes of the start of an object that are compared: what the first
/// read of a LAS file asks for (IO-33).
const START: usize = crate::las::HEADER_READ as usize;

/// After how many tags, or dates, that came with the same start nothing more is
/// taken from the tags, or the dates, of an object: a server that names every
/// answer otherwise would else cost a request more for each.
const MAX_CHANGES: u32 = 8;

/// How often the start is read again for one attempt of an answer without
/// learning anything, since what comes with it is known and is not what came with
/// the answer, or is nothing: of two servers behind a balancer, the other one
/// answers half of the time. Then the answer itself is asked for again.
const MAX_UNDECIDED: u32 = 8;

/// The most stamps of an object that are kept. One beyond it costs a request
/// again.
const MAX_KEPT: usize = 64;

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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Seen {
    /// The same object, or nothing tells.
    Same,
    /// Another one.
    Other,
    /// Its servers give several versions, and the start of the one that the
    /// answer is of did not come. It is not remembered: they may agree later.
    Mixed,
    /// Its start is to be read again, unless nobody waits for the answer any
    /// more. The number is that of the times that this failed before.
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
    /// How many tags, and how many dates, came with the same start when it was
    /// read again.
    changes: (u32, u32),
    /// Whether another start was seen: an answer that is not known is of that.
    is_replaced: bool,
    /// Whether both the tag and the date were others with the same start, or
    /// nothing came with it to compare, and whether that was told.
    rewritten: (bool, bool),
    /// The times that reading the start again told nothing, and the last error;
    /// none when it was read and came from other servers.
    failures: u32,
    failure: Option<Error>,
}

impl State {
    /// What `stamp` says that can be compared: what the first answer said too,
    /// without what keeps changing.
    fn telling(&self, stamp: Stamp) -> Stamp {
        let first = self.first.map(|first| first.stamp).unwrap_or_default();
        let counts = |changes| changes < MAX_CHANGES;
        stamp.within(first, (counts(self.changes.0), counts(self.changes.1)))
    }

    fn known(&self) -> impl Iterator<Item = Stamp> {
        let first = self.first.map(|first| first.stamp);
        (first.into_iter().chain(self.others.iter().copied())).map(|stamp| self.telling(stamp))
    }

    fn knows(&self, stamp: Stamp) -> bool {
        let stamp = self.telling(stamp);
        self.first.is_none()
            || stamp == Stamp::default()
            || self.known().any(|known| known.names(stamp))
    }

    /// Takes `stamp` as one of the object, whose start came with it, or with
    /// what does not contradict it. Returns whether it has a tag or a date that
    /// was not known.
    fn accept(&mut self, stamp: Stamp) -> bool {
        if self.knows(stamp) {
            return false;
        }
        let telling = self.telling(stamp);
        let has = telling.shares(telling);
        let known = (self.known())
            .map(|known| known.shares(telling))
            .fold((false, false), |a, b| (a.0 || b.0, a.1 || b.1));
        let (tag, date) = (has.0 && !known.0, has.1 && !known.1);
        self.changes.0 += u32::from(tag);
        self.changes.1 += u32::from(date);
        self.keep(stamp);
        tag || date
    }

    /// Remembers `stamp`, which came with the start.
    fn keep(&mut self, stamp: Stamp) {
        let changed = self.first.map(|first| first.stamp.changed(stamp));
        self.rewritten.0 |= changed == Some((true, true));
        if self.others.len() < MAX_KEPT {
            self.others.push(stamp);
        }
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

    /// Whether the object may have been written again though its start is the
    /// same: both its tag and its date were others, or nothing said of which
    /// version the start was. It is told once.
    pub(super) fn take_rewritten(&self) -> bool {
        let mut state = self.state();
        let (is_rewritten, was_told) = state.rewritten;
        state.rewritten.1 |= is_rewritten;
        is_rewritten && !was_told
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
                state.keep(stamp);
                Seen::Same
            }
            Some(false) => {
                state.is_replaced = true;
                Seen::Other
            }
            None => Seen::Unknown(first.start, state.failures),
        }
    }

    /// Reads the start again with `read`, which gives its bytes and the stamp
    /// that came with them, for an answer that [`look`](Self::look) could not
    /// place, until what comes with it does not contradict the `stamp` of the
    /// answer: the start of another version says nothing of this one, nor does
    /// one that comes without a tag and a date to compare. When all that came was
    /// like that, the answer is taken for one of the object, which may have been
    /// written again. One answer does so at a time; those that waited meanwhile
    /// take what it found, its error too. It gives [`Seen::Unknown`] only once
    /// the answer is not `wanted` any more.
    pub(super) fn check(
        &self,
        stamp: Stamp,
        failures: u32,
        wanted: impl Fn() -> bool,
        read: impl Fn(Range<u64>) -> Result<(Vec<u8>, Stamp), Error>,
    ) -> Result<Seen, Error> {
        let _one = self.checking.lock().unwrap_or_else(PoisonError::into_inner);
        {
            let state = self.state();
            if state.failures > failures && !state.is_replaced && !state.knows(stamp) {
                return match &state.failure {
                    Some(error) => Err(super::same_error(error)),
                    None => Ok(Seen::Mixed),
                };
            }
        }
        let (mut undecided, mut silent) = (0, 0);
        loop {
            // Also after each reading: what it brought may have shown that the
            // tags or the dates mean nothing.
            let start = match self.look(stamp, None) {
                Seen::Unknown(start, _) if wanted() => start,
                seen => return Ok(seen),
            };
            if undecided == MAX_UNDECIDED {
                let mut state = self.state();
                if silent == undecided {
                    state.accept(stamp);
                    state.rewritten.0 = true;
                    return Ok(Seen::Same);
                }
                state.failures += 1;
                state.failure = None;
                return Ok(Seen::Mixed);
            }
            let read = read(start.range());
            let mut state = self.state();
            let (bytes, now) = read.inspect_err(|error| {
                state.failures += 1;
                state.failure = Some(super::same_error(error));
            })?;
            if start.begins(&bytes) != Some(true) {
                state.is_replaced = true;
                return Ok(Seen::Other);
            }
            let (of_answer, of_start) = (state.telling(stamp), state.telling(now));
            let is_silent = !of_start.compares(of_answer);
            if !is_silent && !of_start.differs(of_answer) {
                state.accept(stamp);
                state.accept(now);
                return Ok(Seen::Same);
            }
            silent += u32::from(is_silent);
            if !state.accept(now) || is_silent {
                undecided += 1;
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

    const START: &[u8] = b"start";

    /// Checks `answer` where the start is served with the stamps of `served` in
    /// turn, the last one from then on. Returns what it is, and how often the
    /// start was read.
    fn check(versions: &Versions, answer: Stamp, served: &[(&[u8], Stamp)]) -> (Seen, usize) {
        let reads = std::cell::Cell::new(0);
        let seen = match versions.look(answer, None) {
            Seen::Unknown(_, failures) => versions
                .check(
                    answer,
                    failures,
                    || true,
                    |range| {
                        assert_eq!(range, 0..5);
                        let (bytes, stamp) = served[reads.get().min(served.len() - 1)];
                        reads.set(reads.get() + 1);
                        Ok((bytes.to_vec(), stamp))
                    },
                )
                .unwrap(),
            seen => seen,
        };
        (seen, reads.get())
    }

    fn known_by(stamp: Stamp) -> Versions {
        let versions = Versions::default();
        versions.learn(stamp, Some(START));
        versions
    }

    /// Two stamps differ where both have one of the two and it is another, but
    /// for two strong tags that are the same. A weak tag is compared by its
    /// text, as HTTP compares tags for a GET.
    #[test]
    fn stamps_differ_in_what_both_have() {
        let a = stamp("\"a\"", "Mon");
        let weak = stamp("W/\"a\"", "Mon");
        for (one, other, differs) in [
            (a, stamp("\"a\"", "Mon"), false),
            (a, stamp("W/\"a\"", "Mon"), false),
            (a, stamp("\"a\"", ""), false),
            (a, stamp("", "Mon"), false),
            (a, stamp("", ""), false),
            (a, stamp("\"b\"", "Mon"), true),
            (a, stamp("W/\"b\"", "Mon"), true),
            (a, stamp("\"b\"", ""), true),
            (a, stamp("\"a\"", "Tue"), false),
            (a, stamp("W/\"a\"", "Tue"), true),
            (weak, stamp("W/\"a\"", "Tue"), true),
            (a, stamp("", "Tue"), true),
        ] {
            assert_eq!(one.differs(other), differs, "{other:?}");
            assert_eq!(other.differs(one), differs, "{other:?}");
        }
        assert_eq!(stamp(" ", " "), Stamp::default());
    }

    /// The start is read again as often as is allowed, and then no more.
    #[test]
    fn a_server_that_names_every_answer_otherwise_is_asked_a_few_times() {
        let versions = known_by(stamp("0", ""));
        let mut reads = 0;
        for answer in 1..100 {
            let served = |read| (START, stamp(&format!("b{answer}.{read}"), ""));
            let served: Vec<_> = (0..20).map(served).collect();
            let (seen, more) = check(&versions, stamp(&format!("a{answer}"), ""), &served);
            assert_eq!(seen, Seen::Same);
            reads += more;
        }
        assert_eq!(reads, MAX_CHANGES as usize);
    }

    /// Dates that follow the clock are let go of, and not the tag beside them;
    /// a strong tag that stays decides alone.
    #[test]
    fn what_keeps_changing_does_not_hide_the_rest() {
        for (tag, expected) in [("W/a", MAX_CHANGES as usize), ("a", 0)] {
            let versions = known_by(stamp(tag, "0"));
            let mut reads = 0;
            for second in 1..100 {
                let now = stamp(tag, &format!("{second}"));
                let (seen, more) = check(&versions, now, &[(START, now)]);
                assert_eq!(seen, Seen::Same);
                reads += more;
            }
            assert_eq!(reads, expected);
            let new = stamp("b", "100");
            assert_eq!(check(&versions, new, &[(b"other", new)]).0, Seen::Other);
            assert!(!versions.take_rewritten());
        }
    }

    /// The start that comes with a tag known before says nothing of an answer
    /// with another one: it is read until it comes with that, or is another.
    #[test]
    fn the_start_of_another_server_decides_nothing() {
        let (old, new) = (stamp("old", ""), stamp("new", ""));
        let of_old = (START, old);
        let seen = |served: &[_]| check(&known_by(old), new, served);
        assert_eq!(seen(&[of_old, of_old, (START, new)]), (Seen::Same, 3));
        assert_eq!(seen(&[of_old, (b"other", new)]), (Seen::Other, 2));
        // A third server, whose tag is new too.
        let third = (START, stamp("third", ""));
        assert_eq!(seen(&[third, of_old, (b"other", new)]), (Seen::Other, 3));

        let versions = known_by(old);
        let reads = MAX_UNDECIDED as usize;
        // It is not remembered.
        assert_eq!(check(&versions, new, &[of_old]), (Seen::Mixed, reads));
        assert_eq!(check(&versions, new, &[of_old]), (Seen::Mixed, reads));
        assert_eq!(check(&versions, old, &[of_old]), (Seen::Same, 0));
        // Those that waited meanwhile take it.
        let waited = versions.check(new, 0, || true, |_| unreachable!());
        assert_eq!(waited.unwrap(), Seen::Mixed);
        assert_eq!(check(&versions, new, &[(START, new)]), (Seen::Same, 1));
    }

    /// A start that comes with nothing to compare decides nothing, unless it
    /// never comes otherwise: then the object may have been written again.
    #[test]
    fn a_start_that_says_nothing_decides_nothing() {
        let none = stamp("", "");
        let reads = MAX_UNDECIDED as usize;
        for (first, now, answer) in [
            (stamp("a", ""), none, stamp("b", "")),
            (stamp("a", "Mon"), none, stamp("b", "Tue")),
            (stamp("a", "Mon"), stamp("", "Mon"), stamp("b", "")),
            (stamp("a", "Mon"), stamp("a", ""), stamp("", "Tue")),
        ] {
            let versions = known_by(first);
            assert_eq!(
                check(&versions, answer, &[(START, now)]),
                (Seen::Same, reads)
            );
            assert!(versions.take_rewritten());
            assert_eq!(check(&versions, answer, &[]), (Seen::Same, 0));
            // The next one is looked at.
            let next = stamp("c", "Wed");
            let seen = check(&versions, next, &[(b"other", next)]);
            assert_eq!(seen, (Seen::Other, 1));

            let seen = |served: &[_]| {
                let versions = known_by(first);
                (check(&versions, answer, served), versions.take_rewritten())
            };
            let (silent, of_first) = ((START, now), (START, first));
            assert_eq!(seen(&[silent, (b"other", now)]).0, (Seen::Other, 2));
            assert_eq!(seen(&[silent, of_first]), ((Seen::Mixed, reads), false));
            assert_eq!(seen(&[of_first, silent]), ((Seen::Mixed, reads), false));
            assert_eq!(seen(&[silent, (START, answer)]).0, (Seen::Same, 2));
        }
    }

    /// What is known by its tag alone, or by its date alone, does not make known
    /// what has only the other of the two.
    #[test]
    fn what_has_a_tag_alone_does_not_name_a_date() {
        let (tag, date) = (stamp("b", ""), stamp("", "Tue"));
        for (answer, next) in [
            (tag, stamp("", "Wed")),
            (tag, stamp("W/b", "Wed")),
            (date, stamp("c", "")),
            (date, stamp("c", "Tue")),
        ] {
            let versions = known_by(stamp("a", "Mon"));
            assert_eq!(check(&versions, answer, &[(START, answer)]).0, Seen::Same);
            assert_eq!(check(&versions, answer, &[]), (Seen::Same, 0));
            let seen = check(&versions, next, &[(b"other", next)]);
            assert_eq!(seen, (Seen::Other, 1), "{answer:?}, {next:?}");
        }
    }

    /// Nothing more is read for an answer that nobody waits for.
    #[test]
    fn an_answer_that_is_not_wanted_ends_the_readings() {
        let (old, new) = (stamp("old", ""), stamp("new", ""));
        let versions = known_by(old);
        let reads = std::cell::Cell::new(0);
        let read = |_: Range<u64>| {
            reads.set(reads.get() + 1);
            Ok((START.to_vec(), old))
        };
        let seen = versions.check(new, 0, || reads.get() < 3, read).unwrap();
        assert!(matches!(seen, Seen::Unknown(_, 0)));
        assert_eq!(reads.get(), 3);
        // It says nothing to those that wait.
        assert_eq!(check(&versions, new, &[(START, new)]), (Seen::Same, 1));
    }

    /// Only a tag and a date that both changed say that the object may have
    /// been written again, once.
    #[test]
    fn an_object_that_may_be_written_again_is_told_once() {
        for (now, is_told) in [
            (stamp("b", "Tue"), true),
            (stamp("b", "Mon"), false),
            (stamp("b", ""), false),
            (stamp("W/a", "Tue"), false),
            (stamp("", "Tue"), false),
        ] {
            for brings_start in [false, true] {
                let versions = known_by(stamp("W/a", "Mon"));
                if brings_start {
                    assert_eq!(versions.look(now, Some(START)), Seen::Same);
                } else {
                    assert_eq!(check(&versions, now, &[(START, now)]), (Seen::Same, 1));
                }
                assert_eq!(versions.take_rewritten(), is_told, "{now:?}");
                assert!(!versions.take_rewritten());
            }
        }
    }

    /// Once another start was seen, an answer that is not known is of another
    /// file, and one that is known still serves.
    #[test]
    fn a_replaced_object_stays_so() {
        let (old, new) = (stamp("old", ""), stamp("new", ""));
        let versions = known_by(old);
        assert_eq!(check(&versions, new, &[(b"other", new)]).0, Seen::Other);
        assert_eq!(versions.look(new, None), Seen::Other);
        let newer = stamp("newer", "");
        assert_eq!(versions.look(newer, Some(START)), Seen::Other);
        assert_eq!(versions.look(old, None), Seen::Same);
        // Fewer bytes than the start had.
        assert_eq!(check(&known_by(old), new, &[(b"sta", new)]).0, Seen::Other);
    }

    /// Who waited while the start could not be read takes the error, and does
    /// not ask once more; a later answer does.
    #[test]
    fn a_failure_is_shared_by_those_that_waited() {
        let (old, new) = (stamp("old", ""), stamp("new", ""));
        let versions = known_by(old);
        let fail = |_: Range<u64>| {
            Err(Error::NoNetwork {
                location: String::new(),
            })
        };
        assert!(versions.check(new, 0, || true, fail).is_err());
        assert!(versions.check(new, 0, || true, |_| unreachable!()).is_err());
        assert_eq!(check(&versions, new, &[(START, new)]), (Seen::Same, 1));
        assert_eq!(versions.look(new, None), Seen::Same);
    }
}
