//! Unit tests of the client: what the public API cannot reach, the options
//! of P1-6 and the clock of the minimum rate.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use super::test_server::{Fault, TestServer};
use super::*;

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
        (403, Failure::Final),
        (501, Failure::Final),
    ] {
        assert_eq!(status_failure(status), failure, "{status}");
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
        idle_connections: 5,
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
    let answer = client.get_with(&url, None, &direct).unwrap();
    assert_eq!(answer.bytes, b"{}");
    assert_eq!(proxy.connections(), 0);
    assert!(proxy.seen().is_empty());
    assert_eq!(server.seen().len(), 1);
    // The same request with the proxy goes through it.
    client.get(&url, None).unwrap();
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
    let error = client.get_with(&url, Some(0..1), &signed).unwrap_err();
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
    client.get_with(&url, None, &options).unwrap();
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

/// A clock that moves `step` forward each time it is read, whatever the
/// time it takes: what a test of the minimum rate controls.
fn stepping(step: Duration) -> Clock {
    let start = Instant::now();
    let reads = Arc::new(AtomicU32::new(0));
    Arc::new(move || start + step * reads.fetch_add(1, Ordering::SeqCst))
}

fn client_with_clock(clock: Clock) -> HttpClient {
    HttpClient::with_clock(&HttpSettings::default(), &Environment::default(), clock).unwrap()
}

/// A body that comes a byte at a time fails at the end of the first window
/// of the default minimum rate, 1 KiB/s over 60 s (D33), on a clock that
/// moves a second per read: 60 bytes when 60 KiB were due. The same body
/// on a clock that moves a millisecond per read stays within the window.
#[test]
fn a_body_slower_than_the_minimum_rate_times_out() {
    let server = TestServer::start();
    server.put("/tile.laz", vec![7; 300]);
    let url = Url::parse(&server.url("/tile.laz")).unwrap();
    let trickle = Fault::TrickleBody(Duration::from_millis(1));

    server.faults("/tile.laz", [trickle.clone(), trickle.clone()]);
    let slow = client_with_clock(stepping(Duration::from_secs(1)));
    let error = slow.get(&url, Some(0..300)).unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Timeout), "{error}");
    let message = error.to_string();
    assert!(
        message.contains("slower than 1024 bytes per second over 60 s"),
        "{message}"
    );
    let error = slow.get(&url, None).unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Timeout), "{error}");

    server.faults("/tile.laz", [trickle]);
    let fast = client_with_clock(stepping(Duration::from_millis(1)));
    assert_eq!(fast.get(&url, Some(0..300)).unwrap().bytes.len(), 300);
}
