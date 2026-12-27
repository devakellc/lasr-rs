//! `lasrust info` of remote sources as a user runs it (CL-4 with IO-43 to IO-47),
//! from the local test server over HTTP and as a store of S3: LAS, LAZ and
//! COPC files, a VPC and an EPT dataset print what their golden files of
//! `tests/golden/info` say, but for their locations, at the requests of IO-45;
//! those that cannot be read hide no other (D104, D150, D164), and a
//! server that does not answer is given up (D168); and nothing that IO-4 hides
//! reaches either stream. No test waits for a retry: every
//! failure here is final.

#![cfg(feature = "remote")]

#[path = "../../lasrust-io/tests/test_server/mod.rs"]
mod test_server;

mod running;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use test_server::{Fault, Seen, TestServer};

/// The sources, their files and the requests that `lasrust info` makes of them.
/// Every file is in `tests/data`.
const SOURCES: &[(&str, &[&str])] = &[
    ("synthetic/crs/geotiff_projected.las", &[]),
    ("synthetic/crs/wkt_evlr.las", &[]),
    ("synthetic/pdrf6/dataset.laz", &[]),
    ("synthetic/pdrf6/dataset.copc.laz", &[]),
    (
        "synthetic/edges/tiles.vpc",
        &[
            "synthetic/edges/tiles/west.las",
            "synthetic/edges/tiles/east.las",
        ],
    ),
    (
        "synthetic/pdrf6/ept/ept.json",
        &[
            "synthetic/pdrf6/ept/ept-hierarchy/0-0-0-0.json",
            "synthetic/pdrf6/ept/ept-data/0-0-0-0.laz",
        ],
    ),
];

const LAS: &str = "synthetic/crs/geotiff_projected.las";

fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(repository().join("tests/data").join(name)).unwrap()
}

/// What a run of `lasrust info` gave.
struct Ran {
    status: Option<i32>,
    out: String,
    error: String,
}

/// Runs `lasrust info` in `tests/data` with the S3 access of a user whose store is
/// `server`. Nothing of the environment of the tests, a proxy or an account,
/// is used. The secrets of these tests hold `QZXJ`, in URLs, credentials and
/// what the server answers: neither stream may.
fn info(server: &TestServer, arguments: &[&str], env: &[(&str, &str)]) -> Ran {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lasrust"));
    for (name, _) in std::env::vars_os() {
        let upper = name.to_string_lossy().to_ascii_uppercase();
        if upper.starts_with("AWS_") || upper.ends_with("_PROXY") || upper == "SSL_CERT_FILE" {
            command.env_remove(&name);
        }
    }
    command
        .env("AWS_ACCESS_KEY_ID", "QZXJID")
        .env("AWS_SECRET_ACCESS_KEY", "QZXJKEY")
        .env("AWS_SESSION_TOKEN", "QZXJTOKEN")
        .env("AWS_REGION", "us-east-1")
        .env("AWS_ENDPOINT_URL", server.url(""))
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .env("HOME", "no-home")
        .env("USERPROFILE", "no-home")
        .envs(env.iter().copied())
        .arg("info")
        .args(arguments)
        .current_dir(repository().join("tests/data"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = running::output(&mut command);
    let ran = Ran {
        status: output.status.code(),
        out: String::from_utf8(output.stdout).unwrap(),
        error: String::from_utf8(output.stderr).unwrap(),
    };
    for text in [&ran.out, &ran.error] {
        assert!(!text.to_uppercase().contains("QZXJ"), "{text}");
    }
    ran
}

/// Serves a file of `tests/data` under its name, over HTTP and as an object of
/// `bucket`.
fn serve(server: &TestServer, name: &str) {
    server.put(&format!("/{name}"), fixture(name));
    server.put(&format!("/bucket/{name}"), fixture(name));
}

/// A URL of the server with a password and a signature.
fn signed(server: &TestServer, name: &str) -> String {
    let url = server.url(&format!("/{name}?sig=QZXJ"));
    url.replacen("http://", "http://user:QZXJ@", 1)
}

fn paths(seen: &[Seen]) -> Vec<&str> {
    let mut paths: Vec<&str> = seen.iter().map(Seen::path).collect();
    paths.sort_unstable();
    paths
}

/// A VPC that says all of its files but what `lasrust info` opens them for.
fn vpc(hrefs: &[&str]) -> String {
    let feature = |href: &&str| {
        format!(
            r#"{{"type": "Feature", "stac_version": "1.0.0",
            "assets": {{"data": {{"href": "{href}"}}}}, "properties": {{"pc:count": 50,
            "proj:bbox": [499991.08, 4399990.91, -41.25, 500009.39, 4400009.64, 196.32]}}}}"#
        )
    };
    let features: Vec<String> = hrefs.iter().map(feature).collect();
    format!(
        r#"{{"type": "FeatureCollection", "features": [{}]}}"#,
        features.join(", ")
    )
}

