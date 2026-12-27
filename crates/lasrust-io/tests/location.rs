//! Locations (IO-2), query strings kept for the requests (IO-3, IO-41) and
//! never printed (IO-4). These tests need no network and run with and without
//! the feature `remote`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use lasrust_io::{Error, Location, Url};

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
        ("tile.las", Location::local("tile.las")),
        ("data/a b.laz", Location::local("data/a b.laz")),
        (
            "/data/tile.copc.laz",
            Location::local("/data/tile.copc.laz"),
        ),
        (
            r"C:\data\tile.las",
            Location::local(PathBuf::from(r"C:\data\tile.las")),
        ),
        ("C:/data/tile.las", Location::local("C:/data/tile.las")),
        (
            r"\\server\share\t.las",
            Location::local(PathBuf::from(r"\\server\share\t.las")),
        ),
        ("/vsistdin", Location::local("/vsistdin")),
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

/// An empty query string is none for who asks whether a URL may be signed.
#[test]
fn an_empty_query_string_counts_as_none() {
    for (text, has) in [
        ("https://h.example/a", false),
        ("https://h.example/a?", false),
        ("https://h.example/a?#b", false),
        ("https://h.example/a#?b", false),
        ("https://h.example/a?b", true),
    ] {
        let Location::Http(url) = Location::parse(text).unwrap() else {
            panic!("{text}")
        };
        assert_eq!(url.has_query(), has, "{text}");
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

/// Locations derived from a base (IO-41): the files of an EPT dataset from
/// its `ept.json`, the hrefs of a virtual point cloud. `Url` equality
/// compares the query string, which is never printed.
#[test]
fn derived_locations_follow_rfc_3986_and_keep_the_query_string() {
    let ept = Location::parse("https://h/data/ept/ept.json?sig=1").unwrap();
    let http = |text: &str| Location::Http(url(text));
    let cases = [
        (
            "ept-hierarchy/0-0-0-0.json",
            http("https://h/data/ept/ept-hierarchy/0-0-0-0.json?sig=1"),
        ),
        (
            "ept-data/0-0-0-0.laz",
            http("https://h/data/ept/ept-data/0-0-0-0.laz?sig=1"),
        ),
        ("./x.copc.laz", http("https://h/data/ept/x.copc.laz?sig=1")),
        ("../c.json", http("https://h/data/c.json?sig=1")),
        ("../../../../c.json", http("https://h/c.json?sig=1")),
        ("a/./b/../c.json", http("https://h/data/ept/a/c.json?sig=1")),
        ("/c.json", http("https://h/c.json?sig=1")),
        // A reference with its own query string keeps it, never doubled.
        ("name.json?v=2", http("https://h/data/ept/name.json?v=2")),
        ("?v=2", http("https://h/data/ept/ept.json?v=2")),
        // A full URL, or one of another host, is itself: the query string
        // of this host is never sent to another.
        ("https://other/x.laz", http("https://other/x.laz")),
        ("//other/x.laz", http("https://other/x.laz")),
        ("/vsicurl/http://other/x.laz", http("http://other/x.laz")),
        ("s3://bkt/k.laz", s3("bkt", "k.laz")),
        ("", ept.clone()),
        ("#fragment", ept.clone()),
    ];
    for (reference, expected) in cases {
        assert_eq!(ept.resolve(reference).unwrap(), expected, "{reference}");
    }
    assert_ne!(
        ept.resolve("ept-data/0-0-0-0.laz").unwrap(),
        http("https://h/data/ept/ept-data/0-0-0-0.laz")
    );
    let bare = Location::parse("https://h").unwrap();
    assert_eq!(
        bare.resolve("ept-data/1-0-0-0.laz").unwrap(),
        http("https://h/ept-data/1-0-0-0.laz")
    );

    let path = |parts: &[&str]| -> Location { Location::local(PathBuf::from_iter(parts)) };
    let vpc = Location::parse("data/vpc/catalog.vpc").unwrap();
    for (reference, expected) in [
        ("./x.copc.laz", path(&["data", "vpc", "x.copc.laz"])),
        ("tiles/y.laz", path(&["data", "vpc", "tiles", "y.laz"])),
        // The parent of a directory is the file system's to tell: "vpc" may
        // be a link.
        ("../y.laz", path(&["data", "vpc", "..", "y.laz"])),
        ("../../y.laz", path(&["data", "vpc", "..", "..", "y.laz"])),
        (
            "a/../b/./c.laz",
            path(&["data", "vpc", "a", "..", "b", "c.laz"]),
        ),
    ] {
        assert_eq!(vpc.resolve(reference).unwrap(), expected, "{reference}");
    }
    let absolute = if cfg!(windows) {
        r"C:\abs\z.laz"
    } else {
        "/abs/z.laz"
    };
    assert_eq!(vpc.resolve(absolute).unwrap(), Location::local(absolute));
    assert_eq!(
        vpc.resolve("https://h/x.laz").unwrap(),
        http("https://h/x.laz")
    );
    let alone = Location::parse("ept.json").unwrap();
    assert_eq!(
        alone.resolve("ept-hierarchy/0-0-0-0.json").unwrap(),
        path(&["ept-hierarchy", "0-0-0-0.json"])
    );

    let bucket = Location::parse("s3://bkt/a/ept.json").unwrap();
    for (reference, expected) in [
        ("ept-data/x.laz", s3("bkt", "a/ept-data/x.laz")),
        ("./x.laz", s3("bkt", "a/x.laz")),
        ("../x.laz", s3("bkt", "x.laz")),
        ("/root/k.laz", s3("bkt", "root/k.laz")),
    ] {
        assert_eq!(bucket.resolve(reference).unwrap(), expected, "{reference}");
    }
    assert_eq!(
        Location::parse("s3://bkt/ept.json")
            .unwrap()
            .resolve("ept-data/x.laz")
            .unwrap(),
        s3("bkt", "ept-data/x.laz")
    );
}

/// A location that cannot be parsed prints no character of its user
/// information or query string, whatever they hold (F3 of the review).
#[test]
fn an_invalid_url_prints_no_password_and_no_query() {
    for text in [
        "https://user:wJalrXUtnFEMI/K7MDENG@h.example/x",
        "https://user:wJalrXUtnFEMI#K7MDENG@h.example:port/x",
        "https://user:wJalrXUtnFEMI?K7MDENG@h.example:port/x",
        "https://user:wJalrXUtnFEMI@/x",
        "/vsicurl/https://user:wJalrXUtnFEMI/K7MDENG@h.example/x",
        "/vsicurl/ftp://user:wJalrXUtnFEMI@h.example/x",
        "https://h.example:port/x?X-Amz-Signature=wJalrXUtnFEMI@K7MDENG",
        "https://h.example:port/x#wJalrXUtnFEMI@K7MDENG",
    ] {
        let error = Location::parse(text).unwrap_err();
        for shown in [error.to_string(), format!("{error:?}")] {
            for secret in ["wJalrXUtnFEMI", "K7MDENG", "user"] {
                assert!(!shown.contains(secret), "{secret} in {shown}");
            }
        }
    }
}

/// A URL with a typo is neither taken for a local path nor printed whole
/// (F4 of the review).
#[test]
fn urls_with_typos_are_errors_that_hide_the_rest() {
    for text in [" https://h/x.laz?sig=1", "\thttps://h/x.laz\n"] {
        assert!(
            matches!(Location::parse(text), Ok(Location::Http(_))),
            "{text:?}"
        );
    }
    for (text, shown) in [
        ("https:/h.example/x?X-Amz-Signature=secret", "'https:...'"),
        ("http:h.example/x?sig=secret", "'http:...'"),
        ("HTTPS:\\\\h.example\\x", "'HTTPS:...'"),
        ("s3:bucket/key?secret", "'s3:...'"),
        (
            "/vsicurl/https:/h.example/x?sig=secret",
            "'/vsicurl/https:...'",
        ),
    ] {
        let error = Location::parse(text).unwrap_err();
        assert!(
            matches!(error, Error::InvalidLocation { .. }),
            "{text}: {error:?}"
        );
        let message = error.to_string();
        assert!(message.contains(shown), "{message}");
        assert!(
            !message.contains("h.example") && !message.contains("secret"),
            "{message}"
        );
    }
}

/// A URL in which an `@` follows the host is refused, since what a message
/// would show of it, its host and path, could be part of a password that
/// holds `/`, `?` or `#`; `%40` writes an `@` there (C of the second review).
#[test]
fn an_at_sign_after_the_host_makes_an_invalid_location() {
    for text in [
        "https://user:1234/abcd@h.example/x",
        "https://user:1234?SECRET@h.example/x",
        "https://user:1234#SECRET@h.example/x",
        "https://user:/abcd@h.example/x",
        "https://h.example/x?email=a@b.example",
        "/vsicurl/https://user:1234/abcd@h.example/x",
    ] {
        let error = Location::parse(text).unwrap_err();
        assert!(
            matches!(error, Error::InvalidLocation { .. }),
            "{text}: {error:?}"
        );
        let message = error.to_string();
        assert!(message.contains("%40"), "{message}");
        for secret in ["1234", "abcd", "SECRET", "user", "email"] {
            assert!(!message.contains(secret), "{secret} in {message}");
        }
    }
    // An @ of the user information, before the host, is what it should be.
    let url = Url::parse("https://user:p%40ss@h.example/x%40y").unwrap();
    assert_eq!(url.to_string(), "https://h.example/x%40y");
}

/// Text before a scheme, or a known scheme whose `:` or `//` is missing,
/// makes an invalid location whose message holds no query string, instead
/// of a local path printed whole (D of the second review).
#[test]
fn text_around_a_url_makes_an_invalid_location() {
    for text in [
        "\"https://h.example/x.laz?X-Amz-Signature=SECRET\"",
        "<https://h.example/x.laz?X-Amz-Signature=SECRET>",
        "\u{feff}https://h.example/x.laz?X-Amz-Signature=SECRET",
        "\u{200b}https://h.example/x.laz?X-Amz-Signature=SECRET",
        "https//h.example/x.laz?X-Amz-Signature=SECRET",
        "s3//bucket/key?SECRET",
        "data/https://h.example/x?SECRET",
    ] {
        let error = Location::parse(text).unwrap_err();
        assert!(
            matches!(error, Error::InvalidLocation { .. }),
            "{text:?}: {error:?}"
        );
        let message = error.to_string();
        assert!(!message.contains("SECRET"), "{message}");
    }
    let error = Location::parse("https//h.example/x?sig=SECRET").unwrap_err();
    assert!(error.to_string().contains("'https//...'"), "{error}");
    // `Url::parse` prints a scheme only when it has the characters of one.
    let error = Url::parse("https//h/x?sig=SECRET&next=https://o").unwrap_err();
    assert!(matches!(error, Error::InvalidLocation { .. }), "{error:?}");
    assert!(!error.to_string().contains("SECRET"), "{error}");
    assert!(matches!(
        Url::parse("ftp://h/x"),
        Err(Error::UnsupportedScheme { scheme }) if scheme == "ftp"
    ));
}

/// An S3 bucket follows S3's rules for names, which leave no room for user
/// information, and an S3 location takes no query string or fragment: a
/// signed URL is an `https` URL (IO-2, IO-4).
#[test]
fn s3_locations_name_a_bucket_and_take_no_query() {
    for (text, bucket) in [
        ("s3://abc/k", "abc"),
        ("s3://my-bucket.2026/k", "my-bucket.2026"),
        ("/vsis3/a1b/k", "a1b"),
    ] {
        assert_eq!(Location::parse(text).unwrap(), s3(bucket, "k"), "{text}");
    }
    let long = format!("s3://{}/k", "a".repeat(63));
    assert!(Location::parse(&long).is_ok());
    for text in [
        "s3://ab/k",
        &format!("s3://{}/k", "a".repeat(64)),
        "s3://Bucket/k",
        "s3://-bucket/k",
        "s3://bucket-/k",
        "s3://user:SECRET@bucket/k",
        "s3://bu_cket/k",
        "/vsis3/https:us er:SECRET@h.example:/ept.json",
    ] {
        let error = Location::parse(text).unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("3 to 63 lower-case letters"),
            "{text}: {message}"
        );
        assert!(!message.contains("SECRET"), "{message}");
    }
    for text in [
        "s3://127.0.0.1/?X-Amz-Signature=SECRET",
        "s3://bucket/key?X-Amz-Signature=SECRET",
        "s3://bucket/key#SECRET",
        // Also a name that a VPC may list (D156).
        "s3://bucket/a#1.las",
        "/vsis3/bucket/a#1.las",
        "/vsis3/https:us er:SECRET@h.example:/ept.json?sig=SECRET",
    ] {
        let error = Location::parse(text).unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("signed URL is an https URL"),
            "{text}: {message}"
        );
        assert!(!message.contains("SECRET"), "{message}");
    }
    let base = Location::parse("s3://bucket/a/ept.json").unwrap();
    assert!(base.resolve("x.laz?SECRET").is_err());
}

