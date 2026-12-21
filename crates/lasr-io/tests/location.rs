//! Locations (IO-2), query strings kept for the requests (IO-3, IO-41) and
//! never printed (IO-4). These tests need no network and run with and without
//! the feature `remote`.

use std::path::PathBuf;

use lasr_io::{Error, Location, Url};

fn url(text: &str) -> Url {
    Url::parse(text).unwrap()
}

fn s3(bucket: &str, key: &str) -> Location {
    Location::S3 {
        bucket: bucket.into(),
        key: key.into(),
    }
}

#[test]
fn every_accepted_form() {
    let cases = [
        ("tile.las", Location::Local(PathBuf::from("tile.las"))),
        (
            "data/a b.laz",
            Location::Local(PathBuf::from("data/a b.laz")),
        ),
        (
            "/data/tile.copc.laz",
            Location::Local(PathBuf::from("/data/tile.copc.laz")),
        ),
        (
            r"C:\data\tile.las",
            Location::Local(PathBuf::from(r"C:\data\tile.las")),
        ),
        (
            "C:/data/tile.las",
            Location::Local(PathBuf::from("C:/data/tile.las")),
        ),
        (
            r"\\server\share\t.las",
            Location::Local(PathBuf::from(r"\\server\share\t.las")),
        ),
        ("/vsistdin", Location::Local(PathBuf::from("/vsistdin"))),
        ("http://h/x.laz", Location::Http(url("http://h/x.laz"))),
        ("https://h/x.laz", Location::Http(url("https://h/x.laz"))),
        (
            "HTTPS://H.example/x.laz",
            Location::Http(url("https://h.example/x.laz")),
        ),
        (
            "/vsicurl/https://h/a/ept.json",
            Location::Http(url("https://h/a/ept.json")),
        ),
        (
            "/vsicurl/http://h:8080/x.laz",
            Location::Http(url("http://h:8080/x.laz")),
        ),
        ("s3://bucket/a/b/c.laz", s3("bucket", "a/b/c.laz")),
        ("S3://bucket/c.laz", s3("bucket", "c.laz")),
        ("/vsis3/bucket/a/b/c.laz", s3("bucket", "a/b/c.laz")),
    ];
    for (text, expected) in cases {
        let location = Location::parse(text).unwrap_or_else(|e| panic!("{text}: {e}"));
        assert_eq!(location, expected, "{text}");
        assert_eq!(
            location.is_remote(),
            !matches!(expected, Location::Local(_))
        );
    }
}

#[test]
fn urls_give_host_port_and_scheme() {
    let cases = [
        ("http://h/x", false, "h", 80),
        ("https://h/x", true, "h", 443),
        ("https://H.Example:8443/x", true, "h.example", 8443),
        ("http://user:pw@h:81/x?q=1", false, "h", 81),
        ("https://[::1]:9000/x", true, "[::1]", 9000),
        ("https://[::1]/x", true, "[::1]", 443),
        ("https://h", true, "h", 443),
        ("https://h:/x", true, "h", 443),
    ];
    for (text, https, host, port) in cases {
        let url = url(text);
        assert_eq!(
            (url.is_https(), url.host(), url.port()),
            (https, host, port),
            "{text}"
        );
    }
}

#[test]
fn other_vsi_prefixes_are_errors_that_name_them() {
    for (text, prefix) in [
        ("/vsizip/archive.zip/tile.las", "/vsizip/"),
        ("/vsigs/bucket/tile.las", "/vsigs/"),
        ("/vsiaz/container/tile.las", "/vsiaz/"),
        ("/vsimem/tile.las", "/vsimem/"),
        ("/vsis3_streaming/bucket/tile.las", "/vsis3_streaming/"),
        ("/vsicurl_streaming/https://h/x", "/vsicurl_streaming/"),
        ("/vsicurl?url=https://h/x&sig=secret", "/vsicurl?"),
    ] {
        let error = Location::parse(text).unwrap_err();
        assert!(
            matches!(&error, Error::UnsupportedPrefix { prefix: p } if p == prefix),
            "{text}: {error:?}"
        );
        let message = error.to_string();
        assert!(message.contains(prefix), "{message}");
        assert!(!message.contains("secret"), "{message}");
    }
}

