//! Timeouts (IO-8, D33), with short real timeouts against servers that
//! stall or trickle on purpose. The tests check that a request ends with a
//! timeout, not how long it took nor what the server saw by then. The
//! name-resolution timeout cannot be provoked without a name server that
//! stalls: a unit test checks that its setting reaches `ureq`. The minimum
//! rate of a body is tested with a clock that the test controls, in the
//! unit tests of the client.

use std::time::Duration;

use lasrust_io::{ByteSource, Failure, HttpSettings};

use crate::test_server::{Fault, TestServer};
use crate::{MOST, ca_bundle, client_with, object, pattern, within};

fn short(read: u64, connect: u64) -> HttpSettings {
    let mut settings = HttpSettings::default();
    settings.read_timeout = Duration::from_millis(read);
    settings.connect_timeout = Duration::from_millis(connect);
    settings
}

/// Headers that come a byte every 20 ms pass a read timeout of 10 s, never
/// the headers timeout of D33, here 200 ms: no request waits for ever for
/// its headers.
#[test]
fn headers_that_trickle_time_out() {
    let server = TestServer::start();
    server.put("/tile.laz", pattern(100));
    server.faults(
        "/tile.laz",
        [Fault::TrickleHeaders(Duration::from_millis(20))],
    );
    let mut settings = short(10_000, 10_000);
    settings.headers_timeout = Duration::from_millis(200);
    let client = client_with(settings, &[]);
    let error = object(&client, &server.url("/tile.laz"))
        .read(0..10)
        .unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Timeout), "{error}");
    assert!(
        error
            .to_string()
            .contains("headers of the answer did not arrive"),
        "{error}"
    );
}

/// The same over TLS, the headers in one record sent a byte every 10 ms on
/// the socket: rustls reads a record in many reads of the socket, and each
/// is given what is left of the headers timeout, which still holds.
#[test]
fn headers_that_trickle_under_tls_time_out() {
    let server = TestServer::start_tls();
    server.put("/tile.laz", pattern(100));
    server.faults("/tile.laz", [Fault::TrickleWire(Duration::from_millis(10))]);
    let mut settings = short(10_000, 10_000);
    settings.headers_timeout = Duration::from_millis(200);
    let client = client_with(settings, &[("SSL_CERT_FILE", ca_bundle())]);
    let tile = object(&client, &server.url("/tile.laz"));
    let error = within(move || tile.read(0..10)).unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Timeout), "{error}");
    assert!(
        error
            .to_string()
            .contains("headers of the answer did not arrive"),
        "{error}"
    );
}

/// A server that takes the request and never answers: the idle read timeout.
#[test]
fn a_stalled_connection_times_out() {
    let server = TestServer::start();
    server.put("/tile.laz", pattern(1000));
    server.faults("/tile.laz", [Fault::Stall]);
    let client = client_with(short(200, 10_000), &[]);
    let error = object(&client, &server.url("/tile.laz"))
        .read(0..10)
        .unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Timeout), "{error}");
    assert!(
        error
            .to_string()
            .contains("timed out waiting for a byte of the answer"),
        "{error}"
    );
}

/// A body that stops coming: the idle read timeout, within the body.
#[test]
fn a_body_that_stops_times_out() {
    let server = TestServer::start();
    server.put("/tile.laz", pattern(1000));
    server.faults("/tile.laz", [Fault::StallBody(100), Fault::StallBody(100)]);
    let client = client_with(short(200, 10_000), &[]);
    let tile = object(&client, &server.url("/tile.laz"));
    let error = tile.read(0..1000).unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Timeout), "{error}");
    let error = tile.read_all(MOST).unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Timeout), "{error}");
}

/// A connection whose TLS handshake is never answered: the connection
/// timeout, which covers the handshake.
#[test]
fn a_handshake_that_never_ends_times_out() {
    let silent = TestServer::start_silent();
    let client = client_with(short(10_000, 200), &[]);
    let url = format!("https://{}/tile.laz", silent.addr());
    let error = object(&client, &url).read(0..10).unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Timeout), "{error}");
    assert!(
        error
            .to_string()
            .contains("timed out opening the connection"),
        "{error}"
    );
}

/// A proxy that never answers `CONNECT`: the connection timeout, which
/// covers the tunnel.
#[test]
fn a_proxy_that_never_answers_times_out() {
    let server = TestServer::start_tls();
    server.put("/tile.laz", pattern(100));
    let proxy = TestServer::start();
    let target = server.addr().to_string();
    proxy.faults(&target, [Fault::Stall]);
    let proxy_url = proxy.url("");
    let env = [
        ("HTTPS_PROXY", proxy_url.as_str()),
        ("SSL_CERT_FILE", ca_bundle()),
    ];
    let client = client_with(short(10_000, 200), &env);
    let error = object(&client, &server.url("/tile.laz"))
        .read(0..10)
        .unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Timeout), "{error}");
    // The proxy never opened the tunnel: the server saw nothing.
    assert_eq!(server.connections(), 0);
}
