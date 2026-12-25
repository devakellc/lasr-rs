//! Unit tests of the client: what the public API cannot reach, the options
//! of P1-6 and the clock of the minimum rate.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use super::test_server::{Fault, TestServer};
use super::*;

/// A whole object as these tests ask for one.
const WHOLE: Asked = Asked::Whole { most: 1000 };

fn client(env: &[(&str, &str)]) -> HttpClient {
    HttpClient::new(
        &HttpSettings::default(),
        &Environment::from_pairs(env.iter().copied()),
    )
    .unwrap()
}

#[test]
fn content_range_headers() {
    let cases = [
        (
            "bytes 0-99/1000",
            Some(ContentRange::Bytes {
                first: 0,
                last: 99,
                total: Some(1000),
            }),
        ),
        (
            "bytes 5-5/*",
            Some(ContentRange::Bytes {
                first: 5,
                last: 5,
                total: None,
            }),
        ),
        (
            "bytes */1000",
            Some(ContentRange::Unsatisfied { total: 1000 }),
        ),
        ("bytes 10-5/100", None),
        ("bytes 0-100/100", None),
        ("bytes */*", None),
        ("items 0-1/2", None),
        ("bytes 0-x/2", None),
    ];
    for (value, expected) in cases {
        assert_eq!(ContentRange::parse(value), expected, "{value}");
    }
}

#[test]
fn statuses_are_classified_as_io9_and_io17_need() {
    for (status, failure) in [
        (429, Failure::Throttled),
        (503, Failure::Throttled),
        (408, Failure::TransientStatus),
        (500, Failure::TransientStatus),
        (502, Failure::TransientStatus),
        (504, Failure::TransientStatus),
        (404, Failure::NotFound),
        (410, Failure::NotFound),
        (400, Failure::Final),
        (401, Failure::Final),
        (403, Failure::Refused),
        (416, Failure::Final),
        (501, Failure::Final),
    ] {
        assert_eq!(status_failure(status), failure, "{status}");
    }
}

/// An answer that breaks HTTP, a failure of TLS and whatever else the client
/// says without a place of its own leave open whether the object is there, and
/// are final (IO-9, IO-17). Some of them no server can cause as the client is
/// built; they are given here by hand.
#[test]
fn errors_of_the_client_are_not_of_the_object() {
    use ureq::Error as E;
    let not_http = "x y z\r\n\r\n".parse::<StatusCode>().unwrap_err();
    for error in [
        E::LargeResponseHeader(2, 1),
        E::BadUri("QZXJ".into()),
        E::Http(not_http.into()),
        E::RequireHttpsOnly("QZXJ".into()),
        E::Rustls(rustls::Error::HandshakeNotComplete),
        E::Tls("no"),
        E::TlsRequired,
        E::TooManyRedirects,
        E::BodyExceedsLimit(1),
        E::Other("QZXJ".into()),
        E::Io(io::Error::new(io::ErrorKind::InvalidData, "no")),
    ] {
        let (failure, cause) = classify(error);
        assert_eq!(failure, Failure::Final, "{cause}");
        assert!(!cause.contains("QZXJ"), "{cause}");
    }
}

#[test]
fn settings_reach_the_agent() {
    // Inside the crate, where the struct is not non-exhaustive.
    let settings = HttpSettings {
        resolve_timeout: Duration::from_secs(1),
        connect_timeout: Duration::from_secs(2),
        read_timeout: Duration::from_secs(3),
        headers_timeout: Duration::from_secs(4),
        scheduler: crate::settings::SchedulerSettings {
            ceiling: 5,
            ..Default::default()
        },
        ..HttpSettings::default()
    };
    let client = HttpClient::new(&settings, &Environment::default()).unwrap();
    let config = client.agent.config();
    let timeouts = config.timeouts();
    assert_eq!(timeouts.resolve, Some(settings.resolve_timeout));
    assert_eq!(timeouts.connect, Some(settings.connect_timeout));
    assert_eq!(timeouts.recv_response, Some(settings.headers_timeout));
    assert_eq!(config.timeout_per_read(), Some(settings.read_timeout));
    assert_eq!(config.timeout_per_write(), Some(settings.read_timeout));
    assert_eq!(config.max_idle_connections(), 5);
    assert_eq!(config.max_idle_connections_per_host(), 5);
    assert_eq!(config.max_redirects(), 0);
    assert!(!config.http_status_as_error());
    assert!(config.proxy().is_none());
}

