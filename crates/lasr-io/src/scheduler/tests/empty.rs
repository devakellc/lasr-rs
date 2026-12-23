//! An answer of status 200 without a byte in place of a tile or a hierarchy
//! page of an EPT dataset (D176): retried as a 503 is (IO-9), and of the run
//! when it stays empty (IO-17).

use super::*;
use crate::ept::{EptDataset, EptQuery, MissingUnits};
use crate::source::ByteSources;

const PAGE: &str = "/ept-hierarchy/1-1-0-0.json";
const TILE: &str = "/ept-data/2-1-1-0.laz";
const PROBE: &str = "/ept-data/0-0-0-0.laz";

/// The three ways in which a server sends nothing: a length of 0, chunks
/// without any, and a connection that ends after the headers.
fn empties() -> [Fault; 3] {
    [
        Fault::ContentLength(0),
        Fault::Chunked(Some(0)),
        Fault::Unframed(Some(0)),
    ]
}

/// The synthetic dataset on the server of a rig, its sources, and its
/// location.
struct Served {
    rig: Rig,
    sources: Arc<ByteSources>,
    location: Location,
}

impl Served {
    fn new(http: &HttpSettings) -> Self {
        let rig = Rig::with_http(http, Jitter::fixed([1.0]));
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/data/synthetic/pdrf6/ept"
        );
        rig.server.serve_dir(path);
        let sources = Arc::new(ByteSources::with_scheduler(Arc::clone(&rig.scheduler)));
        let location = Location::parse(&rig.server.url("/ept.json")).unwrap();
        Self {
            rig,
            sources,
            location,
        }
    }

    fn open(&self) -> mpsc::Receiver<Result<EptDataset, Error>> {
        let (sources, location) = (Arc::clone(&self.sources), self.location.clone());
        background(move || EptDataset::open(&sources, &location, MissingUnits::Skip))
    }

    /// Reads the points of every tile, and counts them.
    fn read(&self, ept: &Arc<EptDataset>) -> mpsc::Receiver<Result<u64, Error>> {
        let (sources, ept) = (Arc::clone(&self.sources), Arc::clone(ept));
        background(move || {
            let nodes = ept.nodes(&sources, &EptQuery::default())?;
            let mut points = 0;
            for tile in ept.tiles(&sources, &nodes)? {
                points += tile?.open()?.map_or(0, |file| file.point_count());
            }
            Ok(points)
        })
    }

    fn requests(&self, path: &str) -> usize {
        let seen = self.rig.server.seen();
        seen.iter().filter(|seen| seen.path() == path).count()
    }

    /// Opens the dataset and reads it, `faults` being the answers for `path`
    /// from its first request on, and follows `retries` retries.
    fn run(
        &self,
        path: &str,
        faults: Vec<Fault>,
        retries: usize,
    ) -> (Vec<Duration>, Result<u64, Error>) {
        let spoil = || self.rig.server.faults(path, faults.clone());
        if path == PROBE {
            spoil();
        }
        let opened = self.open();
        let mut waits = Vec::new();
        if path == PROBE {
            waits = self.rig.follow_retries(retries);
        }
        let ept = match within(&opened) {
            Ok(ept) => Arc::new(ept),
            Err(error) => return (waits, Err(error)),
        };
        let read = if path == PROBE {
            self.read(&ept)
        } else {
            spoil();
            let read = self.read(&ept);
            waits = self.rig.follow_retries(retries);
            read
        };
        let read = within(&read);
        assert!(ept.skipped().is_empty(), "{path}");
        (waits, read)
    }
}

/// As many as the tiles of the dataset have, read without a fault.
fn all_points() -> u64 {
    let served = Served::new(&HttpSettings::default());
    let ept = Arc::new(within(&served.open()).unwrap());
    let points = within(&served.read(&ept)).unwrap();
    assert!(points > 0);
    points
}

/// Empty once, then whole: the read waits out the first back-off of IO-9 and
/// goes on, with nothing left out. The counters show a retry like any other,
/// and no throttling answer; the limit of IO-6 is halved, as by any failure
/// that IO-9 retries.
#[test]
fn an_empty_answer_is_retried_and_the_read_goes_on() {
    let points = all_points();
    for path in [PAGE, TILE, PROBE] {
        for empty in empties() {
            let served = Served::new(&HttpSettings::default());
            let (waits, read) = served.run(path, vec![empty.clone()], 1);
            assert_eq!(read.unwrap(), points, "{path} {empty:?}");
            assert_eq!(waits, [Duration::from_millis(200)], "{path} {empty:?}");
            let total = served.rig.scheduler.counts().total;
            let kinds = [&total.metadata, &total.points];
            let of = if path == PAGE { [1, 0] } else { [0, 1] };
            assert_eq!(kinds.map(|kind| kind.retries), of, "{path} {empty:?}");
            assert_eq!(kinds.map(|kind| kind.throttled), [0, 0]);
            assert_eq!(served.rig.scheduler.limit(), 4, "{path} {empty:?}");
        }
    }
}

