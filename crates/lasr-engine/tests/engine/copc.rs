//! `write_las` to a `.copc.laz` file (IO-54, IO-63 to IO-69): each file is checked
//! from its bytes against the assertions of the plan (`copc_check`).

use std::sync::atomic::{AtomicU64, Ordering};

use lasr_engine::engine::{Ended, Engine};
use lasr_engine::output::OutputFiles;
use lasr_engine::platform::Signal;
use lasr_engine::result::StageResult;
use lasr_engine::runner::Error;
use serde_json::{Value, json};

use super::copc_check::{Report, check};
use super::made::{Dir, Input, data, no_files, pool, run, tiles};

/// Few points in an octant, so that small files have deep trees.
fn deep(output: &str) -> Value {
    json!({
        "algoname": "write_las", "output": output,
        "max_points_per_chunk": 100, "max_extra_depth": 2,
    })
}

struct Case {
    files: Vec<String>,
    catalog: Value,
    stages: Value,
    threads: usize,
    budget: u64,
}

impl Case {
    fn new(files: Vec<String>, stages: Value) -> Self {
        Self {
            files,
            catalog: json!({}),
            stages,
            threads: 3,
            budget: 1 << 30,
        }
    }

    fn run(&self) -> Ended {
        let input = Input::new(&self.files, &self.catalog, &self.stages);
        let plan = input.plan();
        let engine = Engine::new(&plan).unwrap();
        let budget = self.budget;
        run(engine, &pool(self.threads), &no_files(), |s| {
            s.budget = budget
        })
    }

    /// The files that a run writes, in their order.
    fn files(&self) -> Vec<Vec<u8>> {
        let ended = self.run();
        assert!(ended.error.is_none(), "{:?}", ended.error);
        let names = ended.results.iter().flat_map(|result| match result {
            StageResult::WriteLas(names) => names.clone(),
            _ => Vec::new(),
        });
        names.map(|name| std::fs::read(name).unwrap()).collect()
    }
}

fn dataset() -> Vec<String> {
    vec![data("synthetic/pdrf6/dataset.las")]
}

/// The point records of an uncompressed file.
fn records(file: &[u8]) -> Vec<Vec<u8>> {
    let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;
    let length = usize::from(u16::from_le_bytes([file[105], file[106]]));
    let points = u64::from_le_bytes(file[247..255].try_into().unwrap()) as usize;
    let all = &file[u32_at(96)..][..points * length];
    let mut records: Vec<Vec<u8>> = all.chunks(length).map(<[u8]>::to_vec).collect();
    records.sort();
    records
}

fn points(report: &Report) -> Vec<Vec<u8>> {
    let nodes = report.records.values();
    let all = nodes.flat_map(|node| node.chunks(report.record_length));
    let mut all: Vec<Vec<u8>> = all.map(<[u8]>::to_vec).collect();
    all.sort();
    all
}

/// Every point is there as a LAS file of the same points has it, whatever stages
/// did to them.
#[test]
fn a_file_holds_every_point() {
    for stages in [
        json!([]),
        json!([{"algoname": "edit_attribute", "attribute": "UserData", "value": 7}]),
        json!([{"algoname": "filter", "filter": ["ReturnNumber > 1"]}]),
        json!([{"algoname": "remove_attributes", "name": "gpstime"}]),
    ] {
        let dir = Dir::new();
        let mut all = stages.as_array().unwrap().clone();
        all.push(deep(&dir.text("a.copc.laz")));
        all.push(json!({"algoname": "write_las", "output": dir.text("a.las"), "pdrf": 6}));
        let case = Case::new(dataset(), json!(all));
        let [copc, las] = case.files().try_into().unwrap();
        let report = check(&copc).holds();
        let least = if stages[0]["algoname"] == "filter" {
            1
        } else {
            10
        };
        assert!(report.records.len() >= least, "{stages}: {report:?}");
        assert_eq!(points(&report), records(&las), "{stages}");
        assert_eq!(dir.names(), ["a.copc.laz", "a.las"]);
    }
}