/// The credential endpoints of IO-19 are asked for without proxy: with a
/// proxy for every scheme, such a request goes straight to the server
/// and the proxy sees nothing.
#[test]
fn requests_without_proxy_never_reach_the_proxy() {
    let server = TestServer::start();
    server.put("/credentials", b"{}".to_vec());
    let proxy = TestServer::start();
    let proxy_url = proxy.url("");
    let client = client(&[("ALL_PROXY", proxy_url.as_str())]);
    let url = Url::parse(&server.url("/credentials")).unwrap();
    assert_eq!(client.proxy_variable(&url), Some("ALL_PROXY"));
    let direct = RequestOptions {
        use_proxy: false,
        ..RequestOptions::default()
    };
    let answer = client.get_with(&url, &WHOLE, &direct).unwrap();
    assert_eq!(answer.bytes, b"{}");
    assert_eq!(proxy.connections(), 0);
    assert!(proxy.seen().is_empty());
    assert_eq!(server.seen().len(), 1);
    // The same request with the proxy goes through it.
    client.get_whole(&url, 1000).unwrap();
    assert_eq!(proxy.seen().len(), 1);
    assert_eq!(proxy.seen()[0].method, "CONNECT");
}

/// A signed request is never redirected (IO-15): the redirect is an error
/// that says so, and the target is not asked for. Its headers are sent.
#[test]
fn signed_requests_do_not_follow_redirects() {
    let server = TestServer::start();
    server.put("/moved", b"x".to_vec());
    server.faults("/object", [Fault::Redirect(307, "/moved".into())]);
    let client = client(&[]);
    let url = Url::parse(&server.url("/object")).unwrap();
    let signed = RequestOptions {
        follow_redirects: false,
        headers: vec![("Authorization".into(), "AWS4-HMAC-SHA256 x".into())],
        ..RequestOptions::default()
    };
    let error = client
        .get_with(&url, &Asked::Range(0..1), &signed)
        .unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Final));
    assert!(error.to_string().contains("redirected"), "{error}");
    let seen = server.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].header("authorization"), Some("AWS4-HMAC-SHA256 x"));
}

/// Extra headers are not sent again to the target of a redirect.
#[test]
fn extra_headers_are_not_sent_after_a_redirect() {
    let server = TestServer::start();
    server.put("/moved", b"x".to_vec());
    server.faults("/object", [Fault::Redirect(302, "/moved".into())]);
    let client = client(&[]);
    let url = Url::parse(&server.url("/object")).unwrap();
    let options = RequestOptions {
        headers: vec![("X-Secret".into(), "1".into())],
        ..RequestOptions::default()
    };
    client.get_with(&url, &WHOLE, &options).unwrap();
    let seen = server.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].header("x-secret"), Some("1"));
    assert_eq!(seen[1].header("x-secret"), None);
}

