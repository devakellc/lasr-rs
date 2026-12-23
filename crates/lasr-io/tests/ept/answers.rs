//! What each answer of a server means for the units of a dataset (IO-17): for
//! a hierarchy page and a tile that a query reads, and for a page and a tile
//! that the search for the probe tile reads, with leave to skip units and
//! without. Absent, refused or damaged, a unit is left out (D91, D158); an
//! answer that leaves open whether it is there (D149, D154), or that is no
//! such unit at all (D163, D165), ends the run and leaves nothing behind.
//!
//! A test that binds a server and sources drops the sources first: on Windows
//! a server cannot stop before its clients.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use lasr_io::ept::{EptDataset, EptQuery, MissingUnits};
use lasr_io::{ByteSources, Environment, Error, Failure, HttpSettings, Location};

use super::missing::{BELOW, others};
use super::test_server::{Fault, Seen, TestServer};
use super::{Row, SYNTHETIC, golden, key, read, rows};

/// What a server sends in place of a file once a session has expired.
const SIGN_IN: &str = "<!DOCTYPE html>\n<html><body>Sign in, S3CR3T</body></html>";

/// The query string of a signed link, whose parts no message may show.
const SIGNED: &str = "?X-Sig=S3CR3T&X-Expires=T1M3";

const BOTH: [MissingUnits; 2] = [MissingUnits::Fail, MissingUnits::Skip];

/// The points of the dataset with a unit or without it.
type Read = BTreeMap<(&'static str, bool, bool), Arc<Vec<Row>>>;

/// Which unit of the synthetic dataset a server answers otherwise for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Unit {
    /// A page that a query reads.
    Page,
    /// A tile that a query reads.
    Tile,
    /// The first tile that the search for the probe tile tries.
    Probe,
    /// A page that this search reads: the root page lists nothing but it.
    PageOfSearch,
}

const UNITS: [Unit; 4] = [Unit::Page, Unit::Tile, Unit::Probe, Unit::PageOfSearch];

impl Unit {
    fn path(self) -> &'static str {
        match self {
            Self::Page | Self::PageOfSearch => "/ept-hierarchy/1-1-0-0.json",
            Self::Tile => "/ept-data/2-1-1-0.laz",
            Self::Probe => "/ept-data/0-0-0-0.laz",
        }
    }

    fn is_page(self) -> bool {
        matches!(self, Self::Page | Self::PageOfSearch)
    }

    /// Whether it is read when the dataset is opened.
    fn is_of_the_search(self) -> bool {
        matches!(self, Self::Probe | Self::PageOfSearch)
    }

    fn serve(self) -> TestServer {
        let server = TestServer::start();
        server.serve_dir(golden::path(SYNTHETIC));
        if self == Self::PageOfSearch {
            server.put(
                "/ept-hierarchy/0-0-0-0.json",
                r#"{"1-1-0-0":-1,"2-1-0-0":639}"#,
            );
        }
        server
    }

    /// The points of the dataset, without the unit or with it. They are read
    /// once for all tests.
    fn points(self, with: bool) -> Arc<Vec<Row>> {
        static READ: Mutex<Read> = Mutex::new(BTreeMap::new());
        let name = (self.path(), self == Self::PageOfSearch, with);
        let mut read = READ.lock().unwrap_or_else(PoisonError::into_inner);
        let points = read.entry(name);
        Arc::clone(points.or_insert_with(|| Arc::new(self.read_points(with))))
    }

    fn read_points(self, with: bool) -> Vec<Row> {
        let all = [
            "0-0-0-0", "1-0-0-0", "2-1-0-0", "2-1-0-1", "2-1-1-0", "2-1-1-1",
        ];
        let without: Vec<&str> = match (self, with) {
            (Self::PageOfSearch, _) => {
                let mut without: Vec<_> = all.into_iter().filter(|k| *k != "2-1-0-0").collect();
                if !with {
                    without.extend(BELOW);
                }
                without
            }
            (_, true) => Vec::new(),
            (Self::Page, _) => BELOW.to_vec(),
            (Self::Tile, _) => vec!["2-1-1-0"],
            (Self::Probe, _) => vec!["0-0-0-0"],
        };
        others(&without)
    }
}