/// Each kind of source gives over HTTP and on S3 what it gives on disk, in
/// JSON and in text, with one request for each file that is read.
#[test]
fn every_kind_of_source_gives_what_it_gives_on_disk() {
    let server = TestServer::start();
    let host = server.url("/");
    for (source, files) in SOURCES {
        serve(&server, source);
        for file in *files {
            serve(&server, file);
        }
        let golden = repository().join(format!("tests/golden/info/{source}.json"));
        let golden = std::fs::read_to_string(golden).unwrap();
        let local = info(&server, &[source], &[]);
        assert_eq!(local.status, Some(0), "{}", local.error);
        // Windows joins the files of a VPC with `\`.
        let local = local.out.replace('\\', "/");
        let s3 = format!("s3://bucket/{source}");
        for (given, root, prefix) in [
            (signed(&server, source), host.as_str(), "/"),
            (s3, "s3://bucket/", "/bucket/"),
        ] {
            let mut expected = vec![format!("{prefix}{source}")];
            expected.extend(files.iter().map(|file| format!("{prefix}{file}")));
            expected.sort_unstable();
            for (json, start, shown) in [
                (true, "\"location\": \"", &golden),
                (false, "\n", &format!("\n{local}")),
            ] {
                let before = server.seen().len();
                let arguments = [given.as_str(), "--json"];
                let ran = info(&server, &arguments[..1 + usize::from(json)], &[]);
                assert_eq!((ran.status, ran.error.as_str()), (Some(0), ""), "{given}");
                let moved = shown.replace(
                    &format!("{start}synthetic/"),
                    &format!("{start}{root}synthetic/"),
                );
                assert_ne!(&moved, shown);
                let out = if json {
                    ran.out
                } else {
                    format!("\n{}", ran.out)
                };
                assert_eq!(out, moved);
                let seen = &server.seen()[before..];
                assert_eq!(paths(seen), expected, "{given}");
                for request in seen {
                    let credentials = request.header("authorization").unwrap();
                    assert_eq!(credentials.starts_with("AWS4-"), prefix == "/bucket/");
                    assert_eq!(request.target.contains("sig=QZXJ"), prefix == "/");
                }
            }
        }
    }
}

/// Files that cannot be read, over HTTP and on S3, beside others and a local
/// one: each is named once on standard error, in the order given, with its
/// location when the message does not hold it, and is in `unreadable`; the
/// others are printed. A bucket and credentials that S3 refuses are no more
/// than that (D150).
#[test]
fn remote_files_that_cannot_be_read_hide_no_other() {
    let server = TestServer::start();
    serve(&server, LAS);
    server.put("/not.las", "QZXJ, not a LAS file");
    let good = signed(&server, LAS);
    let not = signed(&server, "not.las");
    let gone = signed(&server, "gone.las");
    let object = format!("s3://bucket/{LAS}");
    let sources = [
        &good,
        &not,
        &gone,
        "no/such.las",
        "s3://closed/a.las",
        &object,
        "s3://bucket/b.las",
        LAS,
    ];
    let refuse = |code: &str| Fault::Refuse {
        status: 403,
        headers: Vec::new(),
        body: format!(
            "<Error><Code>{code}</Code><Message>QZXJ</Message>\
             <AWSAccessKeyId>QZXJID</AWSAccessKeyId></Error>"
        ),
    };
    let host = server.url("");
    let location = |name: &str| format!("{host}/{name}");
    let expected = [
        (location("not.las"), "what came is no LAS or LAZ file"),
        (location("gone.las"), "404"),
        ("no/such.las".into(), "cannot open"),
        ("s3://closed/a.las".into(), "NoSuchBucket"),
        ("s3://bucket/b.las".into(), "InvalidAccessKeyId"),
    ];
    for json in [false, true] {
        server.faults("/closed/a.las", [refuse("NoSuchBucket")]);
        server.faults("/bucket/b.las", [refuse("InvalidAccessKeyId")]);
        let before = server.seen().len();
        let mut arguments = sources.to_vec();
        arguments.extend(json.then_some("--json"));
        let ran = info(&server, &arguments, &[]);
        assert_eq!(ran.status, Some(1), "{}", ran.error);
        assert_eq!(server.seen().len() - before, 6, "one for each remote file");
        let lines: Vec<&str> = ran.error.lines().collect();
        assert_eq!(lines.len(), expected.len(), "{}", ran.error);
        for (line, (name, part)) in lines.iter().zip(&expected) {
            assert!(line.starts_with("error: "), "{line}");
            assert_eq!(line.matches(name.as_str()).count(), 1, "{name}: {line}");
            assert!(line.contains(part), "{line}");
        }
        if !json {
            for name in [&location(LAS), &object, LAS] {
                let shown = format!("\n{}", ran.out);
                assert!(shown.contains(&format!("\n{name}\n")), "{}", ran.out);
            }
            let total = "  sources      3\n  unreadable   5\n  points       150\n";
            assert!(ran.out.contains(total), "{}", ran.out);
            continue;
        }
        let (read, unreadable) = ran.out.split_once("\n  \"unreadable\": [\n").unwrap();
        assert_eq!(read.matches("\"location\": ").count(), 3);
        let named: Vec<&str> = unreadable
            .lines()
            .filter_map(|line| line.trim().strip_prefix("\"location\": "))
            .collect();
        let expected = expected.each_ref().map(|(name, _)| format!("\"{name}\""));
        assert_eq!(named, expected);
    }
}