/// What a location prints, valid or not, never holds a secret: every
/// combination of these parts is parsed, and neither its `Display` nor the
/// message of its error holds `SECRET`, which the parts put only where it is
/// user information, a query string or a fragment. A text without `://` may
/// be a local path, and the key of an S3 location may hold `:` and `@`:
/// both are printed as given. So is the path of a valid URL, which may hold
/// `%40`: what follows a host and a port that is a number is a name (D107).
#[test]
fn no_combination_prints_a_secret() {
    let prefixes = [
        "",
        " ",
        "\"",
        "<",
        "\u{feff}",
        "/vsicurl/",
        "/vsis3/",
        "/vsizip/",
        "\u{feff}/vsicurl/",
        "\"/vsicurl/",
        "/vsicurl/\"",
        "'",
        "x: ",
        "url=",
        "data/",
    ];
    let schemes = [
        "https://", "http://", "HTTPS://", "s3://", "https:/", "https//", "https:", "gs://", "",
    ];
    let users = [
        "",
        "user:SECRET@",
        "user:SE/CRET@",
        "user:12/SECRET@",
        "user:/SECRET@",
        "user:12?SECRET@",
        "user:12#SECRET@",
        "us er:SECRET@",
        "SECRET@",
        "SECRET%40",
        "user:SECRET%40",
        "jane@SECRET%40",
        "jane@user:SECRET%40",
        "user:pw/SECRET%40",
    ];
    let hosts = [
        "h.example",
        "127.0.0.1",
        "bucket",
        "h.example:8080",
        "",
        "h.example:",
    ];
    let paths = ["", "/x.laz", "/a/ept.json", "/a@b", "/"];
    let queries = [
        "",
        "?X-Amz-Signature=SECRET",
        "?a=b@SECRET",
        "#SECRET",
        "?next=https://o/SECRET",
        "?SECRET@h.example/x",
    ];
    let mut tried = 0;
    for prefix in prefixes {
        for scheme in schemes {
            for user in users {
                for host in hosts {
                    for path in paths {
                        for query in queries {
                            let text = format!("{prefix}{scheme}{user}{host}{path}{query}");
                            let shown = match Location::parse(&text) {
                                // A local path is printed as given: a ? there
                                // belongs to a file name.
                                Ok(Location::Local(_)) => {
                                    assert!(!text.contains("://"), "{text:?}");
                                    String::new()
                                }
                                // A key is printed as given: S3 keys may
                                // hold : and @. Its bucket may not.
                                Ok(Location::S3 { bucket, .. }) => bucket,
                                Ok(location) => format!("{location} {location:?}"),
                                Err(error) => format!("{error} {error:?}"),
                            };
                            // A host is printed in lower case.
                            let hidden = !shown.to_uppercase().contains("SECRET");
                            assert!(hidden, "{text:?} printed {shown:?}");
                            tried += 1;
                        }
                    }
                }
            }
        }
    }
    assert_eq!(tried, 15 * 9 * 14 * 6 * 5 * 6);
}