#[test]
fn proxy_refusals_are_final_and_its_failures_transient() {
    let cases = [
        (
            "proxy server responded 407/407",
            Failure::Final,
            "asks for authentication",
        ),
        (
            "proxy server responded 403/403",
            Failure::Final,
            "refused the tunnel (403",
        ),
        (
            "proxy server responded 400/400",
            Failure::Final,
            "refused the tunnel (400",
        ),
        (
            "proxy server responded 502/502",
            Failure::ConnectFailed,
            "could not open",
        ),
        (
            "proxy server responded 503/503",
            Failure::ConnectFailed,
            "could not open",
        ),
        (
            "proxy server responded 504/504",
            Failure::ConnectFailed,
            "could not open",
        ),
        (
            "proxy server responded 501/501",
            Failure::Final,
            "did not open",
        ),
        (
            "proxy server did not respond",
            Failure::ConnectFailed,
            "without answering",
        ),
    ];
    for (reason, failure, cause) in cases {
        let (found, text) = proxy_failure(reason);
        assert_eq!(found, failure, "{reason}");
        assert!(text.contains(cause), "{reason}: {text}");
    }
}

/// Counts what a call tells its observer.
#[derive(Default)]
struct Seen {
    sent: AtomicU64,
    received: AtomicU64,
    reads: AtomicU64,
    /// The bytes received when the headers of the object came.
    answered: Mutex<Vec<u64>>,
}

impl Observer for Seen {
    fn sent(&self) {
        self.sent.fetch_add(1, Ordering::SeqCst);
    }

    fn replied(&self) {}
    fn not_sent(&self) {}

    fn led_on(&self) {}

    fn received(&self, bytes: u64) {
        self.received.fetch_add(bytes, Ordering::SeqCst);
        self.reads.fetch_add(1, Ordering::SeqCst);
    }

    fn answered(&self, _: Option<u64>) {
        let received = self.received.load(Ordering::SeqCst);
        self.answered.lock().unwrap().push(received);
    }
}

/// The observer learns of every request sent, a redirect followed
/// included, and of every byte of every body read, the redirect's page
/// included, as the reads return.
#[test]
fn the_observer_sees_each_request_and_each_byte() {
    let server = TestServer::start();
    let bytes: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    server.put("/moved", bytes.clone());
    server.faults("/object", [Fault::Redirect(302, "/moved".into())]);
    let client = client(&[]);
    let url = Url::parse(&server.url("/object")).unwrap();
    let seen = Seen::default();
    let whole = Asked::Whole { most: 200_000 };
    let answer = client
        .get_observed(&url, &whole, &RequestOptions::default(), &seen)
        .unwrap();
    assert_eq!(answer.bytes, bytes);
    assert_eq!(seen.sent.load(Ordering::SeqCst), 2);
    assert_eq!(seen.received.load(Ordering::SeqCst), 200_000);
    // The body came in more than one read: the bytes were told as they
    // arrived, not once at the end.
    assert!(seen.reads.load(Ordering::SeqCst) > 1);
    // The headers of the object came once, before its body: not those of the
    // redirect.
    assert_eq!(*seen.answered.lock().unwrap(), [0]);

    // A failed request is a request sent; an error page is bytes received.
    server.put("/page", b"x".to_vec());
    server.faults("/page", [Fault::Status(503)]);
    let url = Url::parse(&server.url("/page")).unwrap();
    let seen = Seen::default();
    let error = client
        .get_observed(&url, &Asked::Range(0..1), &RequestOptions::default(), &seen)
        .unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Throttled));
    assert_eq!(seen.sent.load(Ordering::SeqCst), 1);
    assert!(seen.answered.lock().unwrap().is_empty());
}

/// An address is not looked up, so that no thread is started for it: with no time at all a
/// lookup would end by its timeout.
#[test]
fn an_address_needs_no_lookup() {
    use ureq::unversioned::transport::time::Duration as Time;
    let agent = Agent::config_builder().build();
    let resolve = |url: &str| {
        let timeout = NextTimeout {
            after: Time::from_secs(0),
            ..NextTimeout::default()
        };
        NamingResolver::default().resolve(&url.parse().unwrap(), &agent, timeout)
    };
    for (url, address) in [
        ("http://127.0.0.1:81/a", "127.0.0.1:81"),
        ("https://192.0.2.1/a", "192.0.2.1:443"),
        ("http://[::1]:81/a", "[::1]:81"),
    ] {
        assert_eq!(
            resolve(url).unwrap()[..],
            [address.parse().unwrap()],
            "{url}"
        );
    }
}

