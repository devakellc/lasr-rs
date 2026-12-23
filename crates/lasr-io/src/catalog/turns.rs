//! Which remote file of a catalog is read next, and which are not asked for
//! because their server fails for file after file (D168, D170, D186, D187).

use std::collections::{BTreeSet, HashMap};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

use crate::cutoff::Cutoff;
use crate::error::ServerFailures;
use crate::location::Location;

/// The files of a server in a row for which it fails, in a way that says nothing
/// of the file, before it is given up, when it gave no file (D168, D186, D187).
pub(super) const SILENT_FILES: usize = 3;

/// A server, as far as one that does not answer is given up: the scheme, the
/// host and the port of a URL, or the bucket of an S3 location (D181).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum Server {
    Http {
        https: bool,
        host: String,
        port: u16,
    },
    S3 {
        bucket: String,
    },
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
            Location::S3 { bucket, .. } => Some(Self::S3 {
                bucket: bucket.clone(),
            }),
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
            Self::S3 { bucket } => format!("s3://{bucket}"),
        }
    }
}

/// What became of a file that was asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Told {
    /// Its header was read.
    Read,
    /// The server answered, whatever it said of the file, or was not asked.
    Answered,
    /// The request still failed after its retries, in a way that says nothing of
    /// the file: by the server, or by one that it redirected to, which counts as
    /// much (D170).
    Failed { how: How, led_on: bool },
}

/// How a server failed for a file ([`ServerFailures`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum How {
    Silent,
    Unfinished,
    Overloaded,
}

/// How the files in a row failed for which a server is given up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Row {
    pub(super) how: ServerFailures,
    /// One of them was redirected to the server that failed.
    pub(super) led_on: bool,
}

/// Whose turn it is to be read. The files are taken in their order, and none
/// after one known to have failed with an error that ends the reading.
///
/// When a server that fails is given up, and has given no file yet, a
/// file is taken only once one of the [`SILENT_FILES`] files of the server before
/// it is known not to have failed so; the first ones are taken at once. So exactly
/// those files are asked for that would be if they were read one after the
/// other, whatever the order of the answers: one behind as many such files in a
/// row is not. While one server is waited for, the files of the others are read.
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
    /// Those that are not ready: they wait for an answer of the server.
    held: BTreeSet<usize>,
    /// The files ready or taken of which nothing is known yet.
    open: usize,
    /// It gave a file: it is never given up.
    gave: bool,
    /// How each file failed that did ([`Told::Failed`]).
    failed: HashMap<usize, (How, bool)>,
    /// How those failed for which it was given up.
    row: Row,
}

