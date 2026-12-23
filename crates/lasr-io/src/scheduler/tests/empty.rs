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

/// The root page of this dataset names `count` pages below it, asked for
/// together, at these paths.
fn pages(served: &Served, count: usize) -> Vec<String> {
    let keys: Vec<_> = (0..count).map(|x| format!("5-{x}-0-0")).collect();
    let listed: String = keys.iter().map(|key| format!(r#","{key}":-1"#)).collect();
    let root = format!(r#"{{"0-0-0-0":31{listed}}}"#);
    served.rig.server.put("/ept-hierarchy/0-0-0-0.json", root);
    let path = |key| format!("/ept-hierarchy/{key}.json");
    keys.into_iter().map(path).collect()
}

/// A page of [`pages`] that holds its own node.
fn page(x: usize) -> String {
    format!(r#"{{"5-{x}-0-0":7}}"#)
}

fn nodes(served: &Served, ept: &Arc<EptDataset>) -> mpsc::Receiver<Result<usize, Error>> {
    let (sources, ept) = (Arc::clone(&served.sources), Arc::clone(ept));
    background(move || {
        let nodes = ept.nodes(&sources, &EptQuery::default())?;
        Ok(nodes.len())
    })
}

/// Lets the answers held for `count` requests go, one of which waits.
fn let_go(served: &Served, count: usize) {
    let others: Vec<_> = (1..count).map(|i| format!("/go/{count}/{i}")).collect();
    for path in &others {
        served.rig.server.put(path, "x");
        served.rig.server.faults(path, [Fault::Hold(count)]);
    }
    let read = within(&served.rig.read_all(&others));
    assert!(read.iter().all(Result::is_ok));
}

/// Pages of one depth are asked for together. When something else comes for
/// all of them, the query ends with the error of one, and none of the others is
/// kept: once the server is well, the next query reads them all, also when some
/// of the old requests are still in flight.
#[test]
fn nothing_is_kept_of_pages_asked_for_together() {
    let http = HttpSettings {
        scheduler: SchedulerSettings {
            backoff: Duration::ZERO,
            ..SchedulerSettings::default()
        },
        ..HttpSettings::default()
    };
    for (sent, words) in [
        ("<html>S3CR3T</html>", "HTML or XML"),
        ("", "stayed empty, 0 bytes"),
        (r#"{"error":"S3CR3T"}"#, "names none"),
    ] {
        let served = Served::new(&http);
        let paths = pages(&served, 8);
        let ept = Arc::new(within(&served.open()).unwrap());
        paths
            .iter()
            .for_each(|path| served.rig.server.put(path, sent));
        for _ in 0..2 {
            let error = within(&nodes(&served, &ept)).unwrap_err();
            assert!(error.concerns_run(), "{error:?}");
            assert!(error.to_string().contains(words), "{error}");
            assert!(!error.to_string().contains("S3CR3T"), "{error}");
        }
        assert_eq!(served.rig.scheduler.metadata_waiting(), 0);
        for (x, path) in paths.iter().enumerate() {
            served.rig.server.put(path, page(x));
        }
        assert_eq!(within(&nodes(&served, &ept)).unwrap(), 9);
        assert!(ept.skipped().is_empty());
    }
}

/// The query ends at the first answer that is no page, while the answer for
/// another page is still held: that one is not kept when it comes.
#[test]
fn a_query_ends_at_the_first_answer_that_is_no_page() {
    let served = Served::new(&HttpSettings::default());
    let paths = pages(&served, 2);
    let ept = Arc::new(within(&served.open()).unwrap());
    let server = &served.rig.server;
    paths.iter().for_each(|path| server.put(path, "<html/>"));
    server.faults(&paths[0], [Fault::Hold(3)]);
    server.faults(&paths[1], [Fault::Hold(2)]);
    let query = nodes(&served, &ept);
    wait_for("both pages at the server", || {
        served.requests(&paths[0]) == 1 && served.requests(&paths[1]) == 1
    });
    let_go(&served, 3);
    let error = within(&query).unwrap_err();
    assert!(matches!(error, Error::NotTheFile { .. }), "{error:?}");
    assert!(error.to_string().contains(&paths[0]), "{error}");
    assert_eq!(served.rig.scheduler.in_flight(), 1);
    let_go(&served, 2);
    wait_for("nothing in flight", || {
        served.rig.scheduler.in_flight() == 0
    });
    (0..2).for_each(|x| server.put(&paths[x], page(x)));
    assert_eq!(within(&nodes(&served, &ept)).unwrap(), 3);
    assert_eq!(served.requests(&paths[1]), 2);
}

/// An empty page whose reader is gone is not asked for again (IO-11): neither
/// when the reader goes while the retry waits, nor when it goes before the
/// answer comes. The next reader has a request of its own.
#[test]
fn an_empty_page_that_nobody_waits_for_is_not_retried() {
    for in_flight in [false, true] {
        let served = Served::new(&HttpSettings::default());
        let rig = &served.rig;
        let empty = Fault::ContentLength(0);
        let fault = if in_flight {
            Fault::HoldThen(2, Box::new(empty))
        } else {
            empty
        };
        rig.server.faults(PAGE, [fault]);
        let batch = Batch::new([page_read(&served)]);
        if in_flight {
            wait_for("the request at the server", || served.requests(PAGE) == 1);
            drop(batch);
            let_go(&served, 2);
        } else {
            wait_for("the retry waiting", || rig.scheduler.deadlines().len() == 1);
            drop(batch);
        }
        wait_for("nothing in flight", || rig.scheduler.in_flight() == 0);
        assert_eq!(rig.scheduler.waiting(), 0);
        assert_eq!(rig.scheduler.metadata_waiting(), 0);
        rig.clock.advance(SECOND);
        assert_eq!(rig.scheduler.in_flight(), 0);
        assert_eq!(served.requests(PAGE), 1);
        assert_eq!(rig.scheduler.counts().total.metadata.retries, 0);
        let mut batch = Batch::new([page_read(&served)]);
        let read = background(move || batch.next());
        assert!(!within(&read).unwrap().1.unwrap().is_empty());
        assert_eq!(served.requests(PAGE), 2);
    }
}

/// A read of [`PAGE`] as a query reads it, from a source of its own.
fn page_read(served: &Served) -> BatchRead {
    let location = Location::parse(&served.rig.server.url(PAGE)).unwrap();
    let source = served.sources.open_unit(&location).unwrap();
    BatchRead::whole(source, ReadKind::Metadata, MOST)
}

/// A source that joins the request of another learns from its answer (IO-1),
/// and from an empty one nothing: no length after it, and that of the page
/// after the retry.
#[test]
fn an_empty_answer_teaches_nobody_a_length() {
    let served = Served::new(&HttpSettings::default());
    let rig = &served.rig;
    rig.server.faults(PAGE, [Fault::ContentLength(0)]);
    let reads = [page_read(&served), page_read(&served)];
    let sources = reads.each_ref().map(|read| Arc::clone(&read.source));
    let batches = reads.map(|read| Batch::new([read]));
    wait_for("the retry waiting", || rig.scheduler.deadlines().len() == 1);
    assert_eq!(rig.scheduler.metadata_waiting(), 2);
    assert_eq!(sources.each_ref().map(|s| s.length()), [None, None]);
    rig.clock.advance(Duration::from_millis(200));
    for (mut batch, source) in batches.into_iter().zip(&sources) {
        let read = background(move || batch.next());
        let bytes = within(&read).unwrap().1.unwrap();
        assert_eq!(source.length(), Some(bytes.len() as u64));
    }
    assert_eq!(served.requests(PAGE), 2);
}

/// A query that ends at one page leaves the request of another in flight. The
/// next query asks for that page itself (IO-11), and is not given the failure
/// of the old request, which ends later.
#[test]
fn a_query_after_one_that_ended_asks_for_every_page() {
    let http = HttpSettings {
        scheduler: SchedulerSettings {
            retries: 0,
            ..SchedulerSettings::default()
        },
        ..HttpSettings::default()
    };
    let served = Served::new(&http);
    let paths = pages(&served, 2);
    let ept = Arc::new(within(&served.open()).unwrap());
    let server = &served.rig.server;
    let held = Fault::HoldThen(2, Box::new(Fault::ContentLength(0)));
    server.faults(&paths[1], [held]);
    server.faults(
        &paths[0],
        [Fault::HoldThen(3, Box::new(Fault::ContentLength(0)))],
    );
    // The first page is answered once the second is at the server.
    let first = nodes(&served, &ept);
    wait_for("both pages at the server", || {
        served.requests(&paths[0]) == 1 && served.requests(&paths[1]) == 1
    });
    (0..2).for_each(|x| server.put(&paths[x], page(x)));
    let_go(&served, 3);
    let error = within(&first).unwrap_err();
    assert!(error.to_string().contains(&paths[0]), "{error}");

    assert_eq!(served.rig.scheduler.in_flight(), 1);
    assert_eq!(within(&nodes(&served, &ept)).unwrap(), 3);
    assert_eq!(served.requests(&paths[1]), 2);
    let_go(&served, 2);
    wait_for("nothing in flight", || {
        served.rig.scheduler.in_flight() == 0
    });
    assert_eq!(within(&nodes(&served, &ept)).unwrap(), 3);
    assert_eq!(served.requests(&paths[1]), 2);
}

/// A foreign answer ends the query at once, though the server is silent about
/// every other page: nothing waits for those, which only the end of the client
/// ends here.
#[test]
fn a_foreign_answer_beside_pages_that_never_come() {
    let served = Served::new(&HttpSettings {
        read_timeout: Duration::from_secs(3600),
        headers_timeout: Duration::from_secs(3600),
        min_body_rate: 0,
        ..HttpSettings::default()
    });
    let paths = pages(&served, 25);
    let ept = Arc::new(within(&served.open()).unwrap());
    served.rig.server.put(&paths[0], "<html/>");
    for path in &paths[1..] {
        served.rig.server.faults(path, [Fault::Stall]);
    }
    let error = within(&nodes(&served, &ept)).unwrap_err();
    assert!(matches!(error, Error::NotTheFile { .. }), "{error:?}");
    assert!(served.rig.scheduler.in_flight() >= 1);
    assert_eq!(served.rig.scheduler.waiting(), 0);
    assert_eq!(served.rig.scheduler.metadata_waiting(), 0);
}

/// Pages that arrived before the error that ends their query are not kept
/// either, whatever the error is: the server that failed may have sent something
/// else for them. Another dataset of the run asks for them again; the one that
/// read them has their nodes.
#[test]
fn pages_that_came_before_an_error_are_asked_for_again() {
    for (fault, words) in [
        (Fault::Status(400), "400"),
        (
            Fault::Refuse {
                status: 200,
                headers: Vec::new(),
                body: "<html/>".to_owned(),
            },
            "HTML",
        ),
    ] {
        let served = Served::new(&HttpSettings::default());
        let paths = pages(&served, 2);
        let ept = Arc::new(within(&served.open()).unwrap());
        let other = Arc::new(within(&served.open()).unwrap());
        (0..2).for_each(|x| served.rig.server.put(&paths[x], page(x)));
        let held = Fault::HoldThen(2, Box::new(fault));
        served.rig.server.faults(&paths[1], [held]);
        let query = nodes(&served, &ept);
        wait_for("the first page to come, the second at the server", || {
            served.requests(&paths[0]) == 1
                && served.requests(&paths[1]) == 1
                && served.rig.scheduler.in_flight() == 1
        });
        let_go(&served, 2);
        let error = within(&query).unwrap_err();
        assert!(error.to_string().contains(words), "{error}");
        assert_eq!(within(&nodes(&served, &ept)).unwrap(), 3);
        assert_eq!(served.requests(&paths[0]), 1);
        assert_eq!(within(&nodes(&served, &other)).unwrap(), 3);
        assert_eq!(served.requests(&paths[0]), 2);
    }
}