/// Shutting the client down interrupts a request blocked on a read at once,
/// with timeouts of an hour that would otherwise hold it, and fails the
/// requests made after it without reaching the server.
#[test]
fn shutdown_interrupts_a_request_in_flight() {
    let server = TestServer::start();
    server.put("/tile.laz", vec![7; 100]);
    server.faults("/tile.laz", [Fault::Stall]);
    let hour = Duration::from_secs(3600);
    let settings = HttpSettings {
        read_timeout: hour,
        headers_timeout: hour,
        ..HttpSettings::default()
    };
    let client = Arc::new(HttpClient::new(&settings, &Environment::default()).unwrap());
    let url = Url::parse(&server.url("/tile.laz")).unwrap();
    let (sender, receiver) = mpsc::channel();
    {
        let client = Arc::clone(&client);
        let url = url.clone();
        thread::spawn(move || {
            let _ = sender.send(client.get(&url, 0..10));
        });
    }
    // The request reached the server, which holds it.
    while server.seen().is_empty() {
        thread::yield_now();
    }
    client.shutdown();
    let error = receiver
        .recv_timeout(Duration::from_secs(60))
        .expect("the request did not end within a minute of the shutdown")
        .unwrap_err();
    assert!(
        error.failure().is_some_and(Failure::is_transient),
        "{error}"
    );
    let before = server.seen().len();
    assert!(client.get(&url, 0..10).is_err());
    assert_eq!(server.seen().len(), before);
}

/// What the client says before the headers of an answer were read is of a
/// server that did not answer, but for an answer that is no HTTP and for what
/// is wrong with the request (D168).
#[test]
fn an_error_that_is_no_answer() {
    use ureq::Error as E;
    for error in [
        E::Timeout(ureq::Timeout::RecvResponse),
        E::Io(io::ErrorKind::UnexpectedEof.into()),
        E::HostNotFound,
        E::ConnectionFailed,
        E::ConnectProxyFailed("proxy server did not respond".into()),
        E::Rustls(rustls::Error::HandshakeNotComplete),
        E::Tls("no"),
    ] {
        assert!(is_silence(&error), "{error}");
    }
    for error in [
        E::LargeResponseHeader(2, 1),
        E::BadUri("x".into()),
        E::RequireHttpsOnly("x".into()),
        E::Other("x".into()),
        E::Io(io::Error::from_raw_os_error(if cfg!(windows) {
            10024
        } else {
            24
        })),
    ] {
        assert!(!is_silence(&error), "{error}");
    }
}

/// A server that holds a body and does not close when the client is shut
/// down keeps the request no longer than the read timeout, also on Windows,
/// where the shutdown alone does not wake the read.
#[test]
fn shutdown_ends_a_request_whose_server_does_not_close() {
    let server = TestServer::start();
    server.put("/tile.laz", vec![7; 100]);
    server.limit_rate();
    let settings = HttpSettings {
        read_timeout: Duration::from_secs(5),
        ..HttpSettings::default()
    };
    let client = Arc::new(HttpClient::new(&settings, &Environment::default()).unwrap());
    let url = Url::parse(&server.url("/tile.laz")).unwrap();
    let (sender, receiver) = mpsc::channel();
    {
        let client = Arc::clone(&client);
        thread::spawn(move || {
            let _ = sender.send(client.get(&url, 0..10));
        });
    }
    // The headers are sent, and the body waits for a grant.
    while server.waiting() == 0 {
        thread::yield_now();
    }
    client.shutdown();
    let error = receiver
        .recv_timeout(Duration::from_secs(60))
        .expect("the request did not end within a minute of the shutdown")
        .unwrap_err();
    assert!(
        error.failure().is_some_and(Failure::is_transient),
        "{error}"
    );
}