/// The files of a VPC, on S3 and over HTTP, that cannot be read: the VPC says
/// all that a run needs to be planned, and what it says of them is not
/// counted. A VPC that cannot be read is no source, and ends the command.
#[test]
fn files_of_a_remote_vpc_that_cannot_be_read() {
    let server = TestServer::start();
    let listed = vpc(&["a.las", "gone.las", "b.las"]);
    for prefix in ["", "/bucket"] {
        server.put(&format!("{prefix}/v/a.vpc"), listed.clone());
        for name in ["a.las", "b.las"] {
            server.put(&format!("{prefix}/v/{name}"), fixture(LAS));
        }
    }
    let over_http = (signed(&server, "v/a.vpc"), server.url("/v/gone.las"));
    let on_s3 = (
        "s3://bucket/v/a.vpc".into(),
        "s3://bucket/v/gone.las".into(),
    );
    for (given, gone) in [over_http, on_s3] {
        let before = server.seen().len();
        let ran = info(&server, &[&given, "--json"], &[]);
        assert_eq!(ran.status, Some(1));
        assert_eq!(server.seen().len() - before, 1 + 3);
        assert_eq!(ran.error.lines().count(), 1, "{}", ran.error);
        assert!(ran.error.contains(&gone), "{}", ran.error);
        let location = format!("\"location\": \"{gone}\"");
        assert_eq!(ran.out.matches(&location).count(), 1, "{}", ran.out);
        assert!(ran.out.contains("\"point_count\": 100,"), "{}", ran.out);
        assert!(ran.out.contains("\"sources\": 2\n"), "{}", ran.out);
    }
    for given in [signed(&server, "gone.vpc"), "s3://bucket/gone.vpc".into()] {
        let ran = info(&server, &[&given, "--json"], &[]);
        assert_eq!((ran.status, ran.out.as_str()), (Some(1), ""));
        assert!(ran.error.contains("gone.vpc"), "{}", ran.error);
    }
}

/// A dataset of which a page or a tile cannot be read is named by its
/// `ept.json`, before the message, which names the file.
#[test]
fn a_remote_dataset_that_cannot_be_read() {
    let server = TestServer::start();
    let (source, _) = SOURCES[5];
    serve(&server, source);
    let url = server.url(&format!("/{source}"));
    for (given, name) in [
        (signed(&server, source), url),
        (
            format!("s3://bucket/{source}"),
            format!("s3://bucket/{source}"),
        ),
    ] {
        let ran = info(&server, &[&given, "--json"], &[]);
        assert_eq!(ran.status, Some(1));
        assert_eq!(ran.error.lines().count(), 1, "{}", ran.error);
        let start = format!("error: {name}: the request for ");
        assert!(ran.error.starts_with(&start), "{}", ran.error);
        assert!(ran.error.contains("ept-hierarchy/0-0-0-0.json"));
        let location = format!("\"location\": \"{name}\"");
        assert_eq!(ran.out.matches(&location).count(), 1, "{}", ran.out);
        assert!(ran.out.contains("\"sources\": [],"), "{}", ran.out);
    }
}

