//! The hierarchy pages of a COPC file on S3, read with missing pages allowed,
//! when S3 access stops working after the root page (IO-17, IO-36, D145): what
//! is of the run ends the query with its cause, and leaves nothing behind that
//! a later query would be answered from.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use lasrust_io::copc::{CopcFile, Query};
use lasrust_io::las::Selection;
use lasrust_io::{ByteSources, Error, Failure, HttpSettings, Location};

use super::sources::{KEYS, code, sources};
use super::test_server::{Fault, TestServer};
use super::{Fakes, json, lock, ok, status};

const CONTAINER: (&str, &str) = ("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "/id");
const PATH: &str = "/bucket/f.copc.laz";

/// The nodes of the file, and those that its root page lists.
const NODES: usize = 149;
const NODES_OF_THE_ROOT_PAGE: usize = 45;

/// A server with a file whose hierarchy has a root page and two others, which
/// the second turn reads together.
fn serve() -> TestServer {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/golden/copc/made/pages.copc.laz"
    );
    let server = TestServer::start();
    server.put(PATH, std::fs::read(path).unwrap());
    server
}

fn open(sources: &Arc<ByteSources>) -> CopcFile {
    let location = Location::parse("s3://bucket/f.copc.laz").unwrap();
    CopcFile::open(sources.open(&location).unwrap()).unwrap()
}

/// How many nodes a query that allows missing pages gives, and the pages.
fn query(file: &CopcFile) -> Result<(usize, u64), Error> {
    let selected = file.las().select(&Selection::all());
    file.nodes_but_missing(&Query::default(), &selected)
        .map(|(nodes, missing)| (nodes.len(), missing.count()))
}

/// The request after the one of the root page, which brings both other pages,
/// is refused in each of its `attempts`; the server then answers as before.
fn refuse_after_the_root_page(server: &TestServer, fault: &Fault, attempts: usize) {
    let faults = std::iter::once(Fault::Pass).chain(std::iter::repeat_n(fault.clone(), attempts));
    server.faults(PATH, faults);
}

/// What S3 refuses for the credentials, the clock or the bucket, and an answer
/// that says nothing known, ends the query, with the source of the keys and
/// without them; once it works again, the same file is read whole.
#[test]
fn a_refusal_of_the_run_leaves_no_page_out() {
    for (fault, words) in [
        (code(400, "ExpiredToken"), "renew them"),
        (code(400, "InvalidToken"), "renew them"),
        (code(403, "InvalidAccessKeyId"), "from the environment"),
        (code(403, "SignatureDoesNotMatch"), "from the environment"),
        (code(403, "RequestTimeTooSkewed"), "the clock"),
        (code(403, "AccountProblem"), "the account"),
        (code(403, "AllAccessDisabled"), "(AllAccessDisabled)"),
        (code(404, "NoSuchBucket"), "no bucket of this name"),
        (code(301, "PermanentRedirect"), "a redirect"),
        (
            code(403, "SecurityTokenExpired"),
            "(SecurityTokenExpired, a code that",
        ),
        (code(403, "QZXJ"), "(for a reason that"),
        (code(401, "QZXJ"), "401 Unauthorized"),
        (code(400, "QZXJ"), "400 Bad Request"),
    ] {
        let server = serve();
        let sources = sources(
            &Fakes::new(),
            &server,
            &[
                ("AWS_ACCESS_KEY_ID", "QZXJID"),
                ("AWS_SECRET_ACCESS_KEY", "QZXJSECRET"),
                ("AWS_SESSION_TOKEN", "QZXJTOKEN"),
            ],
        );
        let file = open(&sources);
        refuse_after_the_root_page(&server, &fault, 1);
        let error = query(&file).unwrap_err();
        assert_eq!(error.failure(), Some(Failure::Access), "{error}");
        assert!(error.concerns_run() && !error.ended_run(), "{error}");
        let said = error.to_string();
        assert!(said.contains(words), "{said}");
        assert!(said.contains("f.copc.laz"), "{said}");
        assert!(!format!("{error:?} {said}").contains("QZXJ"), "{said}");
        assert_eq!(file.missing().0.count(), 0);

        assert_eq!(query(&file).unwrap(), (NODES, 0), "after {said}");
    }
}

/// What is of the object is a missing page: 403 is what S3 says of a missing
/// key when the caller may not list.
#[test]
fn a_refusal_of_the_object_leaves_its_pages_out() {
    for fault in [
        code(403, "AccessDenied"),
        Fault::Status(403),
        code(403, "InvalidObjectState"),
        code(404, "NoSuchKey"),
        code(404, "QZXJ"),
    ] {
        let server = serve();
        let file = open(&sources(&Fakes::new(), &server, &KEYS));
        refuse_after_the_root_page(&server, &fault, 1);
        assert_eq!(query(&file).unwrap(), (NODES_OF_THE_ROOT_PAGE, 2));
        let (missing, _) = file.missing();
        assert!(missing.named.iter().all(|page| !page.error.concerns_run()));
    }
}

/// Trouble of the server that lasts after the retries says nothing of the
/// pages, and ends the query too (D149).
#[test]
fn a_server_in_trouble_leaves_no_page_out() {
    for fault in [
        code(503, "SlowDown"),
        code(500, "InternalError"),
        code(400, "RequestTimeout"),
        code(409, "OperationAborted"),
        // The status says that the code may not be the last word.
        code(503, "NoSuchKey"),
    ] {
        let server = serve();
        let file = open(&sources(&Fakes::new(), &server, &KEYS));
        refuse_after_the_root_page(&server, &fault, 6);
        let error = query(&file).unwrap_err();
        assert!(error.concerns_run(), "{error}");
        assert!(error.is_transient(), "{error}");
        assert!(error.to_string().contains("(6 attempts)"), "{error}");
        assert_eq!(query(&file).unwrap(), (NODES, 0), "after {error}");
    }
}