/// The same bytes for any threads, chunks, budget and order of the points.
#[test]
fn one_file_for_the_same_points() {
    let bytes = |change: &dyn Fn(&mut Case)| {
        let dir = Dir::new();
        let mut case = Case::new(dataset(), json!([deep(&dir.text("a.copc.laz"))]));
        change(&mut case);
        let [file] = case.files().try_into().unwrap();
        file
    };
    let one = bytes(&|case| case.threads = 1);
    check(&one).holds();
    assert!(one == bytes(&|case| case.threads = 4));
    assert!(one == bytes(&|case| case.budget = 0));
    assert!(one == bytes(&|case| case.catalog = json!({"chunk": 20, "buffer": 0})));
}

/// The level of detail does not depend on the order of the points (IO-67): the file
/// does not, with the least memory and with enough.
fn orders_give_one_file(name: &str, gps_time: usize) {
    let file = std::fs::read(data(name)).unwrap();
    let u32_at = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;
    let length = usize::from(u16::from_le_bytes([file[105], file[106]]));
    let start = u32_at(96);
    let points = (file.len() - start) / length;
    let of = |i: usize| &file[start + i * length..][..length];
    let time = |i: usize| f64::from_le_bytes(of(i)[gps_time..][..8].try_into().unwrap());
    let order = |by: &dyn Fn(usize, usize) -> std::cmp::Ordering| {
        let mut order: Vec<usize> = (0..points).collect();
        order.sort_by(|&a, &b| by(a, b));
        order
    };
    let mixed = |i: usize| {
        (i as u64 + 1)
            .wrapping_mul(0x9e37_79b9_7f4a_7c15)
            .rotate_left(29)
    };
    let orders = [
        order(&|a, b| a.cmp(&b)),
        order(&|a, b| time(a).total_cmp(&time(b))),
        order(&|a, b| mixed(a).cmp(&mixed(b))),
    ];
    let mut files = Vec::new();
    for order in &orders {
        let dir = Dir::new();
        let mut bytes = file[..start].to_vec();
        order.iter().for_each(|&i| bytes.extend_from_slice(of(i)));
        std::fs::write(dir.text("in.las"), bytes).unwrap();
        for budget in [0, 1 << 32] {
            let stage = json!([deep(&dir.text("a.copc.laz"))]);
            let mut case = Case::new(vec![dir.text("in.las")], stage);
            case.budget = budget;
            files.extend(case.files());
        }
    }
    let report = check(&files[0]).holds();
    let found: usize = report
        .records
        .values()
        .map(|node| node.len() / report.record_length)
        .sum();
    assert_eq!(found, points);
    assert!(files.iter().all(|file| *file == files[0]));
}

#[test]
fn the_order_of_the_points_does_not_count() {
    orders_give_one_file("synthetic/pdrf6/dataset.las", 22);
}

#[test]
fn chunks_write_files_of_their_own() {
    let dir = Dir::new();
    let mut case = Case::new(tiles(), json!([deep(&dir.text("o_*.copc.laz"))]));
    case.catalog = json!({"buffer": 5});
    let files = case.files();
    assert_eq!(dir.names(), ["o_east.copc.laz", "o_west.copc.laz"]);
    let of_files: Vec<_> = files
        .iter()
        .flat_map(|f| points(&check(f).holds()))
        .collect();

    let dir = Dir::new();
    let mut case = Case::new(tiles(), json!([deep(&dir.text("all.copc.laz"))]));
    case.catalog = json!({"buffer": 5});
    let [merged] = case.files().try_into().unwrap();
    // No point of a buffer is in either.
    assert_eq!(points(&check(&merged).holds()).len(), of_files.len());
}

/// A file of the run without a point is a root without points (IO-69); a chunk
/// without a point has no file (V35).
#[test]
fn nothing_to_write() {
    let dir = Dir::new();
    let none = json!({"algoname": "filter", "filter": ["Z > -1e9"]});
    let stages = json!([
        none,
        deep(&dir.text("all.copc.laz")),
        deep(&dir.text("*.copc.laz")),
    ]);
    let [file] = Case::new(tiles(), stages).files().try_into().unwrap();
    let report = check(&file).holds();
    assert_eq!((report.nodes.len(), report.records.len()), (1, 0));
    assert_eq!(dir.names(), ["all.copc.laz"]);
}