/// Sources that try a request twice.
fn sources() -> ByteSources {
    patient(Duration::from_secs(30), 1)
}

fn patient(read_timeout: Duration, retries: u32) -> ByteSources {
    let mut settings = HttpSettings::default();
    settings.read_timeout = read_timeout;
    settings.scheduler.backoff = Duration::from_millis(1);
    settings.scheduler.retries = retries;
    ByteSources::new(settings, Environment::default())
}

fn link(server: &TestServer, query: &str) -> Location {
    Location::parse(&(server.url("/ept.json") + query)).unwrap()
}

fn is_clean(error: &Error) {
    let shown = format!("{error} {error:?}");
    for secret in ["S3CR3T", "X-Sig", "X-Expires", "T1M3", "Sign in", "DOCTYPE"] {
        assert!(!shown.contains(secret), "{secret} in {shown}");
    }
}

fn everything(ept: &EptDataset, sources: &ByteSources) -> Result<Vec<Row>, Error> {
    let clouds = read(ept, sources, &EptQuery::default())?;
    Ok(rows(clouds.iter().map(|(_, cloud)| cloud)))
}

/// The answers of `spoil` for the unit end the run, whatever may be missing:
/// the error is of the run and names the unit, and nothing is listed. Once
/// `heal` has made the server answer as before, the same dataset, or the same
/// sources when it could not be opened, read everything.
fn ends_the_run(
    unit: Unit,
    query: &str,
    sources: impl Fn() -> ByteSources,
    spoil: impl Fn(&TestServer),
    heal: impl Fn(&TestServer),
) -> Vec<Error> {
    BOTH.map(|missing| {
        let server = unit.serve();
        let sources = sources();
        let location = link(&server, query);
        let open = || EptDataset::open(&sources, &location, missing);
        let (error, ept) = if unit.is_of_the_search() {
            spoil(&server);
            let error = open().expect_err("it was opened");
            heal(&server);
            (error, open().unwrap())
        } else {
            let ept = open().unwrap();
            spoil(&server);
            let error = everything(&ept, &sources).expect_err("it was read");
            heal(&server);
            (error, ept)
        };
        assert!(error.concerns_run() && !error.ended_run(), "{error}");
        let name = unit.path().rsplit('/').next().unwrap();
        assert!(error.to_string().contains(name), "{error}");
        is_clean(&error);
        assert!(ept.skipped().is_empty(), "{unit:?} {error}");
        assert!(ept.warnings().is_empty(), "{:?}", ept.warnings());
        let probe = if unit == Unit::PageOfSearch {
            "1-1-0-0"
        } else {
            "0-0-0-0"
        };
        assert_eq!(ept.probe().0.key(), key(probe));
        let read = everything(&ept, &sources).unwrap();
        assert_eq!(read, *unit.points(true), "{unit:?} {error}");
        error
    })
    .into()
}

/// The answers of `spoil` are of the unit alone: it is left out and listed, or
/// the read fails with an error that is not of the run. The first tile that
/// the search for the probe tile tries is passed over in both cases.
fn leaves_the_unit_out(unit: Unit, query: &str, spoil: impl Fn(&TestServer)) {
    for missing in BOTH {
        let server = unit.serve();
        let sources = sources();
        let location = link(&server, query);
        let open = || EptDataset::open(&sources, &location, missing);
        let ept = if unit.is_of_the_search() {
            spoil(&server);
            open()
        } else {
            let ept = open();
            spoil(&server);
            ept
        };
        let done = ept.and_then(|ept| {
            if unit == Unit::Probe {
                assert_eq!(ept.probe().0.key(), key("1-0-0-0"), "{missing:?}");
            }
            let read = everything(&ept, &sources)?;
            Ok((read, ept.skipped()))
        });
        match (missing, done) {
            (MissingUnits::Fail, Err(error)) => {
                assert!(!error.concerns_run(), "{unit:?}: {error}");
                is_clean(&error);
            }
            (MissingUnits::Skip, Ok((read, skipped))) => {
                assert_eq!(read, *unit.points(false), "{unit:?}");
                assert_eq!(skipped.count(), 1, "{unit:?}");
                let name = skipped.named[0].location.to_string();
                assert!(name.ends_with(unit.path()), "{name}");
            }
            (_, done) => panic!("{unit:?} {missing:?}: {done:?}"),
        }
    }
}