/// What is shown stays as it was given, wherever the file is.
#[test]
fn a_relative_path_starts_where_it_is_told() {
    let home: Arc<Path> = Path::new(if cfg!(windows) { r"C:\home" } else { "/home" }).into();
    let there = |location: &Location| match location {
        Location::Local(path) => path.on_disk().into_owned(),
        _ => panic!("{location}"),
    };
    let vpc = Location::parse("in/a.vpc").unwrap();
    assert_eq!(there(&vpc), Path::new("in/a.vpc"));
    let vpc = vpc.starting_in(&home);
    assert_eq!(vpc.to_string(), "in/a.vpc");
    assert_eq!(there(&vpc), home.join("in/a.vpc"));
    // What it lists starts there too, and nothing else can move it.
    let tile = vpc.resolve("../b.las").unwrap();
    let tile = tile.starting_in(&Path::new("elsewhere").into());
    assert_eq!(there(&tile), home.join("in").join("..").join("b.las"));
    assert_eq!(
        tile.to_string(),
        Path::new("in").join("..").join("b.las").to_str().unwrap()
    );
    let absolute = Location::local(home.join("c.las"));
    assert_eq!(absolute.clone().starting_in(&home), absolute);
    let url = Location::parse("https://h/a.laz").unwrap();
    assert_eq!(url.clone().starting_in(&home), url);
}