impl Turns {
    /// The turns of the files with these indices in the catalog, in order, and
    /// their servers. Without `give_up` every file is ready.
    pub(super) fn new(files: &[(usize, Server)], give_up: bool) -> Self {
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
                    gave: !give_up,
                    ..Asked::default()
                });
                state.servers.len() - 1
            });
            let asked = &mut state.servers[place];
            state.places.insert(*index, (place, asked.files.len()));
            if asked.gave || asked.files.len() < SILENT_FILES {
                state.ready.insert(*index);
                asked.open += 1;
            } else {
                asked.held.insert(*index);
            }
            asked.files.push(*index);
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
                state.ready.remove(&index);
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
        self.lock().ready.remove(&index)
    }

    /// What became of the file at `index`, which was taken. Returns the files
    /// that are given up with it: no one takes them, and whoever settled this
    /// one answers for them.
    pub(super) fn settle(&self, index: usize, told: Told) -> Vec<usize> {
        let given_up = self.lock().settle(index, told);
        self.changed.notify_all();
        given_up
    }

    /// How the files failed for which the server of the file at `index` was
    /// given up.
    pub(super) fn given_up_for(&self, index: usize) -> Row {
        let state = self.lock();
        let (place, _) = state.places[&index];
        state.servers[place].row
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
    fn settle(&mut self, index: usize, told: Told) -> Vec<usize> {
        let (place, nth) = self.places[&index];
        let asked = &mut self.servers[place];
        asked.open -= 1;
        asked.gave |= told == Told::Read;
        if let Told::Failed { how, led_on } = told {
            asked.failed.insert(nth, (how, led_on));
        }
        let freed = if asked.gave {
            asked.files.len()
        } else if told == Told::Answered {
            nth + 1 + SILENT_FILES
        } else {
            0
        };
        // Those before this one were freed before it was.
        for index in asked.files.iter().take(freed).skip(nth + 1) {
            if asked.held.remove(index) {
                self.ready.insert(*index);
                asked.open += 1;
            }
        }
        if asked.open > 0 {
            return Vec::new();
        }
        // Nothing is left that could free those that are held: the files just
        // before the first of them failed.
        let held = std::mem::take(&mut asked.held);
        if let Some(first) = held.first() {
            let (_, first) = self.places[first];
            let row = (first - SILENT_FILES..first).filter_map(|nth| asked.failed.get(&nth));
            for (how, led_on) in row {
                match how {
                    How::Silent => asked.row.how.silent = true,
                    How::Unfinished => asked.row.how.unfinished = true,
                    How::Overloaded => asked.row.how.overloaded = true,
                }
                asked.row.led_on |= led_on;
            }
        }
        held.into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SILENT: Told = Told::Failed {
        how: How::Silent,
        led_on: false,
    };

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
        Turns::new(&files, give_up)
    }

    fn take(turns: &Turns, count: usize) -> Vec<usize> {
        (0..count).map(|_| turns.take().unwrap()).collect()
    }

    /// A file before one that failed is given, though it is taken after the
    /// failure is known: its error is the one to tell. Those after it are not.
    #[test]
    fn a_file_before_one_that_failed_is_still_read() {
        let files = [3, 5, 6, 8, 9].map(|index| (index, server("a")));
        let turns = Turns::new(&files, false);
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
                assert!(turns.settle(index, SILENT).is_empty());
            }
            assert_eq!(turns.settle(last, SILENT), [3, 5]);
            assert_eq!(turns.take(), Some(6));
            assert_eq!(turns.take(), None);
        }
    }

    /// One file read, whenever it is, and its server is never given up.
    #[test]
    fn a_server_that_gave_a_file_is_never_given_up() {
        for read in 0..3 {
            let turns = turns("aaaaaaaa", true);
            assert_eq!(take(&turns, 3), [0, 1, 2]);
            for index in 0..3 {
                let told = if index == read { Told::Read } else { SILENT };
                assert!(turns.settle(index, told).is_empty());
            }
            assert_eq!(take(&turns, 5), [3, 4, 5, 6, 7]);
            for index in 3..8 {
                assert!(turns.settle(index, SILENT).is_empty());
            }
        }
    }

    /// While a server gives no file, an answer frees the three files after its
    /// own, a silent one none, and the last that is known decides.
    #[test]
    fn a_server_that_stops_answering() {
        for then in [SILENT, Told::Answered, Told::Read] {
            let turns = turns("aaaaaaaaaaaa", true);
            assert_eq!(take(&turns, 3), [0, 1, 2]);
            assert!(turns.settle(1, Told::Answered).is_empty());
            assert_eq!(take(&turns, 2), [3, 4]);
            assert_eq!(turns.lock().ready.len(), 0);
            for index in [0, 2, 3] {
                assert!(turns.settle(index, SILENT).is_empty());
            }
            let given_up = turns.settle(4, then);
            let ready = Vec::from_iter(turns.lock().ready.clone());
            let (freed, named) = match then {
                Told::Failed { .. } => (5..5, 5..12),
                Told::Answered => (5..8, 0..0),
                Told::Read => (5..12, 0..0),
            };
            assert_eq!((ready, given_up), (freed.collect(), named.collect()));
        }
    }

    /// What is told of the row is that of its own three files, not of those
    /// before an answer.
    #[test]
    fn what_is_told_of_the_row() {
        let turns = turns("aaaaaaaaaa", true);
        assert_eq!(take(&turns, 3), [0, 1, 2]);
        turns.settle(
            0,
            Told::Failed {
                how: How::Overloaded,
                led_on: true,
            },
        );
        turns.settle(1, Told::Answered);
        turns.settle(2, SILENT);
        assert_eq!(take(&turns, 2), [3, 4]);
        turns.settle(4, SILENT);
        assert_eq!(turns.settle(3, SILENT), [5, 6, 7, 8, 9]);
        let Row { how, led_on } = turns.given_up_for(9);
        assert!(!led_on);
        assert_eq!(how.to_string(), "did not answer");
    }

    /// Whichever of the files taken is known next, those that are asked for are
    /// those that are when one is read after the other.
    #[test]
    fn the_order_of_the_answers_changes_nothing() {
        const FILES: usize = 7;
        let kinds = [SILENT, Told::Answered, Told::Read];
        let run = |told: &[Told], at_once: usize, pick: usize| {
            let turns = turns(&"a".repeat(FILES), true);
            let (mut taken, mut asked, mut given_up) = (Vec::new(), Vec::new(), Vec::new());
            loop {
                while taken.len() < at_once {
                    let Some(next) = turns.lock().ready.first().copied() else {
                        break;
                    };
                    assert!(turns.take_in_order(next));
                    taken.push(next);
                }
                if taken.is_empty() {
                    break;
                }
                // The first of them, one between, or the last.
                let index = taken.remove(pick * (taken.len() - 1) / 2);
                asked.push(index);
                given_up.extend(turns.settle(index, told[index]));
            }
            asked.sort_unstable();
            assert!([&asked[..], &given_up].concat().into_iter().eq(0..FILES));
            asked
        };
        for case in 0..3_usize.pow(7) {
            let mut left = case;
            let told = [(); FILES].map(|()| {
                let kind = kinds[left % 3];
                left /= 3;
                kind
            });
            let one_by_one = run(&told, 1, 0);
            for at_once in [2, 3, FILES] {
                for pick in 0..3 {
                    assert_eq!(run(&told, at_once, pick), one_by_one, "{told:?}");
                }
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
        assert!((0..6).all(|index| turns.settle(index, SILENT).is_empty()));
    }

    /// The scheme, the host in any case and the port, given or not; of S3 the
    /// bucket.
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
        assert_eq!(of("s3://one/x.las"), of("/vsis3/one/b/y.las"));
        assert_ne!(of("s3://one/x.las"), of("s3://two/x.las"));
        assert_eq!(of("s3://one/x.las").name(), "s3://one");
        assert_eq!(Server::of(&Location::Local("a.las".into())), None);
    }
}
