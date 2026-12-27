//! `lasrust plan` of remote sources as a user runs it (EN-14, EN-17), from the local
//! test server over HTTP and as a store of S3: the plan is that of the same files
//! on disk, at the requests that it needs; what a file that cannot be read does
//! (EN-44, IO-17, D101); an interrupt while a server does not answer (EN-45); and
//! nothing that IO-4 hides reaches either stream. No test waits for a retry.

#![cfg(feature = "remote")]

#[path = "../../lasrust-io/tests/test_server/mod.rs"]
mod test_server;

mod running;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

use test_server::{Fault, Seen, TestServer};

/// The sources, each with its other files and the most requests of its plan: one
/// for each file, and one for the offset of the table of a LAZ file, in its last
/// bytes, or for the hierarchy of a COPC file.
const SOURCES: &[(&str, &[&str], usize)] = &[
    ("synthetic/edges/tiles/west.las", &[], 1),
    ("synthetic/pdrf6/dataset.laz", &[], 2),
    ("synthetic/pdrf6/dataset.copc.laz", &[], 2),
    (
        "synthetic/edges/tiles.vpc",
        &[
            "synthetic/edges/tiles/west.las",
            "synthetic/edges/tiles/east.las",
        ],
        3,
    ),
    (
        "synthetic/pdrf6/ept/ept.json",
        &[
            "synthetic/pdrf6/ept/ept-hierarchy/0-0-0-0.json",
            "synthetic/pdrf6/ept/ept-hierarchy/1-1-0-0.json",
            "synthetic/pdrf6/ept/ept-data/0-0-0-0.laz",
        ],
        4,
    ),
];

const WEST: &str = "synthetic/edges/tiles/west.las";
const SUMMARISE: &str = r#", {"algoname": "summarise"}"#;

fn data() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/data")
}

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(data().join(name)).unwrap()
}

/// A file of a pipeline, removed when it is dropped.
struct Pipeline(PathBuf);

impl Pipeline {
    /// Of these sources, with these stages after a reader.
    fn new(sources: &[&str], stages: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("lasrust-plan-remote-{}-{n}.json", std::process::id());
        let path = std::env::temp_dir().join(name);
        let files: Vec<String> = sources.iter().map(|s| format!("\"{s}\"")).collect();
        let text = format!(
            r#"{{"pipeline": [{{"algoname": "build_catalog", "files": [{}]}},
            {{"algoname": "reader"}}{stages}]}}"#,
            files.join(", ")
        );
        std::fs::write(&path, text).unwrap();
        Self(path)
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// `lasrust` with the S3 access of a user whose store is `server`. The secrets of
/// these tests hold `QZXJ`.
fn command(server: &TestServer, name: &str, pipeline: &Pipeline) -> Command {
    let program = Command::new(env!("CARGO_BIN_EXE_lasrust"));
    command_of(program, server, name, pipeline)
}