/// A 416 to a range within the length that is known contradicts it, whatever it
/// says of the size: the file changed or the server is wrong, and the pages may
/// be there (IO-1, IO-17).
#[test]
fn a_range_refused_within_the_file_leaves_no_page_out() {
    let sized = |size: u64| {
        format!(
            "<Error><Code>InvalidRange</Code><ActualObjectSize>{size}</ActualObjectSize></Error>"
        )
    };
    let answer = |header: Option<&str>, body: String| Fault::Refuse {
        status: 416,
        headers: header
            .map(|value| ("Content-Range".to_string(), value.to_string()))
            .into_iter()
            .collect(),
        body,
    };
    for fault in [
        Fault::Status(416),
        answer(Some("bytes */99999999"), String::new()),
        answer(Some("bytes */100"), String::new()),
        code(416, "InvalidRange"),
        answer(None, sized(99_999_999)),
        answer(None, sized(100)),
        code(416, "QZXJ"),
        code(400, "InvalidRange"),
    ] {
        let server = serve();
        let file = open(&sources(&Fakes::new(), &server, &KEYS));
        refuse_after_the_root_page(&server, &fault, 1);
        let error = query(&file).unwrap_err();
        assert_eq!(error.failure(), Some(Failure::Final), "{fault:?}: {error}");
        assert!(error.concerns_run(), "{error}");
        assert_eq!(file.missing().0.count(), 0);
        assert_eq!(query(&file).unwrap(), (NODES, 0), "after {error}");
    }
}

/// A refusal whose body is lost on the way says nothing yet: it is asked for
/// again, and nothing is missing. What the second answer says then holds, also
/// that the credentials have expired, which are renewed.
#[test]
fn a_refusal_that_is_cut_is_asked_for_again() {
    for (status, name) in [
        (403, "InvalidAccessKeyId"),
        (403, "RequestTimeTooSkewed"),
        (404, "NoSuchBucket"),
        (400, "ExpiredToken"),
    ] {
        let body = format!("<Error><Code>{name}</Code><Message>m</Message></Error>");
        for sent in [0, 20, body.len() - 1] {
            let server = serve();
            let fakes = Fakes::new();
            let given = AtomicUsize::new(0);
            fakes.answer(move |_| {
                let id = format!("ID{}", given.fetch_add(1, Ordering::SeqCst));
                ok(json(&id, Some(3600)))
            });
            let file = open(&sources(&fakes, &server, &[CONTAINER]));
            let cut = Fault::RefuseCut(status, body.clone(), sent);
            refuse_after_the_root_page(&server, &cut, 1);
            assert_eq!(query(&file).unwrap(), (NODES, 0), "{name} cut at {sent}");

            let file = open(&sources(&fakes, &server, &[CONTAINER]));
            let asked = fakes.asked().len();
            server.faults(PATH, [Fault::Pass, cut, code(status, name)]);
            let read = query(&file);
            if name == "ExpiredToken" {
                assert_eq!(read.unwrap(), (NODES, 0));
                assert_eq!(fakes.asked().len(), asked + 1);
            } else {
                let error = read.unwrap_err();
                assert!(error.to_string().contains(name), "{error}");
                assert_eq!(error.failure(), Some(Failure::Access));
            }
        }
    }
}

/// Credentials of an endpoint that end after the root page, by the clock or by
/// what S3 says, while the endpoint fails: the failure of the endpoint is the
/// error, and once it works the same file is read whole.
#[test]
fn credentials_that_cannot_be_renewed_leave_no_page_out() {
    for by_the_clock in [true, false] {
        let server = Arc::new(serve());
        let fakes = Fakes::new();
        fakes.answer(|_| ok(json("ID0", Some(3600))));
        let url = server.url("");
        let mut outside = fakes.outside(&[CONTAINER, ("AWS_ENDPOINT_URL", &url)]);
        // The clock jumps when it is read after the request of the root page.
        let jump_at = Arc::new(AtomicUsize::new(usize::MAX));
        let jumped = Arc::new(AtomicBool::new(false));
        outside.clock = {
            let (fakes, server) = (fakes.clone(), server.clone());
            let (jump_at, jumped) = (jump_at.clone(), jumped.clone());
            Arc::new(move || {
                if server.seen().len() >= jump_at.load(Ordering::SeqCst)
                    && !jumped.swap(true, Ordering::SeqCst)
                {
                    fakes.at(4000);
                }
                *lock(&fakes.now)
            })
        };
        let mut settings = HttpSettings::default();
        settings.scheduler.backoff = Duration::from_millis(1);
        let sources = Arc::new(ByteSources::with_outside(settings, outside));
        let file = open(&sources);
        fakes.answer(|_| status(500));
        if by_the_clock {
            jump_at.store(server.seen().len() + 1, Ordering::SeqCst);
        } else {
            refuse_after_the_root_page(&server, &code(400, "ExpiredToken"), 1);
        }
        let error = query(&file).unwrap_err();
        assert!(matches!(error, Error::S3Setup { .. }), "{error:?}");
        assert!(error.concerns_run(), "{error}");
        assert_eq!(jumped.load(Ordering::SeqCst), by_the_clock);

        fakes.answer(|_| ok(json("ID1", Some(20_000))));
        fakes.at(4100);
        assert_eq!(query(&file).unwrap(), (NODES, 0), "{by_the_clock}");
    }
}