/// The formats without the fields of 6 to 8 become the one of those that has
/// theirs.
#[test]
fn formats_are_promoted() {
    for (pdrf, format) in [(json!(0), 6), (json!(1), 6), (json!(3), 7), (json!(8), 8)] {
        let dir = Dir::new();
        let mut stage = deep(&dir.text("a.copc.laz"));
        stage["pdrf"] = pdrf;
        let files = vec![data("synthetic/formats/las1.2_pdrf3.las")];
        let [file] = Case::new(files, json!([stage])).files().try_into().unwrap();
        check(&file).holds();
        assert_eq!(file[104] & 0x7f, format);
    }
}

/// The spacing of the info record is the side of the cube over `density`, as lasR
/// states it.
#[test]
fn the_spacing_follows_the_density() {
    for (density, expected) in [(None, 128.0), (Some(64), 64.0), (Some(512), 512.0)] {
        let dir = Dir::new();
        let mut stage = deep(&dir.text("a.copc.laz"));
        if let Some(density) = density {
            stage["density"] = json!(density);
        }
        let [file] = Case::new(dataset(), json!([stage]))
            .files()
            .try_into()
            .unwrap();
        // Behind the header and the head of the record: the centre, half the side of
        // the cube, the spacing.
        let of = |at: usize| f64::from_le_bytes(file[429 + at..][..8].try_into().unwrap());
        let (half, spacing) = (of(24), of(32));
        assert!(half > 0.0);
        assert_eq!(spacing, 2.0 * half / expected, "{density:?}");
    }
}

/// `bbox` gives the cube, holds every point or fails the run, which then leaves
/// nothing (IO-68).
#[test]
fn the_box_of_the_octree() {
    let dir = Dir::new();
    let mut stage = deep(&dir.text("a.copc.laz"));
    stage["bbox"] = json!([-1e4, -1e4, -1e4, 2e7, 2e7, 1e4]);
    let [file] = Case::new(dataset(), json!([stage.clone()]))
        .files()
        .try_into()
        .unwrap();
    check(&file).holds();
    let half = f64::from_le_bytes(file[375 + 54 + 24..][..8].try_into().unwrap());
    assert!((half - 10_005_000.0).abs() < 1.0, "{half}");

    let dir = Dir::new();
    for output in ["a.copc.laz", "*.copc.laz"] {
        stage["output"] = json!(dir.text(output));
        stage["bbox"] = json!([0, 0, 0, 1, 1, 1]);
        let ended = Case::new(dataset(), json!([stage.clone()])).run();
        let error = ended.error.unwrap().error.to_string();
        assert!(error.contains("does not hold every point"), "{error}");
        assert_eq!(dir.names(), [""; 0]);
    }
}

/// A run that is interrupted leaves neither the file nor what it had beside it, also
/// when it is while the nodes are written, after the last chunk.
#[test]
fn an_interrupted_run_leaves_nothing() {
    let (mut interrupted, mut whole) = (0, 0);
    for after in 0.. {
        let dir = Dir::new();
        let input = Input::new(
            &dataset(),
            &json!({}),
            &json!([deep(&dir.text("a.copc.laz"))]),
        );
        let plan = input.plan();
        let calls = AtomicU64::new(0);
        let ask = || {
            let asked = calls.fetch_add(1, Ordering::Relaxed);
            (asked >= after).then_some(Signal::Interrupt)
        };
        let files = OutputFiles::new(false, None).unwrap();
        let ended = run(Engine::new(&plan).unwrap(), &pool(1), &files, |s| {
            s.interrupted = &ask;
        });
        if let Some(error) = ended.error {
            assert!(matches!(error.error, Error::Interrupted(_)), "{error:?}");
            assert_eq!(dir.names(), [""; 0], "{after}");
            interrupted += 1;
        } else {
            assert_eq!(dir.names(), ["a.copc.laz"], "{after}");
            whole += 1;
            if whole == 3 {
                break;
            }
        }
    }
    assert!(interrupted > 3, "{interrupted}");
}