/// The same with a command that starts the program.
fn command_of(
    mut command: Command,
    server: &TestServer,
    name: &str,
    pipeline: &Pipeline,
) -> Command {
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
        .arg(name)
        .arg(&pipeline.0)
        .args(["--threads=1", "--memory=4G"])
        .current_dir(data())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

/// The exit status, standard output and standard error of a command, in neither
/// of which a secret is.
fn ran(command: &mut Command) -> (Option<i32>, String, String) {
    let output = running::output(command);
    let out = String::from_utf8(output.stdout).unwrap();
    let error = String::from_utf8(output.stderr).unwrap();
    for text in [&out, &error] {
        assert!(!text.to_uppercase().contains("QZXJ"), "{text}");
    }
    (output.status.code(), out, error)
}

fn plan(
    server: &TestServer,
    pipeline: &Pipeline,
    options: &[&str],
) -> (Option<i32>, String, String) {
    ran(command(server, "plan", pipeline)
        .arg("--json")
        .args(options))
}

fn serve(server: &TestServer, name: &str) {
    server.put(&format!("/{name}"), fixture(name));
    server.put(&format!("/bucket/{name}"), fixture(name));
}

fn signed(server: &TestServer, name: &str) -> String {
    let url = server.url(&format!("/{name}?sig=QZXJ"));
    url.replacen("http://", "http://user:QZXJ@", 1)
}

/// Each kind of source gives over HTTP and on S3 the plan that it gives on disk,
/// and asks for nothing twice.
#[test]
fn every_kind_of_source_has_the_plan_that_it_has_on_disk() {
    let server = TestServer::start();
    let host = server.url("/");
    for (source, files, most) in SOURCES {
        serve(&server, source);
        files.iter().for_each(|file| serve(&server, file));
        let (status, local, error) = plan(&server, &Pipeline::new(&[source], SUMMARISE), &[]);
        assert_eq!((status, error.as_str()), (Some(0), ""));
        // Windows joins the files of a VPC with `\`.
        let local = local.replace("\\\\", "/");
        for (given, root) in [
            (signed(&server, source), host.as_str()),
            (format!("s3://bucket/{source}"), "s3://bucket/"),
        ] {
            let before = server.seen().len();
            let pipeline = Pipeline::new(&[&given], SUMMARISE);
            let (status, out, error) = plan(&server, &pipeline, &[]);
            assert_eq!((status, error.as_str()), (Some(0), ""), "{given}");
            let start = "\"location\":\"";
            let moved = local.replace(start, &format!("{start}{root}"));
            let seen = &server.seen()[before..];
            // What differs is what servers were asked for, and the memory that the
            // I/O layer takes from the chunks, a quarter of 4 GiB, for remote sources
            // alone (EN-23).
            let of_chunks = |line: &str| {
                let (_, bytes) = line
                    .strip_prefix("  \"memory\": ")?
                    .split_once("\"chunks\":")?;
                bytes.split(',').next()?.parse::<u64>().ok()
            };
            let memory = moved.lines().find_map(of_chunks).unwrap();
            let less = format!("\"chunks\":{},", memory - (1 << 30));
            let moved = moved.replace(&format!("\"chunks\":{memory},"), &less);
            let (requested, others): (Vec<&str>, Vec<&str>) =
                out.lines().partition(|line| line.contains("\"requested\""));
            let none = r#"  "requested": {"bytes":0,"requests":0},"#;
            let moved: Vec<&str> = moved.lines().filter(|line| *line != none).collect();
            assert_eq!(others, moved, "{given}");
            let requests = format!("\"requests\":{}}}", seen.len());
            assert!(requested[0].contains(&requests), "{given}: {requested:?}");
            assert!(
                !requested[0].contains("\"bytes\":0,"),
                "{given}: {requested:?}"
            );
            let mut asked: Vec<_> = seen.iter().map(|s| (s.path(), s.header("range"))).collect();
            let count = asked.len();
            asked.sort_unstable();
            asked.dedup();
            assert_eq!(asked.len(), count, "{given}: {asked:?}");
            assert!(count <= *most, "{given}: {asked:?}");
        }
    }
}

/// A VPC that says the box and the count of its files.
fn vpc(hrefs: &[&str]) -> String {
    let feature = |(i, href): (usize, &&str)| {
        let x = 1000 + 100 * i;
        format!(
            r#"{{"type": "Feature", "stac_version": "1.0.0",
            "assets": {{"data": {{"href": "{href}"}}}}, "properties": {{"pc:count": 113,
            "proj:bbox": [{x}, 2000, {}, 2100]}}}}"#,
            x + 100
        )
    };
    let features: Vec<String> = hrefs.iter().enumerate().map(feature).collect();
    format!(
        r#"{{"type": "FeatureCollection", "features": [{}]}}"#,
        features.join(", ")
    )
}

/// A file that a VPC lists and that is gone is refused before the run (D101), also
/// when the run would go on after a chunk that fails.
#[test]
fn a_file_of_a_vpc_that_is_gone() {
    let server = TestServer::start();
    server.put("/a.vpc", vpc(&["west.las", "gone.las"]));
    server.put("/west.las", fixture(WEST));
    let pipeline = Pipeline::new(&[&signed(&server, "a.vpc")], SUMMARISE);
    let gone = server.url("/gone.las");
    for options in [&[][..], &["--keep-going"]] {
        let (status, out, error) = plan(&server, &pipeline, options);
        assert_eq!((status, out.as_str()), (Some(2), ""), "{error}");
        assert_eq!(error.lines().count(), 1, "{error}");
        assert!(
            error.starts_with("error: ") && error.contains(&gone),
            "{error}"
        );
    }
}

