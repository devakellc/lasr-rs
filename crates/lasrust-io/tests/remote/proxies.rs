//! Proxies from the environment, through a real CONNECT proxy (IO-16): each
//! variable, in each case, for each scheme, and `NO_PROXY`. The rules
//! themselves are tested case by case in the unit tests of the client.

use std::collections::BTreeMap;

use lasrust_io::{ByteSource, Failure};

use crate::test_server::{Fault, TestServer};
use crate::{ca_bundle, client, host_key, object, pattern};

/// Two servers, `http` and `https`, and two proxies, so that a test sees
/// which proxy, if any, served each request.
struct Setup {
    http: TestServer,
    https: TestServer,
    first: TestServer,
    second: TestServer,
}

impl Setup {
    fn new() -> Self {
        let setup = Self {
            http: TestServer::start(),
            https: TestServer::start_tls(),
            first: TestServer::start(),
            second: TestServer::start(),
        };
        setup.http.put("/tile.laz", pattern(100));
        setup.https.put("/tile.laz", pattern(100));
        setup
    }

    /// Reads from both servers with `vars`, in which `FIRST` and `SECOND`
    /// stand for the URLs of the two proxies. Returns, for `http` then
    /// `https`, the proxy that tunnelled the request: 1, 2, or 0 for none.
    fn route(&self, vars: &[(&str, &str)]) -> (u8, u8) {
        let first = self.first.url("");
        let second = self.second.url("");
        let mut env: Vec<(&str, &str)> = vars
            .iter()
            .map(|&(name, value)| match value {
                "FIRST" => (name, first.as_str()),
                "SECOND" => (name, second.as_str()),
                _ => (name, value),
            })
            .collect();
        env.push(("SSL_CERT_FILE", ca_bundle()));
        let client = client(&env);
        let route = |server: &TestServer| {
            let before = (self.first.seen().len(), self.second.seen().len());
            object(&client, &server.url("/tile.laz"))
                .read(0..10)
                .unwrap();
            let after = (self.first.seen().len(), self.second.seen().len());
            match (after.0 - before.0, after.1 - before.1) {
                (0, 0) => 0,
                (1, 0) => 1,
                (0, 1) => 2,
                other => panic!("both proxies used: {other:?}"),
            }
        };
        (route(&self.http), route(&self.https))
    }
}

#[test]
fn each_variable_case_and_scheme() {
    let setup = Setup::new();
    // The variables, then the proxy of the `http` and the `https` request.
    type Case<'a> = (&'a [(&'a str, &'a str)], (u8, u8));
    let cases: &[Case] = &[
        (&[], (0, 0)),
        (&[("HTTP_PROXY", "FIRST")], (1, 0)),
        (&[("http_proxy", "FIRST")], (1, 0)),
        (&[("HTTPS_PROXY", "FIRST")], (0, 1)),
        (&[("https_proxy", "FIRST")], (0, 1)),
        (&[("ALL_PROXY", "FIRST")], (1, 1)),
        (&[("all_proxy", "FIRST")], (1, 1)),
        (&[("HTTP_PROXY", "FIRST"), ("http_proxy", "SECOND")], (1, 0)),
        (
            &[("HTTPS_PROXY", "FIRST"), ("https_proxy", "SECOND")],
            (0, 1),
        ),
        (&[("ALL_PROXY", "FIRST"), ("all_proxy", "SECOND")], (1, 1)),
        (&[("ALL_PROXY", "FIRST"), ("HTTPS_PROXY", "SECOND")], (1, 2)),
        (&[("all_proxy", "FIRST"), ("http_proxy", "SECOND")], (2, 1)),
        (
            &[("HTTP_PROXY", "FIRST"), ("HTTPS_PROXY", "SECOND")],
            (1, 2),
        ),
        (&[("HTTPS_PROXY", ""), ("ALL_PROXY", "SECOND")], (2, 2)),
    ];
    for (vars, expected) in cases {
        assert_eq!(setup.route(vars), *expected, "{vars:?}");
    }
}

#[test]
fn no_proxy_in_either_case() {
    let setup = Setup::new();
    for name in ["NO_PROXY", "no_proxy"] {
        for (hosts, expected) in [
            ("127.0.0.1", (0, 0)),
            ("example.com, 127.0.0.1", (0, 0)),
            ("*", (0, 0)),
            ("example.com", (1, 1)),
            ("127.0.0.10", (1, 1)),
        ] {
            let vars = [("ALL_PROXY", "FIRST"), (name, hosts)];
            assert_eq!(setup.route(&vars), expected, "{name}={hosts}");
        }
    }
}

/// A connection through a proxy is one connection, counted for the host it
/// reaches, and reused like any other (IO-7, IO-13).
#[test]
fn a_tunnel_is_one_connection_reused() {
    let server = TestServer::start_tls();
    server.put("/tile.laz", pattern(1000));
    let proxy = TestServer::start();
    let proxy_url = proxy.url("");
    let client = client(&[
        ("HTTPS_PROXY", proxy_url.as_str()),
        ("SSL_CERT_FILE", ca_bundle()),
    ]);
    let tile = object(&client, &server.url("/tile.laz"));
    for i in 0..10 {
        tile.read(i * 10..i * 10 + 10).unwrap();
    }
    assert_eq!(proxy.connections(), 1);
    assert_eq!(server.connections(), 1);
    let connect = &proxy.seen()[0];
    assert_eq!(connect.method, "CONNECT");
    assert_eq!(connect.target, server.addr().to_string());
    assert_eq!(server.seen().len(), 10);
    let expected = BTreeMap::from([(host_key(&server), 1)]);
    assert_eq!(client.connections_opened(), expected);
}

