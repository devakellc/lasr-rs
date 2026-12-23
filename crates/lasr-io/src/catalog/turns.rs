//! Which remote file of a catalog is read next, and which are not asked for
//! because their server does not answer (D168, D170).

use std::collections::{BTreeSet, HashMap};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

use crate::cutoff::Cutoff;
use crate::location::Location;
use crate::source::Silence;

/// The files of a server in a row that get no answer before it is given up,
/// when it gave no file (D168).
pub(super) const SILENT_FILES: usize = 3;

/// A server, as far as one that does not answer is given up: the scheme, the
/// host and the port of a URL, or the S3 endpoint, one for a run, whatever the
/// buckets.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Server {
    Http {
        https: bool,
        host: String,
        port: u16,
    },
    S3,
}

impl Server {
    /// The server of a remote location.
    pub(super) fn of(location: &Location) -> Option<Self> {
        match location {
            Location::Local(_) => None,
            Location::Http(url) => Some(Self::Http {
                https: url.is_https(),
                host: url.host().to_owned(),
                port: url.port(),
            }),
            Location::S3 { .. } => Some(Self::S3),
        }
    }

    /// As messages name it.
    pub(super) fn name(&self) -> String {
        match self {
            Self::Http { https, host, port } => {
                let (scheme, usual) = if *https { ("https", 443) } else { ("http", 80) };
                if *port == usual {
                    format!("{scheme}://{host}")
                } else {
                    format!("{scheme}://{host}:{port}")
                }
            }
            Self::S3 => "the S3 endpoint".to_owned(),
        }
    }
}

/// What became of a file that was asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Told {
    /// Its header was read.
    Read,
    /// The server answered, whatever it said, or was not asked.
    Answered,
    /// No answer came after the retries, of the server or of one that it
    /// redirected to, which counts as much (D170).
    Silent(Silence),
}

/// Whose turn it is to be read. The files are taken in their order, and none
/// after one known to have failed with an error that ends the reading.
///
/// When a server that does not answer is given up, no more than the first
/// [`SILENT_FILES`] files of each server are taken until one of them has its
/// answer. So when it answers none of them, the others are given up without
/// being asked for, whichever of the three failed first; and while one server
/// is waited for, the files of the others are read. A server that answered
/// without giving a file is asked for all its files at once, and given up when
/// as many in a row, in the order of the files, are silent: those already
/// asked for keep what becomes of them, and are waited for, since one of them
/// may still be read.
#[derive(Debug)]
pub(super) struct Turns {
    /// The files that still matter: those up to the first known to have
    /// failed with an error that ends the reading.
    pub(super) needed: Cutoff,
    state: Mutex<State>,
    /// A file may be ready, or none will be any more.
    changed: Condvar,
}

#[derive(Debug)]
struct State {
    /// The files that may be taken, by their index in the catalog.
    ready: BTreeSet<usize>,
    servers: Vec<Asked>,
    /// The server of each file, by its place in `servers`, and the place of
    /// the file among those of the server.
    places: HashMap<usize, (usize, usize)>,
    /// The threads that began to wait for a file.
    #[cfg(test)]
    waits: usize,
}

/// The files of one server.
#[derive(Debug, Default)]
struct Asked {
    /// Their indices in the catalog, in order.
    files: Vec<usize>,
    /// What became of each, once it is known.
    told: Vec<Option<Told>>,
    /// Those that are not ready: they wait for an answer of the server.
    held: BTreeSet<usize>,
    /// The files taken of which nothing is known yet.
    in_flight: usize,
    /// It gave a file: it is never given up.
    gave: bool,
    /// As many files in a row as give it up got no answer.
    silent: bool,
    /// A file of it got none of a server that it redirected to.
    led_on: bool,
}