/// A server that is not trusted, whose failures no retry waits for, is asked for
/// three files; the others are named in their places, saying that they were not
/// asked for (D168), and those of this machine and of another server are
/// printed.
#[test]
fn a_server_that_does_not_answer_is_given_up() {
    let silent = TestServer::start_tls();
    let server = TestServer::start();
    serve(&server, LAS);
    let url = |i: usize| {
        let url = silent.url(&format!("/{i}.las?sig=QZXJ"));
        url.replacen("https://", "https://user:QZXJ@", 1)
    };
    let urls: Vec<String> = (0..5).map(url).collect();
    let good = signed(&server, LAS);
    let mut sources: Vec<&str> = urls.iter().map(String::as_str).collect();
    sources.insert(4, LAS);
    sources.extend([good.as_str(), "--json"]);
    let ran = info(&server, &sources, &[]);
    assert_eq!(ran.status, Some(1));
    assert_eq!(silent.connections(), 3);
    let root = silent.url("");
    let lines: Vec<&str> = ran.error.lines().collect();
    assert_eq!(lines.len(), 5, "{}", ran.error);
    for (i, line) in lines.iter().enumerate() {
        if i < 3 {
            assert!(
                line.contains(&format!("{root}/{i}.las failed: TLS: ")),
                "{line}"
            );
            continue;
        }
        let expected = format!(
            "error: {root}/{i}.las was not asked for: {root} did not answer for 3 other files \
             in a row"
        );
        assert_eq!(*line, expected);
    }
    assert!(ran.out.contains("\"point_count\": 100,"), "{}", ran.out);
    assert_eq!(ran.out.matches("was not asked for").count(), 2);
}

/// S3 access that cannot be set up is of no file, so that its message names
/// none: each source is named before it, and a local one is printed.
#[test]
fn s3_access_that_is_not_set_up() {
    let server = TestServer::start();
    let sources = ["s3://bucket/a.las", LAS, "s3://bucket/b.las"];
    let unsupported = [
        ("AWS_ACCESS_KEY_ID", ""),
        ("AWS_SECRET_ACCESS_KEY", ""),
        ("AWS_WEB_IDENTITY_TOKEN_FILE", "QZXJFILE"),
        ("AWS_ROLE_ARN", "QZXJROLE"),
    ];
    let ran = info(&server, &sources, &unsupported);
    assert_eq!(ran.status, Some(1), "{}", ran.error);
    let lines: Vec<&str> = ran.error.lines().collect();
    assert_eq!(lines.len(), 2, "{}", ran.error);
    for (line, name) in lines.iter().zip(["a.las", "b.las"]) {
        let start = format!("error: s3://bucket/{name}: ");
        assert!(line.starts_with(&start), "{line}");
    }
    assert!(ran.out.starts_with(&format!("{LAS}\n")), "{}", ran.out);
    assert!(server.seen().is_empty());
}

/// D415: a profile of single sign-on or of a role, in the files of a home, is told with
/// the command that gives its keys, and nothing is asked of anybody.
#[test]
fn a_profile_that_is_not_supported_says_how_to_get_keys() {
    let server = TestServer::start();
    let home = std::env::temp_dir().join(format!("lasrust-cli-home-{}", std::process::id()));
    std::fs::create_dir_all(home.join(".aws")).unwrap();
    let env = [
        ("AWS_ACCESS_KEY_ID", ""),
        ("AWS_SECRET_ACCESS_KEY", ""),
        ("AWS_SESSION_TOKEN", ""),
        ("HOME", home.to_str().unwrap()),
        ("USERPROFILE", home.to_str().unwrap()),
    ];
    let mut told = Vec::new();
    for profile in [
        "sso_session = QZXJ",
        "role_arn = QZXJ\nsource_profile = QZXJ",
    ] {
        let text = format!("[default]\n{profile}\n");
        std::fs::write(home.join(".aws/config"), text).unwrap();
        told.push(info(&server, &["s3://bucket/a.las"], &env));
    }
    std::fs::remove_dir_all(&home).unwrap();
    for (ran, setting) in told.iter().zip(["sso_*", "role_arn"]) {
        assert_eq!(ran.status, Some(1), "{}", ran.error);
        for part in [setting, "aws configure export-credentials --profile NAME"] {
            assert!(ran.error.contains(part), "{}", ran.error);
        }
    }
    assert!(server.seen().is_empty());
}

/// What S3 access passed over is of no source, and is told once (D51).
#[test]
fn a_warning_of_s3_access_is_told_once() {
    let server = TestServer::start();
    serve(&server, LAS);
    let config = std::env::temp_dir().join(format!("lasrust-cli-config-{}", std::process::id()));
    let profile = "[default]\nsso_session = QZXJ\naws_access_key_id = QZXJID\n\
                   aws_secret_access_key = QZXJKEY\n";
    std::fs::write(&config, profile).unwrap();
    let object = format!("s3://bucket/{LAS}");
    let env = [
        ("AWS_ACCESS_KEY_ID", ""),
        ("AWS_SECRET_ACCESS_KEY", ""),
        ("AWS_SESSION_TOKEN", ""),
        ("AWS_CONFIG_FILE", config.to_str().unwrap()),
    ];
    let ran = info(&server, &[&object], &env);
    std::fs::remove_file(&config).unwrap();
    assert_eq!(ran.status, Some(0), "{}", ran.error);
    assert_eq!(ran.error.lines().count(), 1, "{}", ran.error);
    assert!(ran.error.starts_with("warning: ") && ran.error.contains("sso_"));
}