/// An answer with status 200 and this body, in chunks.
fn body(text: &str) -> Fault {
    Fault::Refuse {
        status: 200,
        headers: Vec::new(),
        body: text.to_owned(),
    }
}

/// The error of an answer that was no unit, which came once and was no
/// failure of a request.
fn is_no_unit(errors: &[Error], unit: Unit, words: &str) {
    let is = if unit.is_page() {
        "no page of an EPT hierarchy"
    } else {
        "no LAS or LAZ file"
    };
    for error in errors {
        assert!(matches!(error, Error::NotTheFile { .. }), "{error:?}");
        let text = error.to_string();
        assert!(text.contains(is) && text.contains(words), "{text}");
    }
}

/// D163 and D165: what is no tile or no page at all ends the run and says what
/// came; asked for again, the page is requested again.
#[test]
fn what_is_no_unit_at_all_ends_the_run() {
    let html = format!("HTML or XML, {} bytes long", SIGN_IN.len());
    for unit in UNITS {
        for (text, words) in [
            (SIGN_IN, &*html),
            (" ", "something else, 1 byte long"),
            ("Session expired: S3CR3T", "something else, 23 bytes long"),
            ("[{\"error\":\"S3CR3T\"}]", "something else"),
            ("\"S3CR3T\"", "something else"),
            ("401", "something else"),
        ] {
            let spoil = |server: &TestServer| server.faults(unit.path(), [body(text)]);
            let errors = ends_the_run(unit, SIGNED, sources, spoil, |_| {});
            is_no_unit(&errors, unit, words);
        }
    }
    // Most often a redirect leads there.
    for unit in UNITS {
        let spoil = |server: &TestServer| {
            server.put("/sign-in", SIGN_IN);
            server.faults(
                unit.path(),
                [Fault::Redirect(302, "/sign-in?to=S3CR3T".into())],
            );
        };
        let errors = ends_the_run(unit, SIGNED, sources, spoil, |_| {});
        is_no_unit(&errors, unit, &html);
    }
    // What begins as the other kind of unit.
    for (unit, text) in [
        (Unit::Page, "LASF"),
        (Unit::PageOfSearch, "LASF"),
        (Unit::Tile, "{\"error\":\"session expired\"}"),
        (Unit::Probe, "{\"error\":\"session expired\"}"),
        (Unit::Tile, "LAS"),
        (Unit::Probe, "LAS"),
    ] {
        let spoil = |server: &TestServer| server.faults(unit.path(), [body(text)]);
        let errors = ends_the_run(unit, "", sources, spoil, |_| {});
        is_no_unit(&errors, unit, "something else");
    }
}

/// D171: so does JSON that is whole and names no node, in place of a page. The
/// page 1-1-0-0 lists its own node in every sound dataset, so that an object
/// without entries is none either.
#[test]
fn json_that_names_no_node_ends_the_run() {
    for unit in [Unit::Page, Unit::PageOfSearch] {
        for text in [
            r#"{"error":"session expired, S3CR3T"}"#,
            r#"{"S3CR3T":{"1-1-0-0":53}}"#,
            "\u{feff}{ }\n",
            "{}",
        ] {
            let spoil = |server: &TestServer| server.faults(unit.path(), [body(text)]);
            let errors = ends_the_run(unit, SIGNED, sources, spoil, |_| {});
            is_no_unit(&errors, unit, "a JSON object that names none");
        }
    }
}

