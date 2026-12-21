//! Remote access against the local test server (VF-6): requests and their
//! answers (IO-1, IO-3, IO-4, IO-15), connections (IO-7, IO-13), timeouts
//! (IO-8), proxies and trusted certificates (IO-16). The tests assert on
//! requests, bytes and connections, never on wall time.
//!
//! One test, `a_public_server_is_reached_without_bundle`, needs the network
//! and is ignored by default: `cargo test -p lasr-io --test remote --
//! --ignored` runs it.

#![cfg(feature = "remote")]

#[path = "../test_server/mod.rs"]
mod test_server;

mod certificates;
mod connections;
mod proxies;
mod requests;
mod timeouts;

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use lasr_io::{Environment, HttpClient, HttpObject, HttpSettings, Url};

/// A client with the default settings and the variables `env`.
fn client(env: &[(&str, &str)]) -> Arc<HttpClient> {
    client_with(HttpSettings::default(), env)
}

fn client_with(settings: HttpSettings, env: &[(&str, &str)]) -> Arc<HttpClient> {
    let env = Environment::from_pairs(env.iter().copied());
    Arc::new(HttpClient::new(&settings, &env).unwrap())
}

fn url(text: &str) -> Url {
    Url::parse(text).unwrap()
}

/// The object at `text`, read with `client`.
fn object(client: &Arc<HttpClient>, text: &str) -> HttpObject {
    HttpObject::new(Arc::clone(client), url(text))
}

/// `length` bytes, byte `i` being `i * 7 % 251`.
fn pattern(length: usize) -> Vec<u8> {
    (0..length).map(|i| (i * 7 % 251) as u8).collect()
}

/// A file holding `bytes`, by its path, in a directory of this test process:
/// two runs of the tests at once do not share it. Each test gives its own
/// name, since tests run at once.
fn temp_file(name: &str, bytes: &[u8]) -> String {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("lasr-io-remote-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path.to_str().unwrap().to_string()
}

/// A bundle with the certificate of the test server's private CA, written
/// once for all the tests.
fn ca_bundle() -> &'static str {
    static BUNDLE: OnceLock<String> = OnceLock::new();
    BUNDLE.get_or_init(|| temp_file("ca.pem", test_server::CA_PEM))
}

/// The key of a host in the counts of connections opened.
fn host_key(server: &test_server::TestServer) -> String {
    format!("127.0.0.1:{}", server.addr().port())
}
