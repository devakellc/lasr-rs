//! `lasrust run` of a query on a remote source up to the tops of its trees, from the local
//! test server (the exit of phase 4, section 9 of the plan): `triangulate` of the ground,
//! `transform_with`, `rasterize` with `max` at 1 m and `local_maximum` with `ws` 5 to
//! GeoJSON. The tops are those of the same query on the local file, and what it asks for
//! and holds stays within bounds. How long it takes is printed, and nothing goes by it but
//! the end of a run that hangs.

#![cfg(all(unix, feature = "remote"))]

#[path = "../../lasrust-io/tests/test_server/mod.rs"]
mod test_server;

mod running;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use running::Running;
use serde_json::{Value, json};
use test_server::TestServer;

/// When a run on the recording counts as one that hangs. The longest took four minutes on
/// a busy machine; that is no measure of time.
const LIMIT: Duration = Duration::from_secs(1800);

/// A directory of a test, removed when it is dropped.
struct Scratch {
    dir: PathBuf,
    /// Of its runs, when it is not that of [`Running`].
    limit: Option<Duration>,
}

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("lasrust-tops-remote-{}-{n}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir(&dir).unwrap();
        Self { dir, limit: None }
    }

    fn path(&self, name: &str) -> String {
        self.dir.join(name).to_str().unwrap().to_owned()
    }

    /// Runs stages over files; gives the report of the run.
    fn run(&self, files: &[String], stages: &[Value], options: &[&str]) -> Value {
        let mut all = vec![json!({"algoname": "build_catalog", "files": files})];
        all.extend_from_slice(stages);
        let [pipeline, report] = ["p.json", "report.json"].map(|name| self.path(name));
        std::fs::write(&pipeline, json!({ "pipeline": all }).to_string()).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_lasrust"));
        for (name, _) in std::env::vars_os() {
            let upper = name.to_string_lossy().to_ascii_uppercase();
            if upper.ends_with("_PROXY") {
                command.env_remove(&name);
            }
        }
        let child = command
            .args(["run", &pipeline, "--no-progress", "--report", &report])
            .args(options)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn();
        let mut running = Running::of(child.unwrap());
        if let Some(limit) = self.limit {
            running = running.within(limit);
        }
        let ended = running.end();
        let error = String::from_utf8_lossy(&ended.stderr).into_owned();
        assert!(ended.status.success(), "{error}");
        serde_json::from_slice(&std::fs::read(report).unwrap()).unwrap()
    }

    /// The tops of the trees in a query, as the file of them has them, and the report.
    fn tops(&self, file: &str, query: &Value, options: &[&str]) -> (Vec<Value>, Value) {
        let output = self.path("tops.geojson");
        let stages = [
            query.clone(),
            json!({"algoname": "triangulate", "uid": "ground", "max_edge": 0,
                "use_attribute": "Z", "filter": "Classification == 2"}),
            json!({"algoname": "transform_with", "connect": "ground", "operator": "-"}),
            json!({"algoname": "rasterize", "uid": "canopy", "res": 1, "window": 1,
                "method": ["max"]}),
            json!({"algoname": "local_maximum", "connect": "canopy", "ws": 5,
                "min_height": 2, "output": output}),
        ];
        let report = self.run(&[file.to_owned()], &stages, options);
        let text = std::fs::read(&output).unwrap();
        std::fs::remove_file(output).unwrap();
        let tops: Value = serde_json::from_slice(&text).unwrap();
        (tops["features"].as_array().unwrap().clone(), report)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn circle([x, y]: [f64; 2], radius: f64) -> Value {
    json!({"algoname": "reader", "xcenter": [x], "ycenter": [y], "radius": [radius]})
}

/// What a run asked for.
#[derive(Debug)]
struct Cost {
    requests: u64,
    bytes: u64,
}

/// Checks that nothing was asked for twice, that the report says what the server saw, and
/// that the run held no more than its budget.
fn cost(server: &TestServer, report: &Value) -> Cost {
    let total = &report["io"]["total"];
    let sum = |key: &str| {
        let of = |kind: &str| total[kind][key].as_u64().unwrap();
        of("metadata") + of("points")
    };
    for never in ["retries", "refetched", "stopped", "throttled"] {
        assert_eq!(sum(never), 0, "{never}: {total}");
    }
    let (requests, bytes) = (sum("requests"), sum("bytes"));
    assert_eq!(requests, server.seen().len() as u64);
    assert_eq!(bytes, server.body_bytes());
    let memory = &report["memory"];
    let [peak, budget] = ["peak", "budget"].map(|key| memory[key].as_u64().unwrap());
    assert!(peak <= budget, "{memory}");
    println!(
        "{requests} requests, {bytes} bytes, peak {} of {} MiB, {} chunks, {:.1} s",
        peak >> 20,
        budget >> 20,
        report["plan"]["chunks"],
        report["seconds"].as_f64().unwrap()
    );
    Cost { requests, bytes }
}

/// A circle at one end of a COPC file: the nodes that touch the circle grown by the buffer
/// are asked for, each once, and what lies between them in the file and is small is fetched
/// along with them. So a circle that is a few metres larger takes the same bytes, and one
/// node more beyond the gaps takes more.
#[test]
fn the_tops_of_a_circle_in_a_remote_file() {
    let scratch = Scratch::new();
    let forest = scratch.path("forest.copc.laz");
    let tiles = ["terrain/west", "terrain/east", "heights/topography"].map(|name| {
        let file = Path::new("../../tests/data")
            .join(name)
            .with_extension("laz");
        file.canonicalize().unwrap().to_str().unwrap().to_owned()
    });
    // Nodes of few points, so that a file of half a megabyte has hundreds.
    let stages = [
        json!({"algoname": "reader"}),
        json!({"algoname": "write_las", "output": forest, "max_points_per_chunk": 200,
            "max_extra_depth": -1}),
    ];
    scratch.run(&tiles, &stages, &[]);
    let query = circle([273_415.0, 5_274_440.0], 15.0);
    let options = ["--memory=128M", "--threads=2"];
    let (expected, _) = scratch.tops(&forest, &query, &options);
    assert!(expected.len() >= 5, "{}", expected.len());

    let server = TestServer::start();
    let file = std::fs::read(&forest).unwrap();
    let whole = file.len() as u64;
    server.put("/forest.copc.laz", file);
    let (found, report) = scratch.tops(&server.url("/forest.copc.laz"), &query, &options);
    assert_eq!(found, expected);
    let cost = cost(&server, &report);
    // 272,676 bytes of 594,564 when this was written, of which the nodes have 105,474. One
    // node more made it 279,704. Two of the requests are for the header and the hierarchy.
    assert!(
        cost.requests == 4 && cost.bytes < 275_000,
        "{cost:?} of {whole}"
    );
}

/// The bytes of the 1,592 tiles of the recording, of which QR-4 allows 5 % more.
const WHOLE: u64 = 390_893_192;

/// The tops of a query on the recording of the remote benchmark query (plan 2.3); compared
/// with those from the files themselves, when that is asked for.
fn replay(query: &Value, with_local: bool) -> (Vec<Value>, Cost) {
    let data = std::env::var_os("LASRUST_DATA").expect("LASRUST_DATA");
    let recording = Path::new(&data).join("replay/AZ_BrawleyRillito_TL_2018");
    let (server, mut scratch) = (TestServer::start(), Scratch::new());
    scratch.limit = Some(LIMIT);
    server.serve_dir(&recording);
    let options = ["--memory=8G", "--threads=8"];
    let (found, report) = scratch.tops(&server.url("/ept.json"), query, &options);
    let cost = cost(&server, &report);
    println!("{} tops; {}", found.len(), report["plan"]);
    if with_local {
        // Of a local dataset every page of the hierarchy is read, and most are not in the
        // recording, since they are of other places.
        let local = recording.join("ept.json");
        let options = [&options[..], &["--allow-missing"]].concat();
        let (expected, _) = scratch.tops(local.to_str().unwrap(), query, &options);
        assert_eq!(found, expected);
    }
    (found, cost)
}

#[test]
#[ignore = "needs the recording: tools/data/fetch.py --group replay, LASRUST_DATA"]
fn replay_of_a_circle_up_to_the_tops_of_trees() {
    let (tops, cost) = replay(&circle([-12_415_700.0, 3_761_000.0], 300.0), true);
    assert!(tops.len() > 1000, "{}", tops.len());
    // 249 requests for 16 % of the bytes when this was written.
    assert!(cost.requests <= 260 && cost.bytes < WHOLE / 5, "{cost:?}");
}

/// It prints what `docs/benchmarks.md` records.
#[test]
#[ignore = "needs the recording: tools/data/fetch.py --group replay, LASRUST_DATA"]
fn replay_of_the_remote_benchmark_query_up_to_the_tops_of_trees() {
    let query = json!({"algoname": "reader", "xmin": [-12_416_511.5], "ymin": [3_755_441.5],
        "xmax": [-12_410_150.5], "ymax": [3_761_802.5]});
    let (tops, cost) = replay(&query, false);
    assert!(tops.len() > 100_000, "{}", tops.len());
    // The chunks that it is cut into share the tiles at their edges.
    assert!(cost.requests <= 1592 + 20, "{cost:?}");
    assert!(cost.bytes <= WHOLE + WHOLE / 20, "{cost:?}");
}