/// An empty root page is that of a dataset without points, which its `ept.json`
/// may say too, and no answer to something else; a message in its place is.
#[test]
fn an_empty_root_page_is_a_page() {
    for (text, words, run) in [
        ("{}", "lists no tile with points", false),
        (
            r#"{"error":"S3CR3T"}"#,
            "a JSON object that names none",
            true,
        ),
    ] {
        for missing in BOTH {
            let server = Unit::Page.serve();
            let sources = sources();
            server.put("/ept-hierarchy/0-0-0-0.json", text);
            let location = link(&server, SIGNED);
            let error = EptDataset::open(&sources, &location, missing).unwrap_err();
            assert!(error.to_string().contains(words), "{error}");
            assert_eq!(error.concerns_run(), run, "{error}");
            is_clean(&error);
        }
    }
}

/// So does an answer without `Content-Length` or chunks that ends within the
/// first four bytes of a tile.
#[test]
fn an_answer_cut_before_it_begins_ends_the_run() {
    for unit in [Unit::Tile, Unit::Probe] {
        let spoil = |server: &TestServer| server.faults(unit.path(), [Fault::Unframed(Some(3))]);
        let errors = ends_the_run(unit, "", sources, spoil, |_| {});
        is_no_unit(&errors, unit, "3 bytes");
    }
}

/// The answer is judged as an answer first (IO-15): a body in an encoding that
/// nobody asked for, and one that is cut, are failures of the request,
/// whatever they hold.
#[test]
fn what_is_wrong_with_the_answer_comes_first() {
    let encoded = Fault::Refuse {
        status: 200,
        headers: vec![("Content-Encoding".into(), "gzip".into())],
        body: SIGN_IN.to_owned(),
    };
    let cut = Fault::RefuseCut(200, SIGN_IN.to_owned(), 20);
    for unit in UNITS {
        for (fault, failure, attempts) in [
            (&encoded, Failure::Final, 1),
            (&cut, Failure::ConnectionLost, 2),
        ] {
            let spoil =
                |server: &TestServer| server.faults(unit.path(), vec![fault.clone(); attempts]);
            for error in ends_the_run(unit, SIGNED, sources, spoil, |_| {}) {
                assert_eq!(error.failure(), Some(failure), "{error}");
            }
        }
    }
}

/// A unit that begins as one and is damaged is left out: a tile that is cut or
/// makes no sense after its first four bytes, a page that is cut or says what
/// has no meaning (D91), as long as one of its entries is named like a node or
/// its end is missing (D171).
#[test]
fn a_damaged_unit_is_left_out() {
    let tile = std::fs::read(golden::path(SYNTHETIC).join("ept-data/2-1-1-0.laz")).unwrap();
    let damaged = |unit: Unit| -> Vec<Vec<u8>> {
        if unit.is_page() {
            [
                "{",
                r#"{"1-1-0-0":53,"#,
                r#"{"error":"session expired""#,
                r#"{"error":"session expired","1-1-0-0":53}"#,
                r#"{"99-0-0-0":7}"#,
                // A template begins so, and is no JSON.
                "{{ login }}",
                "\u{feff} \r\n{\"1-1-0-0\":-1}",
                r#"{"1-1-0-0":53,"2-2-0-0":-2}"#,
            ]
            .map(|text| text.into())
            .into()
        } else {
            vec![
                b"LASF".to_vec(),
                [b"LASF", SIGN_IN.as_bytes()].concat(),
                tile[..100].to_vec(),
                tile[..tile.len() / 2].to_vec(),
            ]
        }
    };
    for unit in UNITS {
        for bytes in damaged(unit) {
            // The search tries the header of a tile alone, which half of one
            // has.
            if unit == Unit::Probe && bytes.len() == tile.len() / 2 {
                continue;
            }
            leaves_the_unit_out(unit, SIGNED, |server| {
                server.put(unit.path(), bytes.clone())
            });
        }
    }
}