/// The credentials of a proxy URL go to the proxy, and nowhere else.
#[test]
fn proxy_credentials_reach_the_proxy_only() {
    let server = TestServer::start();
    server.put("/tile.laz", pattern(100));
    let proxy = TestServer::start();
    let proxy_url = format!("http://lasr:s3cret@{}", proxy.addr());
    let client = client(&[("HTTP_PROXY", proxy_url.as_str())]);
    let tile = object(&client, &server.url("/tile.laz"));
    tile.read(0..10).unwrap();
    // "lasr:s3cret" in base64.
    let connect = &proxy.seen()[0];
    assert_eq!(
        connect.header("proxy-authorization"),
        Some("Basic bGFzcjpzM2NyZXQ=")
    );
    assert_eq!(server.seen()[0].header("proxy-authorization"), None);
    assert!(!format!("{client:?}").contains("s3cret"));
    // A refused tunnel is an error without the credentials.
    proxy.faults(&server.addr().to_string(), [Fault::Status(407)]);
    let other = object(
        &crate::client(&[("HTTP_PROXY", proxy_url.as_str())]),
        &server.url("/tile.laz"),
    );
    let error = other.read(0..10).unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Final), "{error}");
    let shown = format!("{error} {error:?}");
    assert!(
        !shown.contains("s3cret") && !shown.contains("bGFzcjpzM2NyZXQ"),
        "{shown}"
    );
}

/// A proxy that refuses the tunnel with a 4xx is final, 407 saying that it
/// asks for authentication; a 502, 503 or 504 of the proxy is transient (F6
/// of the review). No connection is counted: none was established (F7).
#[test]
fn a_proxy_that_refuses_the_tunnel() {
    let server = TestServer::start();
    server.put("/tile.laz", pattern(100));
    let proxy = TestServer::start();
    let target = server.addr().to_string();
    let proxy_url = proxy.url("");
    let client = client(&[("HTTP_PROXY", proxy_url.as_str())]);
    let tile = object(&client, &server.url("/tile.laz"));
    for (status, failure, cause) in [
        (407, Failure::Final, "the proxy asks for authentication"),
        (
            403,
            Failure::Final,
            "the proxy refused the tunnel (403 Forbidden)",
        ),
        (
            502,
            Failure::ConnectFailed,
            "could not open the tunnel (502 Bad Gateway)",
        ),
        (
            503,
            Failure::ConnectFailed,
            "could not open the tunnel (503",
        ),
        (
            504,
            Failure::ConnectFailed,
            "could not open the tunnel (504",
        ),
    ] {
        proxy.faults(&target, [Fault::Status(status)]);
        let error = tile.read(0..10).unwrap_err();
        assert_eq!(error.failure(), Some(failure), "{status}: {error}");
        assert!(error.to_string().contains(cause), "{status}: {error}");
    }
    assert_eq!(server.connections(), 0);
    assert!(client.connections_opened().is_empty());
    // Once the proxy opens it, the tunnel is one connection.
    tile.read(0..10).unwrap();
    assert_eq!(
        client.connections_opened(),
        BTreeMap::from([(host_key(&server), 1)])
    );
}

/// D414: for an `http` address the port may be why a proxy refuses the tunnel, and the
/// message says what helps; for an `https` one, and when the proxy asks for a password
/// or fails for a moment, it does not. Nothing of a query, a password or the proxy shows.
#[test]
fn a_refused_tunnel_for_http_says_what_helps() {
    let proxy = TestServer::start();
    let proxy_url = format!("http://lasr:s3cret@{}", proxy.addr());
    let client = client(&[("ALL_PROXY", proxy_url.as_str())]);
    let read = |url: &str, target: &str, status| {
        proxy.faults(target, [Fault::Status(status)]);
        let error = object(&client, url).read(0..10).unwrap_err();
        for hidden in ["s3cret", "QZXJ", &proxy.addr().to_string()] {
            assert!(!error.to_string().contains(hidden), "{hidden}: {error}");
        }
        error.to_string()
    };
    for (url, target, port) in [
        (
            "http://plain.invalid/a.laz?sig=QZXJ",
            "plain.invalid:80",
            "port 80,",
        ),
        (
            "http://plain.invalid:8080/a.laz",
            "plain.invalid:8080",
            "port 8080,",
        ),
    ] {
        let message = read(url, target, 403);
        for part in [
            "refused the tunnel (403 Forbidden)",
            port,
            "the https address",
            "NO_PROXY",
        ] {
            assert!(message.contains(part), "{part}: {message}");
        }
    }
    for (url, target, status) in [
        ("https://tls.invalid/a.laz?sig=QZXJ", "tls.invalid:443", 403),
        ("https://tls.invalid:8443/a.laz", "tls.invalid:8443", 403),
        ("http://plain.invalid:443/a.laz", "plain.invalid:443", 403),
        ("http://plain.invalid/a.laz", "plain.invalid:80", 407),
        ("http://plain.invalid/a.laz", "plain.invalid:80", 502),
    ] {
        let message = read(url, target, status);
        assert!(message.contains(&status.to_string()), "{message}");
        assert!(!message.contains("NO_PROXY"), "{message}");
    }
}