/// A page of a hierarchy, below its first, that is gone shows while the chunks are listed. It ends
/// the plan without a word on standard output, is the failure of a chunk when the
/// run keeps going (EN-44), and is left out with a warning when it may be missing
/// (IO-17).
#[test]
fn a_page_that_is_gone() {
    let server = TestServer::start();
    let ept = "synthetic/pdrf6/ept/ept.json";
    serve(&server, ept);
    serve(&server, "synthetic/pdrf6/ept/ept-hierarchy/0-0-0-0.json");
    serve(&server, "synthetic/pdrf6/ept/ept-data/0-0-0-0.laz");
    let pipeline = Pipeline::new(&[&signed(&server, ept)], SUMMARISE);
    let page = "ept-hierarchy/1-1-0-0.json";

    let (status, out, error) = plan(&server, &pipeline, &[]);
    assert_eq!((status, out.as_str()), (Some(2), ""), "{error}");
    let last = error.lines().last().unwrap();
    assert!(
        last.starts_with("error: ") && last.contains(page),
        "{error}"
    );

    let (status, out, error) = plan(&server, &pipeline, &["--keep-going"]);
    assert_eq!(status, Some(1), "{error}");
    let last = error.lines().last().unwrap();
    assert!(
        last.starts_with("error: chunk 0, ept: ") && last.contains(page),
        "{error}"
    );
    assert!(
        out.contains(r#""chunks_over_memory":0,"largest_memory""#),
        "{out}"
    );
    assert!(out.contains(r#""error":"the request for "#), "{out}");
    assert!(out.ends_with("}\n"), "{out}");

    let (status, out, error) = plan(&server, &pipeline, &["--allow-missing"]);
    assert_eq!(status, Some(0), "{error}");
    assert!(
        error.lines().all(|line| line.starts_with("warning: ")),
        "{error}"
    );
    assert!(error.contains(page), "{error}");
    assert!(out.contains(r#""error":null"#), "{out}");
}

/// An error that concerns the run ends the plan also with `--keep-going` (EN-44,
/// IO-17): the server refuses a page with 401. What was found before it is told
/// first, S3 access that was passed over among it (D51).
#[test]
fn an_error_of_the_run_ends_a_plan_that_keeps_going() {
    let server = TestServer::start();
    let (source, files, _) = SOURCES[4];
    serve(&server, source);
    files.iter().for_each(|file| serve(&server, file));
    let page = "synthetic/pdrf6/ept/ept-hierarchy/1-1-0-0.json";
    let config = std::env::temp_dir().join(format!("lasrust-plan-config-{}", std::process::id()));
    let profile = "[default]\nsso_session = QZXJ\naws_access_key_id = QZXJID\n\
                   aws_secret_access_key = QZXJKEY\n";
    std::fs::write(&config, profile).unwrap();
    server.faults(&format!("/{page}"), [Fault::Status(401)]);
    server.faults(&format!("/bucket/{page}"), [Fault::Status(401)]);
    for given in [signed(&server, source), format!("s3://bucket/{source}")] {
        let pipeline = Pipeline::new(&[&given], SUMMARISE);
        let mut command = command(&server, "plan", &pipeline);
        for name in [
            "AWS_ACCESS_KEY_ID",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_SESSION_TOKEN",
        ] {
            command.env(name, "");
        }
        command.env("AWS_CONFIG_FILE", &config);
        let (status, out, error) = ran(command.arg("--keep-going"));
        assert_eq!((status, out.as_str()), (Some(2), ""), "{error}");
        let lines: Vec<&str> = error.lines().collect();
        let warnings = usize::from(given.starts_with("s3:"));
        assert_eq!(lines.len(), warnings + 1, "{error}");
        assert!(
            lines[..warnings].iter().all(|line| line.contains("sso_")),
            "{error}"
        );
        assert!(
            lines[warnings].starts_with("error: the request for "),
            "{error}"
        );
    }
    std::fs::remove_file(&config).unwrap();
}

/// Files that no chunk reads are not opened, whatever a VPC lists: a query in
/// one of them asks for the VPC and for that one (EN-14).
#[test]
fn a_query_opens_the_files_that_it_meets() {
    let server = TestServer::start();
    let names: Vec<String> = (0..2000).map(|i| format!("{i}.las")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    server.put("/a.vpc", vpc(&names));
    server.put("/0.las", fixture(WEST));
    let url = server.url("/a.vpc");
    let path = std::env::temp_dir().join(format!("lasrust-plan-query-{}.json", std::process::id()));
    let text = format!(
        r#"{{"pipeline": [{{"algoname": "build_catalog", "files": ["{url}"]}},
        {{"algoname": "reader", "xcenter": [1050], "ycenter": [2050], "radius": [10]}},
        {{"algoname": "summarise"}}]}}"#
    );
    std::fs::write(&path, text).unwrap();
    let (status, out, error) = plan(&server, &Pipeline(path), &[]);
    assert_eq!((status, error.as_str()), (Some(0), ""));
    assert_eq!(out.matches(r#""index":"#).count(), 1, "{out}");
    let seen = server.seen();
    let paths: Vec<&str> = seen.iter().map(Seen::path).collect();
    assert_eq!(paths, ["/a.vpc", "/0.las"]);
}

/// A signal ends a command that waits for a server, with its status and one
/// message, during its plan (EN-45).
#[cfg(unix)]
#[test]
fn a_signal_ends_a_plan_that_waits() {
    use std::time::{Duration, Instant};

    use running::Running;

    for (name, signal, status, what) in [
        ("plan", "INT", 130, "was interrupted"),
        ("run", "TERM", 143, "was told to terminate"),
        ("plan", "HUP", 129, "was stopped"),
        (
            "plan",
            "XCPU",
            152,
            "was stopped, since it reached the soft limit",
        ),
    ] {
        let server = TestServer::start();
        server.put("/a.las", fixture(WEST));
        server.faults("/a.las", [Fault::Stall]);
        let pipeline = Pipeline::new(&[&signed(&server, "a.las")], SUMMARISE);
        // These tests may have been started to ignore a signal.
        let Some(program) = running::heeding(signal, env!("CARGO_BIN_EXE_lasrust")) else {
            continue;
        };
        let mut command = command_of(program, &server, name, &pipeline);
        let child = Running::of(command.spawn().unwrap());
        let start = Instant::now();
        while server.seen().is_empty() {
            assert!(
                start.elapsed() < Duration::from_secs(60),
                "nothing is asked for"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        child.kill(signal);
        let output = child.end();
        assert_eq!(output.status.code(), Some(status), "{signal}");
        assert_eq!(output.stdout, b"");
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(
            error.starts_with(&format!("error: the run {what}")),
            "{error}"
        );
        assert_eq!(error.lines().count(), 1, "{error}");
    }
}
