//! What a run that allows missing units leaves out, over plain HTTP (IO-17,
//! D149): the data that is absent or may not be read. Whatever leaves open
//! whether it is there ends the run, and nothing is kept of it.

use std::sync::Arc;
use std::time::Duration;

use lasrust_io::copc::{CopcFile, Query};
use lasrust_io::las::Selection;
use lasrust_io::{ByteSources, Environment, Error, Failure, HttpSettings, Location};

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

/// The file on a server, opened with one retry for each request. A caller
/// that binds both as `(server, file)` drops the file first, and with it the
/// client; it starts any other server that the client comes to before this
/// call, since on Windows a server cannot stop before its clients.
fn serve(read_timeout: Duration) -> (TestServer, CopcFile) {
    serve_as("", read_timeout, Environment::default())
}

/// The same, by a link that ends in `query`, with the variables `env`.
fn serve_as(query: &str, read_timeout: Duration, env: Environment) -> (TestServer, CopcFile) {
    let server = TestServer::start();
    server.put(PATH, file_bytes());
    let mut settings = HttpSettings::default();
    settings.read_timeout = read_timeout;
    settings.scheduler.backoff = Duration::from_millis(1);
    settings.scheduler.retries = 1;
    let sources = Arc::new(ByteSources::new(settings, env));
    let location = Location::parse(&(server.url(PATH) + query)).unwrap();
    let file = CopcFile::open(sources.open(&location).unwrap()).unwrap();
    (server, file)
}

/// How many nodes a query that allows missing pages gives, and the pages.
fn query(file: &CopcFile) -> Result<(usize, u64), Error> {
    let selected = file.las().select(&Selection::all());
    file.nodes_but_missing(&Query::default(), &selected)
        .map(|(nodes, missing)| (nodes.len(), missing.count()))
}

/// The root page is read, then the one request of both other pages fails in
/// each of its `attempts`; the server then answers as before.
fn fail_after_the_root_page(server: &TestServer, fault: &Fault, attempts: usize) {
    let faults = std::iter::once(Fault::Pass).chain(std::iter::repeat_n(fault.clone(), attempts));
    server.faults(PATH, faults);
}

/// A 416 that gives the file this length.
fn unsatisfied(length: u64) -> Fault {
    Fault::Refuse {
        status: 416,
        headers: vec![("Content-Range".into(), format!("bytes */{length}"))],
        body: String::new(),
    }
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
            Fault::Redirect(302, "http://lasrust-test.invalid/f".into()),
            Failure::ConnectFailed,
            2,
            long,
        ),
        // A body that is cut or that contradicts its length.
        (Fault::Chunked(Some(10)), Failure::Final, 1, long),
        (Fault::ContentLength(10), Failure::Final, 1, long),
        (Fault::IgnoreRange, Failure::Final, 1, long),
        // A sign-in page with status 200: a page of the hierarchy is a range of
        // the file, which it is no answer to (IO-15).
        (
            Fault::Refuse {
                status: 200,
                headers: Vec::new(),
                body: "<html>sign in</html>".into(),
            },
            Failure::Final,
            1,
            long,
        ),
        // The requests of the run are not taken.
        (Fault::Status(400), Failure::Final, 1, long),
        (Fault::Status(401), Failure::Final, 1, long),
        (Fault::Status(405), Failure::Final, 1, long),
        (Fault::Status(407), Failure::Final, 1, long),
        (Fault::Status(501), Failure::Final, 1, long),
        // A redirect that leads nowhere: it has no `Location`, one that is no
        // URL, or one that cannot be requested.
        (Fault::Status(302), Failure::Final, 1, long),
        (
            Fault::Redirect(302, "ftp://host/f".into()),
            Failure::Final,
            1,
            long,
        ),
        (
            Fault::Redirect(302, "http://[host/f".into()),
            Failure::Final,
            1,
            long,
        ),
        // An answer that is not HTTP, and one whose headers have no end.
        (Fault::Raw("hello\r\n\r\n".into()), Failure::Final, 1, long),
        (
            Fault::Header("X-Long".into(), "a".repeat(80_000)),
            Failure::Final,
            1,
            long,
        ),
        // The range is within the length that the first answer gave: either
        // the file is shorter now, or the server is wrong and the page is
        // there.
        (Fault::Status(416), Failure::Final, 1, long),
        (unsatisfied(99_999_999), Failure::Final, 1, long),
        (unsatisfied(100), Failure::Final, 1, long),
    ] {
        let (server, file) = serve(timeout);
        fail_after_the_root_page(&server, &fault, attempts);
        let error = query(&file).unwrap_err();
        assert_eq!(error.failure(), Some(failure), "{fault:?}: {error}");
        assert!(error.concerns_run() && !error.ended_run(), "{error}");
        let said = format!("({attempts} attempt");
        assert!(error.to_string().contains(&said), "{fault:?}: {error}");
        assert_eq!(file.missing().0.count(), 0, "{fault:?}");
        assert_eq!(query(&file).unwrap(), (NODES, 0), "{fault:?}");
    }
}