impl Turns {
    /// The turns of the files with these indices in the catalog, in order, and
    /// their servers. `gave` is the server of a file that was read before
    /// them. Without `give_up` every file is ready.
    pub(super) fn new(files: &[(usize, Server)], gave: Option<&Server>, give_up: bool) -> Self {
        let mut state = State {
            ready: BTreeSet::new(),
            servers: Vec::new(),
            places: HashMap::with_capacity(files.len()),
            #[cfg(test)]
            waits: 0,
        };
        let mut known: HashMap<&Server, usize> = HashMap::new();
        for (index, server) in files {
            let place = *known.entry(server).or_insert_with(|| {
                state.servers.push(Asked {
                    gave: !give_up || gave == Some(server),
                    ..Asked::default()
                });
                state.servers.len() - 1
            });
            let asked = &mut state.servers[place];
            state.places.insert(*index, (place, asked.files.len()));
            if asked.gave || asked.files.len() < SILENT_FILES {
                state.ready.insert(*index);
            } else {
                asked.held.insert(*index);
            }
            asked.files.push(*index);
            asked.told.push(None);
        }
        Self {
            needed: Cutoff::new(),
            state: Mutex::new(state),
            changed: Condvar::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The index of the next file, waited for while every file left is one of
    /// a server that has not answered yet; `None` when there is none left to
    /// read. A file before one that failed is always given: its own error, if
    /// it has one, is the one to tell.
    pub(super) fn take(&self) -> Option<usize> {
        let mut state = self.lock();
        loop {
            let needed = |index: &&usize| self.needed.needs(**index);
            if let Some(&index) = state.ready.first().filter(needed) {
                state.start(index);
                return Some(index);
            }
            let held = |asked: &Asked| asked.held.first().filter(needed).is_some();
            if !state.servers.iter().any(held) {
                return None;
            }
            #[cfg(test)]
            {
                state.waits += 1;
            }
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Takes the file at `index`, whose turn it is when every file before it
    /// was settled: `false` when it was given up.
    pub(super) fn take_in_order(&self, index: usize) -> bool {
        let mut state = self.lock();
        let ready = state.ready.contains(&index);
        if ready {
            state.start(index);
        }
        ready
    }

    /// What became of the file at `index`, which was taken. Returns the files
    /// that are given up with it: no one takes them, and whoever settled this
    /// one answers for them.
    pub(super) fn settle(&self, index: usize, told: Told) -> Vec<usize> {
        let given_up = self.lock().settle(index, told);
        self.changed.notify_all();
        given_up
    }

    /// Whether the server of the file at `index` redirected files to one that
    /// did not answer.
    pub(super) fn is_led_on(&self, index: usize) -> bool {
        let state = self.lock();
        let (place, _) = state.places[&index];
        state.servers[place].led_on
    }

    /// The file at `index` failed, and with it the reading: the reads of those
    /// after it are given up.
    pub(super) fn fail(&self, index: usize) {
        self.needed.end_at(index + 1);
        // Whoever looked before that waits by now, and is woken.
        drop(self.lock());
        self.changed.notify_all();
    }
}

impl State {
    fn start(&mut self, index: usize) {
        self.ready.remove(&index);
        let (place, _) = self.places[&index];
        self.servers[place].in_flight += 1;
    }

    fn settle(&mut self, index: usize, told: Told) -> Vec<usize> {
        let (place, nth) = self.places[&index];
        let asked = &mut self.servers[place];
        asked.in_flight -= 1;
        asked.told[nth] = Some(told);
        asked.gave |= told == Told::Read;
        asked.silent |= asked.is_silent_around(nth);
        asked.led_on |= told == Told::Silent(Silence::Elsewhere);
        if asked.gave || (told == Told::Answered && !asked.silent) {
            self.ready.append(&mut asked.held);
            return Vec::new();
        }
        if !asked.silent {
            return Vec::new();
        }
        // Those not asked for yet wait for those that were: one that is still
        // read shows that the server gives files.
        for index in &asked.files {
            if self.ready.remove(index) {
                asked.held.insert(*index);
            }
        }
        if asked.in_flight > 0 {
            return Vec::new();
        }
        std::mem::take(&mut asked.held).into_iter().collect()
    }
}

impl Asked {
    /// Whether as many files in a row as give a server up, this one among
    /// them, got no answer.
    fn is_silent_around(&self, nth: usize) -> bool {
        let silent = |told: &&Option<Told>| matches!(told, Some(Told::Silent(_)));
        let (before, after) = self.told.split_at(nth);
        let before = before.iter().rev().take_while(silent).count();
        // The file itself is the first of these.
        let after = after.iter().take_while(silent).count();
        after > 0 && before + after >= SILENT_FILES
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(host: &str) -> Server {
        Server::Http {
            https: false,
            host: host.to_owned(),
            port: 80,
        }
    }

    /// The turns of files of these servers, by the letter of their hosts.
    fn turns(hosts: &str, give_up: bool) -> Turns {
        let files: Vec<(usize, Server)> = hosts
            .chars()
            .map(|host| server(&host.to_string()))
            .enumerate()
            .collect();
        Turns::new(&files, None, give_up)
    }

    fn take(turns: &Turns, count: usize) -> Vec<usize> {
        (0..count).map(|_| turns.take().unwrap()).collect()
    }

    /// A file before one that failed is given, though it is taken after the
    /// failure is known: its error is the one to tell. Those after it are not.
    #[test]
    fn a_file_before_one_that_failed_is_still_read() {
        let files = [3, 5, 6, 8, 9].map(|index| (index, server("a")));
        let turns = Turns::new(&files, None, false);
        assert_eq!(turns.take(), Some(3));
        turns.fail(6);
        assert_eq!(turns.take(), Some(5));
        // A later failure does not move the first one, an earlier one does.
        turns.fail(9);
        assert_eq!(turns.take(), Some(6));
        assert_eq!(turns.take(), None);
        turns.fail(4);
        assert!(turns.needed.needs(4) && !turns.needed.needs(5));
        assert_eq!([turns.take(), turns.take(), turns.take()], [None; 3]);
    }

    /// Three files of a server are taken, and those of the others. Whichever
    /// of the three is silent last, the rest is given up then.
    #[test]
    fn a_silent_server_is_given_up_after_three_files() {
        for last in 0..3 {
            let turns = turns("aaaabab", true);
            assert_eq!(take(&turns, 4), [0, 1, 2, 4]);
            for index in (0..3).filter(|&index| index != last) {
                assert!(turns.settle(index, Told::Silent(Silence::Here)).is_empty());
            }
            assert_eq!(turns.settle(last, Told::Silent(Silence::Here)), [3, 5]);
            assert_eq!(turns.take(), Some(6));
            assert_eq!(turns.take(), None);
        }
    }

    /// One file read, whenever it is, and its server is never given up; nor is
    /// one that gave a file before.
    #[test]
    fn a_server_that_gave_a_file_is_never_given_up() {
        for read in 0..3 {
            let turns = turns("aaaaaaaa", true);
            assert_eq!(take(&turns, 3), [0, 1, 2]);
            for index in 0..3 {
                let told = if index == read {
                    Told::Read
                } else {
                    Told::Silent(Silence::Here)
                };
                assert!(turns.settle(index, told).is_empty());
            }
            assert_eq!(take(&turns, 5), [3, 4, 5, 6, 7]);
            for index in 3..8 {
                assert!(turns.settle(index, Told::Silent(Silence::Here)).is_empty());
            }
        }
        let files = [0, 1, 2, 3].map(|index| (index, server("a")));
        let turns = Turns::new(&files, Some(&server("a")), true);
        assert_eq!(take(&turns, 4), [0, 1, 2, 3]);
        let turns = Turns::new(&files, Some(&server("b")), true);
        take(&turns, 3);
        assert_eq!(turns.lock().ready.len(), 0);
    }

    /// A server that answers without giving a file is asked for all of them,
    /// and is given up when three in a row are silent: those that were taken
    /// before are waited for, and one that is read frees the others.
    #[test]
    fn a_server_that_stops_answering() {
        for then in [Told::Silent(Silence::Here), Told::Answered, Told::Read] {
            let turns = turns("aaaaaaaa", true);
            assert_eq!(take(&turns, 3), [0, 1, 2]);
            assert!(turns.settle(1, Told::Answered).is_empty());
            assert_eq!(take(&turns, 3), [3, 4, 5]);
            // Not in a row, then in a row.
            for index in [0, 2, 3] {
                assert!(turns.settle(index, Told::Silent(Silence::Here)).is_empty());
            }
            assert_eq!(turns.lock().ready.len(), 2);
            assert!(turns.settle(4, Told::Silent(Silence::Here)).is_empty());
            assert_eq!(turns.lock().ready.len(), 0);
            let given_up = turns.settle(5, then);
            if then == Told::Read {
                assert!(given_up.is_empty());
                assert_eq!(take(&turns, 2), [6, 7]);
            } else {
                assert_eq!(given_up, [6, 7]);
                assert_eq!(turns.take(), None);
            }
        }
    }

    /// Who waits for a server goes on when it answers, and when the reading
    /// ends.
    #[test]
    fn who_waits_is_woken() {
        for answered in [true, false] {
            let turns = turns("aaaa", true);
            take(&turns, 3);
            let next = std::thread::scope(|scope| {
                let waits = scope.spawn(|| turns.take());
                while turns.lock().waits == 0 {
                    std::thread::yield_now();
                }
                if answered {
                    turns.settle(2, Told::Answered);
                } else {
                    turns.fail(0);
                }
                waits.join().unwrap()
            });
            assert_eq!(next, answered.then_some(3));
        }
    }

    /// Without giving up, every file is ready.
    #[test]
    fn a_run_holds_no_file_back() {
        let turns = turns("aaaaaa", false);
        assert_eq!(take(&turns, 6), [0, 1, 2, 3, 4, 5]);
        assert!((0..6).all(|index| turns.settle(index, Told::Silent(Silence::Here)).is_empty()));
    }

    /// The scheme, the host in any case and the port, given or not; S3 is one.
    #[test]
    fn what_a_server_is() {
        let of = |text: &str| Server::of(&Location::parse(text).unwrap()).unwrap();
        let first = of("http://u:p@Host.example/a.las?sig=x");
        assert_eq!(first, of("/vsicurl/http://host.example:80/b/c.las"));
        assert_eq!(first.name(), "http://host.example");
        for other in [
            "https://host.example/a.las",
            "http://host.example:8080/a.las",
            "http://other.example/a.las",
            "s3://host.example/a.las",
        ] {
            assert_ne!(first, of(other), "{other}");
        }
        let port = of("https://host.example:80/a.las");
        assert_eq!(port.name(), "https://host.example:80");
        assert_eq!(of("s3://one/x.las"), of("/vsis3/two/y.las"));
        assert_eq!(Server::of(&Location::Local("a.las".into())), None);
    }
}