/// D149: a failure that lasts after the retries, or that no retry mends, and
/// that leaves open whether the unit is there; an answer that stays empty among
/// them (D176), however it is framed.
#[test]
fn a_failure_of_the_server_ends_the_run() {
    for unit in UNITS {
        for (fault, failure, attempts) in [
            (Fault::Status(429), Failure::Throttled, 2),
            (Fault::Status(503), Failure::Throttled, 2),
            (Fault::Status(500), Failure::TransientStatus, 2),
            (Fault::Drop, Failure::ConnectionLost, 2),
            (Fault::Truncate(3), Failure::ConnectionLost, 2),
            (body(""), Failure::Empty, 2),
            (Fault::ContentLength(0), Failure::Empty, 2),
            (Fault::Unframed(Some(0)), Failure::Empty, 2),
            (Fault::Status(401), Failure::Final, 1),
            (Fault::Status(400), Failure::Final, 1),
            // To a read of the whole object, which asks for no range.
            (Fault::Status(416), Failure::Final, 1),
        ] {
            let spoil =
                |server: &TestServer| server.faults(unit.path(), vec![fault.clone(); attempts]);
            for error in ends_the_run(unit, "", sources, spoil, |_| {}) {
                assert_eq!(error.failure(), Some(failure), "{fault:?}: {error}");
            }
        }
    }
}

/// The same for a server that never answers, tried once for the sake of time.
#[test]
fn a_server_that_does_not_answer_ends_the_run() {
    std::thread::scope(|scope| {
        for unit in UNITS {
            scope.spawn(move || {
                let errors = ends_the_run(
                    unit,
                    "",
                    || patient(Duration::from_secs(1), 0),
                    |server| server.faults(unit.path(), [Fault::Stall]),
                    |_| {},
                );
                for error in errors {
                    assert_eq!(error.failure(), Some(Failure::Timeout), "{error}");
                }
            });
        }
    });
}

/// D154 and D158: 400, 401 and 403 of a signed link end the run, 404 leaves the
/// unit out, and so does 403 of a link without a query string or with an empty
/// one. A signature that only a redirect leads to counts too.
#[test]
fn a_signed_link_that_expires_ends_the_run() {
    for unit in UNITS {
        for status in [400, 401, 403] {
            let spoil = |server: &TestServer| server.faults(unit.path(), [Fault::Status(status)]);
            for error in ends_the_run(unit, SIGNED, sources, spoil, |_| {}) {
                assert_eq!(error.failure(), Some(Failure::Final), "{error}");
                assert!(error.to_string().contains("may have expired"), "{error}");
            }
        }
        for (query, status) in [
            (SIGNED, 404),
            (SIGNED, 410),
            ("", 404),
            ("", 403),
            ("?", 403),
        ] {
            // Two reads at most, each asked once: a dataset that is opened and
            // then read asks for its first tile again.
            leaves_the_unit_out(unit, query, |server| {
                server.faults(unit.path(), vec![Fault::Status(status); 2]);
            });
        }
        let moved = |server: &TestServer, query: &str, times| {
            let to = format!("/moved{query}");
            server.faults("/moved", vec![Fault::Status(403); times]);
            server.faults(unit.path(), vec![Fault::Redirect(302, to); times]);
        };
        ends_the_run(unit, "", sources, |server| moved(server, SIGNED, 1), |_| {});
        leaves_the_unit_out(unit, "", |server| moved(server, "", 2));
    }
}

/// The root page is never left out; that of a server in place of which
/// something else comes is an error of the run, so that no other dataset is
/// gone on to as if this one were damaged.
#[test]
fn a_root_page_that_is_none_ends_the_run() {
    for (text, run) in [(SIGN_IN, true), ("", true), ("[]", true), ("{", false)] {
        for missing in BOTH {
            let server = Unit::Page.serve();
            let sources = sources();
            // An empty answer is asked for again once (D176).
            let times = if text.is_empty() { 2 } else { 1 };
            let faults = vec![body(text); times];
            server.faults("/ept-hierarchy/0-0-0-0.json", faults);
            let open = || EptDataset::open(&sources, &link(&server, SIGNED), missing);
            let error = open().unwrap_err();
            assert_eq!(error.concerns_run(), run, "{error}");
            is_clean(&error);
        }
    }
}