/// TLS that fails for one request: its host has a certificate that nobody
/// trusts.
#[test]
fn a_failure_of_tls_ends_the_run() {
    // Before the client, so that it is dropped after it.
    let other = TestServer::start_tls();
    let (server, file) = serve(Duration::from_secs(30));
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
    ] {
        let (server, file) = serve(Duration::from_secs(30));
        fail_after_the_root_page(&server, &Fault::Status(status), 1);
        for _ in 0..2 {
            assert_eq!(query(&file).unwrap(), (NODES_OF_THE_ROOT_PAGE, 2));
        }
        for page in file.missing().0.named {
            assert_eq!(page.error.failure(), Some(failure), "{}", page.error);
            assert!(!page.error.concerns_run(), "{}", page.error);
        }
    }
}

/// The query string of a signed link, whose parts no message may show.
const SIGNED: &str = "?X-Amz-Expires=3600&X-Amz-Signature=QZXJ";

/// That the query ended with a refusal for which a signed link is to be
/// renewed, and that nothing is kept of it: the same file is read whole when
/// the server gives it again.
fn ended_by_the_link(file: &CopcFile, status: u16) {
    let error = query(file).unwrap_err();
    assert!(error.concerns_run() && !error.is_transient(), "{error}");
    let said = error.to_string();
    let status = format!("the server answered {status} ");
    for part in [&*status, "may have expired", "f.copc.laz", "(1 attempt"] {
        assert!(said.contains(part), "{part}: {said}");
    }
    let shown = format!("{said} {error:?}");
    for part in ["X-Amz", "=3600", "QZXJ", "?"] {
        assert!(!shown.contains(part), "{shown}");
    }
    assert_eq!(file.missing().0.count(), 0);
    assert_eq!(query(file).unwrap(), (NODES, 0), "after {said}");
}

/// The signature of a link expires after the root page was read (D154): 400,
/// 401 and 403 end the run, since each is what a server says then. Any other
/// answer means what it means without a query string.
#[test]
fn a_signed_link_that_expires_ends_the_run() {
    let long = Duration::from_secs(30);
    let signed = || serve_as(SIGNED, long, Environment::default());
    for status in [400, 401, 403] {
        let (server, file) = signed();
        fail_after_the_root_page(&server, &Fault::Status(status), 1);
        ended_by_the_link(&file, status);
    }
    for status in [404, 410] {
        let (server, file) = signed();
        fail_after_the_root_page(&server, &Fault::Status(status), 1);
        assert_eq!(query(&file).unwrap(), (NODES_OF_THE_ROOT_PAGE, 2));
        for page in file.missing().0.named {
            let said = page.error.to_string();
            assert!(!said.contains("expired"), "{said}");
        }
    }
    // Nor is a signature spoken of for another status, or for a link without
    // a query string.
    for (query_string, status) in [
        (SIGNED, 405),
        (SIGNED, 407),
        (SIGNED, 416),
        (SIGNED, 501),
        ("", 400),
        ("", 401),
    ] {
        let (server, file) = serve_as(query_string, long, Environment::default());
        fail_after_the_root_page(&server, &Fault::Status(status), 1);
        let error = query(&file).unwrap_err();
        assert!(error.concerns_run(), "{error}");
        assert!(!error.to_string().contains("expired"), "{error}");
    }
    // A 416 to a read of the whole object, which asks for no range.
    let server = TestServer::start();
    server.faults("/f", [Fault::Status(416)]);
    let location = Location::parse(&(server.url("/f") + SIGNED)).unwrap();
    let sources = ByteSources::new(HttpSettings::default(), Environment::default());
    let error = sources.open(&location).unwrap().read_all(10).unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Final), "{error}");
    assert!(!error.to_string().contains("expired"), "{error}");
}

