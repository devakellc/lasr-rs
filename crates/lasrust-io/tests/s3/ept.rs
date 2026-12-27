//! An EPT dataset on S3, read with leave to skip units, when S3 access stops
//! working (IO-17, D145): at a page, at a tile and in the search for the probe
//! tile. What is of the run ends the call with its cause, and leaves nothing
//! behind that a later call would be answered from.

use std::sync::Arc;

use lasrust_io::ept::{EptDataset, EptQuery, MissingUnits};
use lasrust_io::las::Selection;
use lasrust_io::{ByteSources, Error, Failure, Location};

use super::sources::{KEYS, code, sources};
use super::test_server::{Fault, TestServer};
use super::{Fakes, json, ok, status};

const PAGE: &str = "/bucket/d/ept-hierarchy/1-1-0-0.json";
const ROOT_PAGE: &str = "/bucket/d/ept-hierarchy/0-0-0-0.json";
/// The tile of a node of the root page, not the probe tile.
const TILE: &str = "/bucket/d/ept-data/2-1-1-0.laz";
const PROBE: &str = "/bucket/d/ept-data/0-0-0-0.laz";

/// A server with the synthetic dataset, of 10 tiles and 3,002 points.
fn serve() -> TestServer {
    let from = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/data/synthetic/pdrf6/ept"
    );
    let server = TestServer::start();
    for part in ["", "ept-data/", "ept-hierarchy/"] {
        for entry in std::fs::read_dir(format!("{from}/{part}")).unwrap() {
            let path = entry.unwrap().path();
            if path.is_file() {
                let name = path.file_name().unwrap().to_str().unwrap();
                let bytes = std::fs::read(&path).unwrap();
                server.put(&format!("/bucket/d/{part}{name}"), bytes);
            }
        }
    }
    server
}

fn open(sources: &ByteSources, missing: MissingUnits) -> Result<EptDataset, Error> {
    let location = Location::parse("s3://bucket/d/ept.json").unwrap();
    EptDataset::open(sources, &location, missing)
}

/// The points of the dataset.
fn count(ept: &EptDataset, sources: &ByteSources) -> Result<u64, Error> {
    let nodes = ept.nodes(sources, &EptQuery::default())?;
    let mut count = 0;
    for tile in ept.tiles(sources, &nodes)? {
        if let Some(tile) = tile?.open()?
            && let Some(cloud) = tile.read_whole(&Selection::of(["Z"]))?
        {
            count += cloud.len() as u64;
        }
    }
    Ok(count)
}

