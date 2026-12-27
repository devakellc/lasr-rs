//! The bounds of a call (IO-8 with D33, IO-15) against answers that would
//! keep it going: bytes that give no body, slow or fast, chunk framing or
//! trailers that never end, a TLS record that arrives slowly, and the bodies
//! of answers that are not used. Each call runs under the watchdog of
//! `within`, and each ends by its own bound, far sooner: a window of 200 ms,
//! or the allowance of what an answer may send beyond its body.

use std::time::Duration;

use lasrust_io::{ByteSource, Failure, HttpSettings};

use crate::test_server::{Fault, TestServer};
use crate::{MOST, ca_bundle, client_with, object, pattern, within};

/// A minimum rate of 4 KiB/s over windows of 200 ms, and a read timeout of
/// 10 s, so that the rate, never the read timeout, ends a slow answer.
fn settings() -> HttpSettings {
    let mut settings = HttpSettings::default();
    settings.min_body_rate = 4096;
    settings.body_rate_window = Duration::from_millis(200);
    settings.read_timeout = Duration::from_secs(10);
    settings
}

/// [`settings`] without the rate, for answers that arrive: a busy machine may
/// hold one up for longer than a window.
fn unhurried() -> HttpSettings {
    let mut settings = settings();
    settings.min_body_rate = 0;
    settings
}

fn trailers(every: Duration) -> Fault {
    Fault::EndlessTrailers {
        status: None,
        every,
    }
}

/// Trailers that never end, a line of 100 bytes every 50 ms: 2 KB/s, under
/// the rate. The ranged read asks for one byte past its range, so it reads
/// into them; the rate ends it.
#[test]
fn slow_endless_trailers_end_by_the_minimum_rate() {
    let server = TestServer::start();
    server.put("/tile.laz", pattern(1000));
    server.faults("/tile.laz", [trailers(Duration::from_millis(50))]);
    let client = client_with(settings(), &[]);
    let tile = object(&client, &server.url("/tile.laz"));
    let error = within(move || tile.read(0..10)).unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Timeout), "{error}");
    let message = error.to_string();
    assert!(
        message.contains("came slower than 4096 bytes per second"),
        "{message}"
    );
}

/// Trailers that never end and come as fast as the connection takes them:
/// the allowance of what an answer may send beyond its body ends the call,
/// as final. The rate is turned off, so that a server slowed by a busy
/// machine cannot end it first.
#[test]
fn fast_endless_trailers_end_by_the_allowance() {
    let server = TestServer::start();
    server.put("/tile.laz", pattern(1000));
    server.faults(
        "/tile.laz",
        [trailers(Duration::ZERO), trailers(Duration::ZERO)],
    );
    let client = client_with(unhurried(), &[]);
    let url = server.url("/tile.laz");
    let ranged = object(&client, &url);
    let error = within(move || ranged.read(0..10)).unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Final), "{error}");
    let message = error.to_string();
    assert!(message.contains("beyond its body of 10 bytes"), "{message}");
    assert!(message.contains("more than the 1048576 bytes"), "{message}");
    // The whole object, the same way.
    let whole = object(&client, &url);
    let error = within(move || whole.read_all(MOST)).unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Final), "{error}");
    assert!(
        error.to_string().contains("beyond its body of 1000 bytes"),
        "{error}"
    );
}

/// A body of 4,000 bytes sent as one TLS record, a byte every millisecond
/// on the wire: no plaintext comes before the record is complete, but the
/// bytes of the record count, and the rate ends the call.
#[test]
fn a_trickled_tls_record_ends_by_the_minimum_rate() {
    let server = TestServer::start_tls();
    server.put("/tile.laz", pattern(4000));
    server.faults("/tile.laz", [Fault::TrickleWire(Duration::from_millis(1))]);
    let client = client_with(settings(), &[("SSL_CERT_FILE", ca_bundle())]);
    let tile = object(&client, &server.url("/tile.laz"));
    let error = within(move || tile.read_all(MOST)).unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Timeout), "{error}");
    assert!(error.to_string().contains("came slower than"), "{error}");
}

/// A chunk whose size line carries an extension of 1,000 bytes, sent a byte
/// every 10 ms: framing that gives no body, which the rate ends. The line
/// takes 10 s: a client that a busy machine stops until it is complete would
/// refuse it, `ureq` taking no size line of more than 20 bytes.
#[test]
fn trickled_chunk_framing_ends_by_the_minimum_rate() {
    let server = TestServer::start();
    server.put("/tile.laz", pattern(1000));
    server.faults(
        "/tile.laz",
        [Fault::TrickleFraming(Duration::from_millis(10))],
    );
    let client = client_with(settings(), &[]);
    let tile = object(&client, &server.url("/tile.laz"));
    let error = within(move || tile.read_all(MOST)).unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Timeout), "{error}");
}

/// The bodies of answers that are not used: an error page with endless
/// trailers is chunked, so it is not read at all; one whose length is
/// announced is read under the same bounds, and a slow one is cut by the
/// rate. Either way the call ends with the status of the answer.
#[test]
fn unused_bodies_do_not_hold_the_call() {
    let server = TestServer::start();
    server.put("/tile.laz", pattern(1000));
    let page = |status, every| Fault::TricklePage { status, every };
    server.faults(
        "/tile.laz",
        [
            Fault::EndlessTrailers {
                status: Some(503),
                every: Duration::ZERO,
            },
            // 100 s for the page without the rate, which cuts it at 200 ms.
            page(503, Duration::from_millis(100)),
            page(404, Duration::from_millis(100)),
        ],
    );
    let client = client_with(settings(), &[]);
    for failure in [Failure::Throttled, Failure::Throttled, Failure::NotFound] {
        let reader = std::sync::Arc::new(object(&client, &server.url("/tile.laz")));
        let error = within(move || reader.read(0..10)).unwrap_err();
        assert_eq!(error.failure(), Some(failure), "{error}");
    }
    let tile = object(&client_with(unhurried(), &[]), &server.url("/tile.laz"));
    assert_eq!(tile.read(0..10).unwrap(), &pattern(10)[..]);
}

/// A redirect whose body has endless trailers: its body is not read, and the
/// redirect is followed.
#[test]
fn a_redirect_with_endless_trailers_is_followed() {
    let server = TestServer::start();
    server.put("/moved", pattern(100));
    server.faults(
        "/tile.laz",
        [Fault::EndlessTrailers {
            status: Some(302),
            every: Duration::ZERO,
        }],
    );
    let client = client_with(unhurried(), &[]);
    let tile = object(&client, &server.url("/tile.laz"));
    let bytes = within(move || tile.read(0..10)).unwrap();
    assert_eq!(bytes, &pattern(100)[..10]);
}