/// A `?` with nothing after it, in the link or in what a redirect leads to,
/// holds no signature: a 403 is of the page, as without it.
#[test]
fn an_empty_query_string_is_no_signature() {
    let long = Duration::from_secs(30);
    for given in ["?", "?#", "?#X-Amz-Signature=QZXJ"] {
        let (server, file) = serve_as(given, long, Environment::default());
        fail_after_the_root_page(&server, &Fault::Status(403), 1);
        assert_eq!(
            query(&file).unwrap(),
            (NODES_OF_THE_ROOT_PAGE, 2),
            "{given}"
        );
        for page in file.missing().0.named {
            let said = page.error.to_string();
            assert!(!said.contains("expired"), "{said}");
        }
    }
    let (server, file) = serve(long);
    server.faults("/g", [Fault::Status(403)]);
    fail_after_the_root_page(&server, &Fault::Redirect(302, "g?".into()), 1);
    assert_eq!(query(&file).unwrap(), (NODES_OF_THE_ROOT_PAGE, 2));
}

/// A redirect on the way does not hide the signature, whether it is in the
/// link given or in the one that the redirect leads to; without one in
/// either, the 403 is of the page.
#[test]
fn a_signature_before_or_after_a_redirect_counts() {
    let long = Duration::from_secs(30);
    for (given, target, run) in [(SIGNED, "", true), ("", SIGNED, true), ("", "", false)] {
        // Before the client, so that it is dropped after it.
        let other = TestServer::start();
        let (server, file) = serve_as(given, long, Environment::default());
        other.faults("/f", [Fault::Status(403)]);
        let to = other.url("/f") + target;
        fail_after_the_root_page(&server, &Fault::Redirect(302, to), 1);
        if run {
            ended_by_the_link(&file, 403);
        } else {
            assert_eq!(query(&file).unwrap(), (NODES_OF_THE_ROOT_PAGE, 2));
        }
    }
}

/// A proxy that does not open its tunnel for one request, which a redirect
/// sends to a host that only the proxy reaches: whatever it says, 403 and 404
/// among it, it says it of the tunnel and not of the page.
#[test]
fn a_proxy_that_refuses_the_tunnel_ends_the_run() {
    const HOST: &str = "lasrust-test.invalid:443";
    for (status, failure, attempts) in [
        (403, Failure::Final, 1),
        (404, Failure::Final, 1),
        (407, Failure::Final, 1),
        (502, Failure::ConnectFailed, 2),
    ] {
        let proxy = TestServer::start();
        proxy.faults(HOST, vec![Fault::Status(status); attempts]);
        let proxy_url = proxy.url("");
        let env = Environment::from_pairs([("HTTPS_PROXY", proxy_url.as_str())]);
        let (server, file) = serve_as("", Duration::from_secs(30), env);
        let to = Fault::Redirect(302, format!("https://{HOST}/f"));
        fail_after_the_root_page(&server, &to, attempts);
        let error = query(&file).unwrap_err();
        assert_eq!(error.failure(), Some(failure), "{status}: {error}");
        assert!(error.to_string().contains("the proxy"), "{error}");
        assert!(error.concerns_run(), "{error}");
        assert_eq!(proxy.seen().len(), attempts, "{error}");
        assert_eq!(query(&file).unwrap(), (NODES, 0), "after {error}");
    }
}

/// A run that is cancelled leaves nothing out either (D130): the root page is
/// kept, and the others are not said to be missing.
#[test]
fn a_run_that_is_cancelled_has_no_missing_page() {
    let server = TestServer::start();
    server.put(PATH, file_bytes());
    let sources = ByteSources::new(HttpSettings::default(), Environment::default());
    let location = Location::parse(&server.url(PATH)).unwrap();
    let source = sources.open(&location).unwrap();
    let file = CopcFile::open(Arc::clone(&source)).unwrap();
    source.read_metadata(file.info().root_page()).unwrap();
    sources.cancel();
    let error = query(&file).unwrap_err();
    assert!(error.ended_run() && error.concerns_run(), "{error}");
    assert_eq!(file.missing().0.count(), 0);
}
