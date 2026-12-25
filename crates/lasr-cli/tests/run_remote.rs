//! `lasr run` of a remote source, from the local test server: a signal while the
//! server does not answer, once and twice, with every status and nothing left on
//! the disk (EN-39, EN-45, CL-1), and what a missing file does.

#![cfg(all(unix, feature = "remote"))]

#[path = "../../lasr-io/tests/test_server/mod.rs"]
mod test_server;

mod running;
#[path = "../../lasr-engine/tests/schema/mod.rs"]
mod schema;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use running::{Running, heeding};
use test_server::{Fault, TestServer};

const LASR: &str = env!("CARGO_BIN_EXE_lasr");
const LAZ: &str = "../../tests/data/synthetic/pdrf6/dataset.laz";

/// A directory of a test, removed when it is dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("lasr-run-remote-{}-{n}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn names(&self) -> Vec<String> {
        let files = std::fs::read_dir(&self.0).unwrap();
        let name = |f: std::io::Result<std::fs::DirEntry>| f.unwrap().file_name();
        let mut names: Vec<String> = files.map(|f| name(f).into_string().unwrap()).collect();
        names.sort_unstable();
        names
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The program, which `command` starts, over `a.laz` of the server.
fn lasr(mut command: Command, server: &TestServer, scratch: &Scratch, options: &[&str]) -> Running {
    let text = format!(
        r#"{{"pipeline": [{{"algoname": "build_catalog", "files": ["{}"]}},
        {{"algoname": "reader"}}, {{"algoname": "summarise"}}]}}"#,
        server.url("/a.laz")
    );
    let pipeline = scratch.0.join("p.json");
    std::fs::write(&pipeline, text).unwrap();
    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .ends_with("_PROXY")
        {
            command.env_remove(&name);
        }
    }
    let child = command
        .arg("run")
        .arg(&pipeline)
        .args(["--no-progress", "--memory=4G"])
        .args(options)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    Running::of(child.unwrap())
}

fn program() -> Command {
    Command::new(LASR)
}

/// Waits until the server was asked for this many things.
fn asked(server: &TestServer, times: usize) {
    let start = Instant::now();
    while server.seen().len() < times {
        assert!(start.elapsed() < Duration::from_secs(60), "not asked for");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// How many requests `lasr plan` makes for the file, before the first of the run.
fn of_plan() -> usize {
    let (server, scratch) = (TestServer::start(), Scratch::new());
    server.put("/a.laz", std::fs::read(Path::new(LAZ)).unwrap());
    let run = lasr(program(), &server, &scratch, &[]).end();
    assert_eq!(run.status.code(), Some(0));
    let all = server.seen().len();
    assert!(all > 1, "{all}");
    // The points of this file are asked for once, after everything else.
    all - 1
}

/// A signal while the points of a chunk are waited for: the run ends within
/// moments, not when the server or a time limit lets go, with the status of the
/// signal, also with `--keep-going`, and leaves no file but the report.
#[test]
fn a_signal_ends_a_run_that_waits_for_a_server() {
    let before = of_plan();
    for (signal, status, option, what) in [
        ("INT", 130, "--keep-partial", "was interrupted"),
        ("TERM", 143, "--keep-going", "was told to terminate"),
        ("HUP", 129, "--allow-missing", "was stopped"),
        (
            "XCPU",
            152,
            "--keep-going",
            "was stopped, since it reached the soft limit",
        ),
    ] {
        let Some(program) = heeding(signal, LASR) else {
            continue;
        };
        let (server, scratch) = (TestServer::start(), Scratch::new());
        server.put("/a.laz", std::fs::read(Path::new(LAZ)).unwrap());
        let mut faults = vec![Fault::Pass; before];
        faults.push(Fault::Stall);
        server.faults("/a.laz", faults);
        let result = scratch.0.join("result.json");
        let report = scratch.0.join("report.json");
        let files = [&result, &report].map(|path| path.to_str().unwrap());
        let options = ["--result", files[0], "--report", files[1], option];
        let child = lasr(program, &server, &scratch, &options);
        asked(&server, before + 1);
        let start = Instant::now();
        child.kill(signal);
        let output = child.end();
        let took = start.elapsed();
        let error = String::from_utf8(output.stderr).unwrap();
        assert_eq!(output.status.code(), Some(status), "{error}");
        // It takes some 50 ms. A request ends by itself after 30 s.
        assert!(took < Duration::from_secs(10), "SIG{signal}: {took:?}");
        eprintln!("SIG{signal}: {took:?}");
        assert_eq!(output.stdout, b"");
        assert_eq!(error.lines().count(), 1, "{error}");
        assert!(error.contains(&format!("error: the run {what}")), "{error}");
        assert_eq!(scratch.names(), ["p.json", "report.json"]);
        let report = std::fs::read_to_string(&report).unwrap();
        let report = serde_json::from_str(&report).unwrap();
        schema::assert_valid("report", &report);
        assert_eq!(report["outcome"], "interrupted");
        assert_eq!(report["signal"], format!("SIG{signal}"));
    }
}

/// A file that is gone once its header was read ends the run with 1.
#[test]
fn a_file_that_goes_away_during_a_run() {
    let before = of_plan();
    let (server, scratch) = (TestServer::start(), Scratch::new());
    server.put("/a.laz", std::fs::read(Path::new(LAZ)).unwrap());
    let mut faults = vec![Fault::Pass; before];
    faults.push(Fault::Status(404));
    server.faults("/a.laz", faults);
    let output = lasr(program(), &server, &scratch, &[]).end();
    let error = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(1), "{error}");
    assert_eq!(output.stdout, b"");
    assert_eq!(error.lines().count(), 1, "{error}");
    assert_eq!(scratch.names(), ["p.json"]);
}