/// What S3 refuses for the credentials, the clock or the bucket.
fn of_the_run() -> [(Fault, &'static str); 5] {
    [
        (code(400, "ExpiredToken"), "renew them"),
        (code(403, "InvalidAccessKeyId"), "from the environment"),
        (code(403, "RequestTimeTooSkewed"), "the clock"),
        (code(404, "NoSuchBucket"), "no bucket of this name"),
        (code(401, "QZXJ"), "401 Unauthorized"),
    ]
}

fn is_of_the_run(error: &Error, words: &str) {
    assert_eq!(error.failure(), Some(Failure::Access), "{error}");
    assert!(error.concerns_run() && !error.ended_run(), "{error}");
    assert!(error.to_string().contains(words), "{error}");
}

/// A page or a tile that S3 refuses for the run ends the query, and is not
/// listed; once S3 works again, the same dataset is read whole.
#[test]
fn a_refusal_of_the_run_leaves_no_unit_out() {
    for unit in [PAGE, TILE] {
        for (fault, words) in of_the_run() {
            let server = serve();
            let sources = sources(&Fakes::new(), &server, &KEYS);
            let ept = open(&sources, MissingUnits::Skip).unwrap();
            server.faults(unit, [fault]);
            is_of_the_run(&count(&ept, &sources).unwrap_err(), words);
            assert_eq!(ept.skipped().count(), 0, "{unit} {words}");
            assert!(ept.warnings().is_empty(), "{:?}", ept.warnings());
            assert_eq!(count(&ept, &sources).unwrap(), 3002, "{unit} {words}");
        }
    }
}

/// The search for the probe tile ends with the refusal, at a tile and at a
/// page on its way, after that one request: no other tile is tried, which
/// would give the schema and the scales if S3 worked again in between (D93).
#[test]
fn a_refusal_of_the_run_ends_the_search_for_the_probe_tile() {
    for missing in [MissingUnits::Fail, MissingUnits::Skip] {
        for unit in [PROBE, PAGE] {
            for (fault, words) in of_the_run() {
                let server = serve();
                if unit == PAGE {
                    // The page comes before every tile.
                    server.put(ROOT_PAGE, &b"{\"1-1-0-0\":-1}"[..]);
                }
                let sources = sources(&Fakes::new(), &server, &KEYS);
                server.faults(unit, [fault]);
                is_of_the_run(&open(&sources, missing).unwrap_err(), words);
                assert_eq!(server.seen().len(), 3, "{unit} {words}");
                let ept = open(&sources, missing).unwrap();
                let probe = if unit == PAGE { "1-1-0-0" } else { "0-0-0-0" };
                assert_eq!(ept.probe().0.key().to_string(), probe);
            }
        }
    }
}

/// So it does among pages that are left out, and is not one of the 16 that may
/// be (D157): it is the error, at the page before the last of them and at the
/// last.
#[test]
fn a_refusal_of_the_run_is_no_page_left_out_by_the_search() {
    for at in [15, 16] {
        let server = serve();
        let pages: Vec<_> = (1..=20).map(|x| format!("\"9-{x}-0-0\":-1")).collect();
        server.put(ROOT_PAGE, format!("{{{}}}", pages.join(",")));
        let sources = sources(&Fakes::new(), &server, &KEYS);
        let page = format!("/bucket/d/ept-hierarchy/9-{at}-0-0.json");
        server.faults(&page, [code(400, "ExpiredToken")]);
        is_of_the_run(&open(&sources, MissingUnits::Skip).unwrap_err(), "renew");
        assert_eq!(server.seen().len(), 2 + at);
    }
}

/// An error of S3 that comes with status 200 in place of a page or a tile is no
/// such unit (D163, D165): it ends the run, whatever its code says, and the
/// message shows nothing of it. The next read is answered as before.
#[test]
fn an_error_body_with_status_200_leaves_no_unit_out() {
    for unit in [PAGE, TILE, PROBE, ROOT_PAGE] {
        for refusal in ["InternalError", "SlowDown", "NoSuchKey", "QZXJ"] {
            let server = serve();
            let sources = sources(&Fakes::new(), &server, &KEYS);
            let spoil = || server.faults(unit, [code(200, refusal)]);
            let error = if unit == PROBE || unit == ROOT_PAGE {
                spoil();
                open(&sources, MissingUnits::Skip).unwrap_err()
            } else {
                let ept = open(&sources, MissingUnits::Skip).unwrap();
                spoil();
                let error = count(&ept, &sources).unwrap_err();
                assert!(ept.skipped().is_empty() && ept.warnings().is_empty());
                assert_eq!(count(&ept, &sources).unwrap(), 3002, "{unit}");
                error
            };
            assert!(matches!(error, Error::NotTheFile { .. }), "{error:?}");
            assert!(error.concerns_run() && !error.ended_run(), "{error}");
            let shown = format!("{error} {error:?}");
            assert!(shown.contains(&unit.replace("/bucket/", "s3://bucket/")));
            assert!(shown.contains("HTML or XML"), "{shown}");
            assert!(!shown.contains(refusal), "{shown}");
            let ept = open(&sources, MissingUnits::Skip).unwrap();
            assert_eq!(ept.probe().0.key().to_string(), "0-0-0-0");
        }
    }
}

/// An answer of S3 that is empty in place of a page or a tile is asked for
/// again like one with 503, signed anew each time, and is of the run when it
/// stays empty (D176).
#[test]
fn an_empty_answer_is_retried() {
    for unit in [PAGE, TILE, PROBE, ROOT_PAGE] {
        for lasts in [false, true] {
            let server = serve();
            let sources = sources(&Fakes::new(), &server, &KEYS);
            // Longer than any number of retries.
            let empty = vec![Fault::ContentLength(0); if lasts { 20 } else { 1 }];
            let of_the_search = unit == PROBE || unit == ROOT_PAGE;
            if of_the_search {
                server.faults(unit, empty.clone());
            }
            let ept = open(&sources, MissingUnits::Skip);
            let read = ept.and_then(|ept| {
                if !of_the_search {
                    server.faults(unit, empty);
                }
                let read = count(&ept, &sources);
                assert!(ept.skipped().is_empty() && ept.warnings().is_empty());
                read
            });
            if lasts {
                let error = read.unwrap_err();
                assert_eq!(error.failure(), Some(Failure::Empty), "{error}");
                assert!(error.concerns_run() && !error.ended_run(), "{error}");
                assert!(error.to_string().contains("stayed empty"), "{error}");
            } else {
                assert_eq!(read.unwrap(), 3002, "{unit}");
            }
        }
    }
}

/// What is of the object is a missing unit: 403 is what S3 says of a missing
/// key when the caller may not list.
#[test]
fn a_refusal_of_the_object_leaves_its_unit_out() {
    for refusal in ["AccessDenied", "NoSuchKey"] {
        let status = if refusal == "NoSuchKey" { 404 } else { 403 };
        // The page has 53 points and leads to 706, 47 and 548.
        for (unit, left) in [(PAGE, 3002 - 1354), (TILE, 3002 - 847)] {
            let server = serve();
            let sources = sources(&Fakes::new(), &server, &KEYS);
            let ept = open(&sources, MissingUnits::Skip).unwrap();
            server.faults(unit, [code(status, refusal)]);
            assert_eq!(count(&ept, &sources).unwrap(), left);
            assert_eq!(ept.skipped().count(), 1);
        }
        let server = serve();
        let sources = sources(&Fakes::new(), &server, &KEYS);
        server.faults(PROBE, [code(status, refusal)]);
        let ept = open(&sources, MissingUnits::Skip).unwrap();
        assert_eq!(ept.probe().0.key().to_string(), "1-0-0-0");
    }
}

/// Credentials of an endpoint that S3 says have expired, while the endpoint
/// fails: the failure of the endpoint is the error.
#[test]
fn credentials_that_cannot_be_renewed_leave_no_unit_out() {
    for unit in [PAGE, TILE, PROBE] {
        let server = serve();
        let fakes = Fakes::new();
        fakes.answer(|_| ok(json("ID0", Some(3600))));
        let container = ("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "/id");
        let sources: Arc<ByteSources> = sources(&fakes, &server, &[container]);
        let expired = || server.faults(unit, [code(400, "ExpiredToken")]);
        let error = if unit == PROBE {
            // The keys are asked for by the first request, and used by it.
            sources
                .open(&Location::parse("s3://bucket/d/ept.json").unwrap())
                .unwrap()
                .read_all_metadata(1 << 20)
                .unwrap();
            fakes.answer(|_| status(500));
            expired();
            open(&sources, MissingUnits::Skip).unwrap_err()
        } else {
            let ept = open(&sources, MissingUnits::Skip).unwrap();
            fakes.answer(|_| status(500));
            expired();
            let error = count(&ept, &sources).unwrap_err();
            assert_eq!(ept.skipped().count(), 0, "{unit}");
            error
        };
        assert!(matches!(error, Error::S3Setup { .. }), "{unit}: {error:?}");
        assert!(error.concerns_run(), "{error}");
    }
}