#[test]
fn other_schemes_and_incomplete_locations_are_errors() {
    for (text, scheme) in [
        ("gs://b/k", "gs"),
        ("ftp://h/x", "ftp"),
        ("file:///x.las", "file"),
    ] {
        let error = Location::parse(text).unwrap_err();
        assert!(
            matches!(&error, Error::UnsupportedScheme { scheme: s } if s == scheme),
            "{text}: {error:?}"
        );
    }
    for text in [
        "",
        "http://",
        "https:///path",
        "https://user:secret@/path",
        "https://h:port/x",
        "s3://bucket",
        "s3://bucket/",
        "s3:///key",
        "/vsis3/bucket",
        "/vsicurl/ftp://user:secret@h/x",
        "/vsicurl/relative/path",
    ] {
        let error = Location::parse(text).unwrap_err();
        assert!(
            matches!(error, Error::InvalidLocation { .. }),
            "{text}: {error:?}"
        );
        assert!(!error.to_string().contains("secret"), "{error}");
    }
}

#[test]
fn query_strings_and_credentials_are_never_printed() {
    let text = "https://user:password@h.example/data/ept.json?X-Amz-Signature=secret&t=1#frag";
    let location = Location::parse(text).unwrap();
    let Location::Http(url) = &location else {
        panic!("{location:?}")
    };
    assert!(url.has_query());
    for shown in [
        url.to_string(),
        format!("{url:?}"),
        location.to_string(),
        format!("{location:?}"),
    ] {
        assert!(shown.contains("https://h.example/data/ept.json"), "{shown}");
        for hidden in ["?", "secret", "password", "user", "frag", "t=1"] {
            assert!(!shown.contains(hidden), "{hidden} in {shown}");
        }
    }
}

/// The URLs derived from an `ept.json` URL keep its query string (IO-41).
/// `Url` equality compares the query string, which is never printed.
#[test]
fn derived_locations_keep_the_query_string() {
    let ept = Location::parse("https://h/data/ept.json?sig=1").unwrap();
    assert_eq!(
        ept.resolve("ept-hierarchy/0-0-0-0.json"),
        Location::Http(url("https://h/data/ept-hierarchy/0-0-0-0.json?sig=1"))
    );
    assert_ne!(
        ept.resolve("ept-data/0-0-0-0.laz"),
        Location::Http(url("https://h/data/ept-data/0-0-0-0.laz"))
    );
    let bare = Location::parse("https://h").unwrap();
    assert_eq!(
        bare.resolve("ept-data/1-0-0-0.laz"),
        Location::Http(url("https://h/ept-data/1-0-0-0.laz"))
    );
    let local = Location::parse("data/ept/ept.json").unwrap();
    let expected: PathBuf = ["data", "ept", "ept-data", "0-0-0-0.laz"].iter().collect();
    assert_eq!(
        local.resolve("ept-data/0-0-0-0.laz"),
        Location::Local(expected)
    );
    let alone = Location::parse("ept.json").unwrap();
    let expected: PathBuf = ["ept-hierarchy", "0-0-0-0.json"].iter().collect();
    assert_eq!(
        alone.resolve("ept-hierarchy/0-0-0-0.json"),
        Location::Local(expected)
    );
    assert_eq!(
        Location::parse("s3://b/a/ept.json")
            .unwrap()
            .resolve("ept-data/x.laz"),
        s3("b", "a/ept-data/x.laz")
    );
    assert_eq!(
        Location::parse("s3://b/ept.json")
            .unwrap()
            .resolve("ept-data/x.laz"),
        s3("b", "ept-data/x.laz")
    );
}