/// Empty to the end: the five waits of IO-9, then an error of the run that
/// says that the answer stayed empty, though units may be missing. A 503 on the
/// way takes one of the same five retries. Nothing is kept of it: asked again,
/// the server is asked again.
#[test]
fn an_answer_that_stays_empty_ends_the_run() {
    let ms = Duration::from_millis;
    let points = all_points();
    let mixed = [vec![Fault::Status(503); 3], empties().to_vec()].concat();
    for path in [PAGE, TILE, PROBE] {
        for (faults, throttled) in [(vec![Fault::ContentLength(0); 6], 0), (mixed.clone(), 3)] {
            let served = Served::new(&HttpSettings::default());
            let (waits, read) = served.run(path, faults, 5);
            assert_eq!(waits, [ms(200), ms(400), ms(800), ms(1600), ms(3200)]);
            let error = read.unwrap_err();
            assert_eq!(error.failure(), Some(Failure::Empty), "{error}");
            assert!(error.concerns_run() && !error.ended_run(), "{error}");
            let text = error.to_string();
            for words in [path, "the answer stayed empty, 0 bytes", "(6 attempts)"] {
                assert!(text.contains(words), "{text}");
            }
            assert_eq!(served.requests(path), 6);
            let total = served.rig.scheduler.counts().total;
            assert_eq!(total.metadata.retries + total.points.retries, 5);
            let counted = total.metadata.throttled + total.points.throttled;
            assert_eq!(counted, throttled);
            let ept = Arc::new(within(&served.open()).unwrap());
            assert_eq!(within(&served.read(&ept)).unwrap(), points);
        }
    }
}

/// Two datasets opened from one location, read at once: the reads of a page
/// wait for one request and its one retry, and those of a tile make a request
/// each, whose retries are their own.
#[test]
fn two_readers_of_a_unit_that_came_empty() {
    let points = all_points();
    for (path, requests, retries) in [(PAGE, 1, 1), (TILE, 2, 2)] {
        for lasting in [false, true] {
            let served = Served::new(&HttpSettings::default());
            let epts = [(), ()].map(|()| Arc::new(within(&served.open()).unwrap()));
            let rounds = if lasting { 6 } else { 1 };
            let faults = vec![Fault::ContentLength(0); rounds * requests];
            served.rig.server.faults(path, faults);
            let reads = epts.each_ref().map(|ept| served.read(ept));
            if path == PAGE {
                // Else the second might come after the last retry.
                wait_for("both reads waiting for the page", || {
                    served.rig.scheduler.metadata_waiting() == 2
                });
            }
            for _ in 0..rounds.min(5) {
                wait_for("the retries waiting", || {
                    served.rig.scheduler.in_flight() == 0
                        && served.rig.scheduler.deadlines().len() == retries
                });
                let last = *served.rig.scheduler.deadlines().last().unwrap();
                served.rig.clock.advance(last - served.rig.clock.now());
            }
            for read in reads.iter().map(within) {
                if lasting {
                    let error = read.unwrap_err();
                    assert_eq!(error.failure(), Some(Failure::Empty), "{error}");
                } else {
                    assert_eq!(read.unwrap(), points);
                }
            }
            assert!(epts.iter().all(|ept| ept.skipped().is_empty()));
            let answered = if lasting { 0 } else { requests };
            assert_eq!(served.requests(path), rounds * requests + answered);
        }
    }
}

/// A cancel while the retry waits ends the read at once, as cancelled, and no
/// request follows.
#[test]
fn a_cancel_while_the_retry_of_an_empty_answer_waits() {
    for path in [PAGE, TILE, PROBE] {
        let served = Served::new(&HttpSettings::default());
        let empty = || served.rig.server.faults(path, [Fault::ContentLength(0)]);
        let waiting = || {
            wait_for("the retry waiting", || {
                served.rig.scheduler.in_flight() == 0 && served.rig.scheduler.deadlines().len() == 1
            });
            served.rig.scheduler.cancel();
        };
        let error = if path == PROBE {
            empty();
            let opened = served.open();
            waiting();
            within(&opened).map(|_| ()).unwrap_err()
        } else {
            let ept = Arc::new(within(&served.open()).unwrap());
            empty();
            let read = served.read(&ept);
            waiting();
            let error = within(&read).unwrap_err();
            assert!(ept.skipped().is_empty());
            error
        };
        assert!(matches!(error, Error::Cancelled { .. }), "{error}");
        assert_eq!(served.requests(path), 1);
        let total = served.rig.scheduler.counts().total;
        assert_eq!(total.metadata.retries + total.points.retries, 0);
    }
}

/// What other readers ask for may be empty: the `ept.json` of a dataset, any
/// object read whole or in part. It is given as it came, and its length is 0.
#[test]
fn only_units_are_never_empty() {
    let served = Served::new(&HttpSettings::default());
    served
        .rig
        .server
        .faults("/ept.json", [Fault::ContentLength(0)]);
    let error = within(&served.open()).unwrap_err();
    assert!(matches!(error, Error::InvalidEpt { .. }), "{error}");
    served.rig.server.put("/empty", "");
    let location = Location::parse(&served.rig.server.url("/empty")).unwrap();
    for whole in [true, false] {
        let source = served.sources.open(&location).unwrap();
        let read = {
            let source = Arc::clone(&source);
            background(move || {
                if whole {
                    source.read_all(MOST)
                } else {
                    source.read(0..100)
                }
            })
        };
        assert!(within(&read).unwrap().is_empty());
        assert_eq!(source.length(), Some(0));
    }
    assert_eq!(served.rig.scheduler.counts().total.points.retries, 0);
    assert_eq!(served.rig.scheduler.limit(), 8);
}
