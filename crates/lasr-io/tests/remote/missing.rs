//! What a run that allows missing units leaves out, over plain HTTP (IO-17,
//! D149): the data that is absent or may not be read. Whatever leaves open
//! whether it is there ends the run, and nothing is kept of it.

use std::sync::Arc;
use std::time::Duration;

use lasr_io::copc::{CopcFile, Query};
use lasr_io::las::Selection;
use lasr_io::{ByteSources, Environment, Error, Failure, HttpSettings, Location};

use super::pattern;
use super::test_server::{Fault, TestServer};

const PATH: &str = "/f.copc.laz";

/// The nodes of the file, and those that its root page lists.
const NODES: usize = 149;
const NODES_OF_THE_ROOT_PAGE: usize = 45;

/// A port that nothing listens on, and that no user may open.
const CLOSED: &str = "http://127.0.0.1:1/f";

fn file_bytes() -> Vec<u8> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/golden/copc/made/pages.copc.laz"
    );
    std::fs::read(path).unwrap()
}

/// The file on a server, opened with one retry for each request.
fn serve(read_timeout: Duration) -> (TestServer, CopcFile) {
    let server = TestServer::start();
    server.put(PATH, file_bytes());
    let mut settings = HttpSettings::default();
    settings.read_timeout = read_timeout;
    settings.scheduler.backoff = Duration::from_millis(1);
    settings.scheduler.retries = 1;
    let sources = Arc::new(ByteSources::new(settings, Environment::default()));
    let location = Location::parse(&server.url(PATH)).unwrap();
    let file = CopcFile::open(sources.open(&location).unwrap()).unwrap();
    (server, file)
}

/// How many nodes a query that allows missing pages gives, and the pages.
fn query(file: &CopcFile) -> Result<(usize, usize), Error> {
    let selected = file.las().select(&Selection::all());
    file.nodes_but_missing(&Query::default(), &selected)
        .map(|(nodes, missing)| (nodes.len(), missing.len()))
}

/// The root page is read, then the one request of both other pages fails in
/// each of its `attempts`; the server then answers as before.
fn fail_after_the_root_page(server: &TestServer, fault: &Fault, attempts: usize) {
    let faults = std::iter::once(Fault::Pass).chain(std::iter::repeat_n(fault.clone(), attempts));
    server.faults(PATH, faults);
}

/// A failure that says nothing of the pages ends the query with its cause, and
/// the same file is read whole once the server answers again.
#[test]
fn what_leaves_open_whether_a_page_is_there_ends_the_run() {
    let long = Duration::from_secs(30);
    let short = Duration::from_secs(1);
    for (fault, failure, attempts, timeout) in [
        (Fault::Status(429), Failure::Throttled, 2, long),
        (Fault::Status(503), Failure::Throttled, 2, long),
        (Fault::Status(408), Failure::TransientStatus, 2, long),
        (Fault::Status(500), Failure::TransientStatus, 2, long),
        (Fault::Status(502), Failure::TransientStatus, 2, long),
        (Fault::Status(504), Failure::TransientStatus, 2, long),
        (Fault::Drop, Failure::ConnectionLost, 2, long),
        (Fault::Reset, Failure::ConnectionLost, 2, long),
        (Fault::Truncate(10), Failure::ConnectionLost, 2, long),
        (Fault::Stall, Failure::Timeout, 2, short),
        (Fault::StallBody(10), Failure::Timeout, 2, short),
        // A host that cannot be reached, by its port and by its name, which
        // never resolves (RFC 6761).
        (
            Fault::Redirect(302, CLOSED.into()),
            Failure::ConnectFailed,
            2,
            long,
        ),
        (
            Fault::Redirect(302, "http://lasr-rs-test.invalid/f".into()),
            Failure::ConnectFailed,
            2,
            long,
        ),
        // A body that is cut or that contradicts its length.
        (Fault::Chunked(Some(10)), Failure::Final, 1, long),
        (Fault::ContentLength(10), Failure::Final, 1, long),
        (Fault::IgnoreRange, Failure::Final, 1, long),
        // The requests of the run are not taken.
        (Fault::Status(400), Failure::Final, 1, long),
        (Fault::Status(401), Failure::Final, 1, long),
        (Fault::Status(501), Failure::Final, 1, long),
    ] {
        let (server, file) = serve(timeout);
        fail_after_the_root_page(&server, &fault, attempts);
        let error = query(&file).unwrap_err();
        assert_eq!(error.failure(), Some(failure), "{fault:?}: {error}");
        assert!(error.concerns_run() && !error.ended_run(), "{error}");
        let said = format!("({attempts} attempt");
        assert!(error.to_string().contains(&said), "{fault:?}: {error}");
        assert_eq!(file.missing().0.len(), 0, "{fault:?}");
        assert_eq!(query(&file).unwrap(), (NODES, 0), "{fault:?}");
    }
}

/// TLS that fails for one request: its host has a certificate that nobody
/// trusts.
#[test]
fn a_failure_of_tls_ends_the_run() {
    let (server, file) = serve(Duration::from_secs(30));
    let other = TestServer::start_tls();
    fail_after_the_root_page(&server, &Fault::Redirect(302, other.url("/f")), 1);
    let error = query(&file).unwrap_err();
    assert!(error.to_string().contains("TLS"), "{error}");
    assert!(error.concerns_run(), "{error}");
}

/// A file that is replaced between two pages is there, and is not the file
/// that was opened.
#[test]
fn a_file_that_changed_ends_the_run() {
    let (server, file) = serve(Duration::from_secs(30));
    server.put(PATH, [file_bytes(), pattern(10)].concat());
    let error = query(&file).unwrap_err();
    assert!(error.to_string().contains("changed"), "{error}");
    assert!(error.concerns_run(), "{error}");
    server.put(PATH, file_bytes());
    assert_eq!(query(&file).unwrap(), (NODES, 0));
}

/// What the server says of the pages themselves leaves them out, for the run.
#[test]
fn a_page_that_is_absent_or_refused_is_missing() {
    for (status, failure) in [
        (404, Failure::NotFound),
        (410, Failure::NotFound),
        (403, Failure::Refused),
        (416, Failure::Refused),
    ] {
        let (server, file) = serve(Duration::from_secs(30));
        fail_after_the_root_page(&server, &Fault::Status(status), 1);
        for _ in 0..2 {
            assert_eq!(query(&file).unwrap(), (NODES_OF_THE_ROOT_PAGE, 2));
        }
        for page in file.missing().0 {
            assert_eq!(page.error.failure(), Some(failure), "{}", page.error);
            assert!(!page.error.concerns_run(), "{}", page.error);
        }
    }
}
