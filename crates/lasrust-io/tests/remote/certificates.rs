//! Trusted certificates (IO-16, D20): a server whose certificate comes from
//! a private CA is reached with `SSL_CERT_FILE` and with `AWS_CA_BUNDLE`, and
//! refused without either; a public server is reached without either.

use lasrust_io::{ByteSource, Environment, Failure, HttpClient, HttpSettings};

use crate::test_server::TestServer;
use crate::{ca_bundle, client, object, pattern, temp_file};

#[test]
fn a_private_ca_is_trusted_with_either_bundle() {
    let server = TestServer::start_tls();
    let bytes = pattern(1000);
    server.put("/tile.laz", bytes.clone());
    let other = temp_file("other.pem", include_bytes!("../test_server/tls/server.pem"));
    for env in [
        vec![("SSL_CERT_FILE", ca_bundle())],
        vec![("AWS_CA_BUNDLE", ca_bundle())],
        vec![
            ("SSL_CERT_FILE", ca_bundle()),
            ("AWS_CA_BUNDLE", ca_bundle()),
        ],
        // The CA in either bundle is enough.
        vec![
            ("SSL_CERT_FILE", other.as_str()),
            ("AWS_CA_BUNDLE", ca_bundle()),
        ],
        vec![
            ("SSL_CERT_FILE", ca_bundle()),
            ("AWS_CA_BUNDLE", other.as_str()),
        ],
    ] {
        let client = client(&env);
        let tile = object(&client, &server.url("/tile.laz"));
        assert_eq!(tile.read(0..100).unwrap(), &bytes[..100], "{env:?}");
    }
}

#[test]
fn a_private_ca_is_refused_without_bundle() {
    let server = TestServer::start_tls();
    server.put("/tile.laz", pattern(1000));
    let other = temp_file(
        "refused.pem",
        include_bytes!("../test_server/tls/server.pem"),
    );
    for env in [
        vec![],
        vec![("SSL_CERT_FILE", "")],
        // A bundle that holds a certificate, but not the CA's.
        vec![("AWS_CA_BUNDLE", other.as_str())],
    ] {
        let client = client(&env);
        let error = object(&client, &server.url("/tile.laz"))
            .read(0..100)
            .unwrap_err();
        assert_eq!(error.failure(), Some(Failure::Final), "{env:?}: {error}");
        let message = error.to_string();
        assert!(message.contains("certificate"), "{message}");
        assert!(server.seen().is_empty(), "the request was sent: {message}");
        assert!(client.connections_opened().is_empty());
    }
}

/// A certificate from the trusted CA that does not name the host is
/// refused, and the connection, accepted by the server but never
/// established, is not counted (F7 of the review).
#[test]
fn a_certificate_for_another_name_is_refused() {
    let server = TestServer::start_tls_other_name();
    server.put("/tile.laz", pattern(100));
    let client = client(&[("SSL_CERT_FILE", ca_bundle())]);
    let error = object(&client, &server.url("/tile.laz"))
        .read(0..10)
        .unwrap_err();
    assert_eq!(error.failure(), Some(Failure::Final), "{error}");
    let message = error.to_string();
    assert!(
        message.contains("TLS: invalid peer certificate"),
        "{message}"
    );
    assert!(message.contains("not valid for name"), "{message}");
    assert!(server.seen().is_empty());
    assert_eq!(server.connections(), 1);
    assert!(client.connections_opened().is_empty());
}

/// Needs the network: reads the start of a public object over HTTPS, with
/// the bundled public roots alone and with a bundle of the test CA added,
/// which must not replace them. The job `public-server` of `nightly.yml` runs
/// it by name, after it asked the server with another program.
#[test]
#[ignore = "needs the network"]
fn a_public_server_is_reached_without_bundle() {
    let url = "https://s3-us-west-2.amazonaws.com/usgs-lidar-public/\
               AZ_BrawleyRillito_TL_2018/ept.json";
    for env in [vec![], vec![("SSL_CERT_FILE", ca_bundle())]] {
        let client = client(&env);
        let ept = object(&client, url);
        let bytes = ept.read(0..64).unwrap();
        assert_eq!(bytes.len(), 64);
        assert_eq!(bytes[0], b'{');
        let opened: u64 = client.connections_opened().values().sum();
        println!(
            "{env:?}: 1 request, {} bytes, length {:?}, {opened} connection",
            bytes.len(),
            ept.length()
        );
    }
}

/// A bundle that has no end, or is far longer than any, is refused by its
/// length, and not held.
#[test]
fn a_bundle_too_long_is_refused() {
    let path = temp_file("long.pem", &vec![b'\n'; (16 << 20) + 1]);
    let env = Environment::from_pairs([("SSL_CERT_FILE", path.as_str())]);
    let error = HttpClient::new(&HttpSettings::default(), &env).unwrap_err();
    let text = error.to_string();
    assert!(
        text.contains("SSL_CERT_FILE") && text.contains("longer than 16777216"),
        "{text}"
    );
}
