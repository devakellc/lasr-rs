//! Connections kept open and reused, the size of the idle pool (IO-7), and
//! the count of connections opened (IO-13): those established and ready for
//! requests. When every connection the server accepts is established, as
//! here, the count equals what the server accepted; a connection whose TLS
//! handshake or tunnel fails is not counted (tests of the certificates and
//! the proxies).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::thread;

use lasrust_io::{ByteSource, HttpClient, HttpSettings};

use crate::test_server::{Fault, TestServer};
use crate::{MOST, client, client_with, host_key, object, pattern};

#[test]
fn connections_are_kept_open_and_reused() {
    let server = TestServer::start();
    server.put("/tile.laz", pattern(1000));
    server.put("/ept.json", b"{}".to_vec());
    let client = client(&[]);
    let tile = object(&client, &server.url("/tile.laz"));
    let ept = object(&client, &server.url("/ept.json"));
    for i in 0..20 {
        tile.read(i * 10..i * 10 + 10).unwrap();
        ept.read_all(MOST).unwrap();
    }
    assert_eq!(server.connections(), 1);
    assert!(server.seen().iter().all(|seen| seen.connection == 0));
    let expected = BTreeMap::from([(host_key(&server), 1)]);
    assert_eq!(client.connections_opened(), expected);
}

/// The count is exact: a connection that the server closes is opened again,
/// and both sides count the same.
#[test]
fn connections_opened_are_counted_exactly() {
    let server = TestServer::start();
    server.put("/tile.laz", pattern(1000));
    server.faults(
        "/tile.laz",
        [Fault::Pass, Fault::Close, Fault::Pass, Fault::Close],
    );
    server.faults("/tile.laz", [Fault::Drop, Fault::Pass]);
    let client = client(&[]);
    let tile = object(&client, &server.url("/tile.laz"));
    for _ in 0..6 {
        let _ = tile.read(0..10);
    }
    tile.read(0..10).unwrap();
    // Closed after the second and the fourth answer, and dropped at the
    // fifth request: four connections.
    assert_eq!(server.connections(), 4);
    let expected = BTreeMap::from([(host_key(&server), 4)]);
    assert_eq!(client.connections_opened(), expected);
}

#[test]
fn connections_are_counted_per_host() {
    let first = TestServer::start();
    let second = TestServer::start();
    first.put("/a", pattern(10));
    second.put("/b", pattern(10));
    let client = client(&[]);
    object(&client, &first.url("/a")).read_all(MOST).unwrap();
    object(&client, &second.url("/b")).read_all(MOST).unwrap();
    object(&client, &first.url("/a")).read_all(MOST).unwrap();
    let expected = BTreeMap::from([(host_key(&first), 1), (host_key(&second), 1)]);
    assert_eq!(client.connections_opened(), expected);
}

/// Two waves of `wave` requests at once, each wave held at the server until
/// all its requests have arrived, so that `wave` connections are open at
/// once. Returns the connections that the server accepted.
fn two_waves(client: &Arc<HttpClient>, server: &TestServer, wave: usize) -> usize {
    server.put("/tile.laz", pattern(100));
    let tile = Arc::new(object(client, &server.url("/tile.laz")));
    for _ in 0..2 {
        server.faults_any(vec![Fault::Hold(wave); wave]);
        let threads: Vec<_> = (0..wave)
            .map(|_| {
                let tile = Arc::clone(&tile);
                thread::spawn(move || tile.read(0..10).unwrap())
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
    }
    let opened: u64 = client.connections_opened().values().sum();
    assert_eq!(opened as usize, server.connections());
    server.connections()
}

/// The idle pool keeps as many connections per host as the ceiling of IO-6
/// lets be busy at once (IO-7); `ureq` would keep 3.
#[test]
fn the_idle_pool_keeps_every_connection_of_a_wave() {
    let server = TestServer::start();
    let mut settings = HttpSettings::default();
    settings.scheduler.ceiling = 16;
    let client = client_with(settings, &[]);
    // The second wave reuses the 16 connections of the first.
    assert_eq!(two_waves(&client, &server, 16), 16);
}

/// The client alone does not limit the requests in flight, which is the
/// scheduler's work: a wave larger than the ceiling leaves more connections
/// than the pool keeps, and those beyond it are closed.
#[test]
fn a_smaller_idle_pool_closes_the_connections_beyond_it() {
    let server = TestServer::start();
    let mut settings = HttpSettings::default();
    settings.scheduler.ceiling = 4;
    let client = client_with(settings, &[]);
    // 4 connections of the first wave are kept; the second opens 12.
    assert_eq!(two_waves(&client, &server, 16), 28);
}

#[test]
fn the_default_idle_pool_is_the_ceiling_of_io6() {
    assert_eq!(HttpSettings::default().scheduler.ceiling, 64);
    let server = TestServer::start();
    let client = client(&[]);
    assert_eq!(two_waves(&client, &server, 64), 64);
}