/// Pages of one depth are asked for together. When something else comes for
/// all of them, the query ends with the error of one, and none of the others is
/// kept: once the server is well, the next query reads them all.
#[test]
fn nothing_is_kept_of_pages_asked_for_together() {
    let name = |x: usize| format!("/ept-hierarchy/3-{x}-0-0.json");
    for (sent, words) in [
        (SIGN_IN, "HTML or XML"),
        ("", "stayed empty, 0 bytes"),
        (r#"{"error":"S3CR3T"}"#, "names none"),
    ] {
        for missing in BOTH {
            let server = Unit::Page.serve();
            let sources = sources();
            let listed: String = (0..8).map(|x| format!(r#","3-{x}-0-0":-1"#)).collect();
            server.put(
                "/ept-hierarchy/0-0-0-0.json",
                format!(r#"{{"0-0-0-0":31{listed}}}"#),
            );
            (0..8).for_each(|x| server.put(&name(x), sent));
            let ept = EptDataset::open(&sources, &link(&server, SIGNED), missing).unwrap();
            for _ in 0..2 {
                let error = ept.nodes(&sources, &EptQuery::default()).unwrap_err();
                assert!(error.concerns_run(), "{error:?}");
                assert!(error.to_string().contains(words), "{error}");
                is_clean(&error);
            }
            for x in 0..8 {
                server.put(&name(x), format!(r#"{{"3-{x}-0-0":7}}"#));
            }
            let nodes = ept.nodes(&sources, &EptQuery::default()).unwrap();
            assert_eq!(nodes.len(), 9);
            assert!(ept.skipped().is_empty());
        }
    }
}

/// An `ept.json` that is none is never left out either: the dataset is not
/// opened. The error is one of the dataset, whatever came, and says what did
/// when that is no JSON object at all; it is not kept.
#[test]
fn an_ept_json_that_is_none_opens_nothing() {
    for text in [SIGN_IN, "", "[]", "{", r#"{"error":"session expired"}"#] {
        for missing in BOTH {
            let server = Unit::Page.serve();
            let sources = sources();
            server.faults("/ept.json", [body(text)]);
            let error = EptDataset::open(&sources, &link(&server, SIGNED), missing).unwrap_err();
            assert!(
                matches!(
                    error,
                    Error::InvalidEpt { .. } | Error::UnsupportedEpt { .. }
                ),
                "{error:?}"
            );
            assert!(error.to_string().contains("/ept.json"), "{error}");
            let told = error.to_string().contains("what came is no ept.json");
            assert_eq!(told, !text.starts_with('{'), "{error}");
            assert!(!error.concerns_run(), "{error}");
            is_clean(&error);
            if told {
                EptDataset::open(&sources, &link(&server, SIGNED), missing).unwrap();
            }
        }
    }
}

/// It ends the search for the probe tile in the middle of tiles or pages that
/// are passed over, with that error, and nothing after it is asked for.
#[test]
fn what_is_no_unit_ends_the_search_in_the_middle() {
    for (unit, end, points) in [("ept-hierarchy", ".json", -1), ("ept-data", ".laz", 7)] {
        let listed: Vec<String> = (1..=20)
            .map(|x| format!("\"9-{x}-0-0\":{points}"))
            .collect();
        for at in [1, 8, 16] {
            let server = Unit::Page.serve();
            let sources = sources();
            server.put(
                "/ept-hierarchy/0-0-0-0.json",
                format!("{{{}}}", listed.join(",")),
            );
            server.faults(&format!("/{unit}/9-{at}-0-0{end}"), [body(SIGN_IN)]);
            let location = link(&server, SIGNED);
            let error = EptDataset::open(&sources, &location, MissingUnits::Skip).unwrap_err();
            assert!(matches!(error, Error::NotTheFile { .. }), "{error:?}");
            assert!(
                error.to_string().contains(&format!("9-{at}-0-0")),
                "{error}"
            );
            // The ept.json, the root page, those before it, and it.
            assert_eq!(server.seen().len(), 2 + at, "{error}");
        }
    }
}

/// Two threads that read one dataset at once are both told, and nothing is
/// listed.
#[test]
fn both_of_two_readers_are_told() {
    for unit in [Unit::Page, Unit::Tile] {
        let server = unit.serve();
        let sources = sources();
        let ept = EptDataset::open(&sources, &link(&server, SIGNED), MissingUnits::Skip).unwrap();
        server.put(unit.path(), SIGN_IN);
        let read = || everything(&ept, &sources);
        std::thread::scope(|scope| {
            let threads = [scope.spawn(read), scope.spawn(read)];
            for thread in threads {
                let error = thread.join().unwrap().unwrap_err();
                assert!(matches!(error, Error::NotTheFile { .. }), "{error:?}");
                is_clean(&error);
            }
        });
        assert!(ept.skipped().is_empty() && ept.warnings().is_empty());
    }
}

/// A tile that was read before and is asked for again: the run ends, and what
/// was given stays. A page read before is not asked for again, nor is the
/// probe tile, whose bytes are in memory.
#[test]
fn a_unit_that_was_read_before() {
    let server = Unit::Tile.serve();
    let sources = sources();
    let ept = EptDataset::open(&sources, &link(&server, ""), MissingUnits::Skip).unwrap();
    let whole = everything(&ept, &sources).unwrap();
    for unit in [Unit::Page, Unit::Probe] {
        server.put(unit.path(), SIGN_IN);
    }
    assert_eq!(everything(&ept, &sources).unwrap(), whole);
    let nodes = ept.nodes(&sources, &EptQuery::default()).unwrap();
    let node = *nodes.iter().find(|n| n.key() == key("2-1-1-0")).unwrap();
    let kept = ept.tiles(&sources, &[node]).unwrap().next().unwrap();
    server.put(Unit::Tile.path(), SIGN_IN);
    let error = everything(&ept, &sources).unwrap_err();
    assert!(matches!(error, Error::NotTheFile { .. }), "{error:?}");
    assert!(ept.skipped().is_empty());
    let kept = kept.unwrap().open().unwrap().unwrap();
    assert_eq!(kept.point_count(), node.points());
}

/// A tile that was left out and arrives later for a reader that had asked for
/// it before: dropped when it is one (IO-17), and an error of the run when it
/// is something else, as any failure of the request would be.
#[test]
fn a_tile_left_out_that_arrives_as_something_else() {
    let server = Unit::Tile.serve();
    let sources = sources();
    let ept = EptDataset::open(&sources, &link(&server, ""), MissingUnits::Skip).unwrap();
    let nodes = ept.nodes(&sources, &EptQuery::default()).unwrap();
    let node = *nodes.iter().find(|n| n.key() == key("2-1-1-0")).unwrap();
    server.faults(Unit::Tile.path(), [body(SIGN_IN)]);
    let mut asked = ept.tiles(&sources, &[node]).unwrap();
    let is_tile = |seen: &Seen| seen.path() == Unit::Tile.path();
    while !server.seen().iter().any(is_tile) {
        std::thread::yield_now();
    }
    // Left out meanwhile by another reader.
    server.faults(Unit::Tile.path(), [Fault::Status(404)]);
    assert!(ept.tiles(&sources, &[node]).unwrap().next().is_none());
    assert!(ept.is_left_out(&node));
    let error = asked.next().unwrap().unwrap_err();
    assert!(matches!(error, Error::NotTheFile { .. }), "{error:?}");
}
