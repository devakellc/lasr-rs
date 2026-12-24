//! COPC files whose points do not fit in the memory given to them, so that they wait
//! in the scratch file and are sampled in passes (IO-66): the same bytes, and nothing
//! left when the disk is full. What the file holds is tested with the engine
//! (`tests/engine/copc.rs`), whose least memory holds all points of a small file.

use lasr_core::{PointCloud, ValuesMut};
use lasr_engine::write_las::CopcMemory;
use serde_json::{Value, json};

use super::copc_check::check;
use super::engine::{On, on_engine};
use super::made::directory;
use super::random::made;
use super::run::{Dir, How, run};

/// No memory for points that wait, and the least for sampling.
const NONE: CopcMemory = CopcMemory {
    waiting: 0,
    sampling: 0,
};

/// Two files side by side, and their names.
fn two(dir: &Dir) -> [String; 2] {
    [(0, 12_000), (1, 8_000)].map(|(i, points)| {
        let name = dir.text(&format!("{i}.las"));
        std::fs::write(&name, made(points, i, [f64::from(i) * 100.0, 0.0])).unwrap();
        name
    })
}

fn document(files: &[String], output: &str) -> Value {
    json!({"pipeline": [
        {"algoname": "build_catalog", "files": files},
        {"algoname": "reader"},
        {"algoname": "write_las", "output": output, "max_points_per_chunk": 100,
         "max_depth": 5},
    ]})
}

/// Moves the points of a file towards a corner of it, so that the octree is deep there.
fn crowded(mut cloud: PointCloud) -> PointCloud {
    for axis in 0..3 {
        let ValuesMut::I32(stored) = cloud.values_mut(axis) else {
            panic!("an axis is not stored as whole numbers");
        };
        for v in stored {
            let within = i64::from(*v) % 10_000;
            *v += (within.pow(3) / 100_000_000 - within) as i32;
        }
    }
    cloud
}

#[test]
fn the_scratch_file_does_not_show() {
    let dir = Dir::new();
    let files = two(&dir);
    std::fs::create_dir(dir.0.join("out")).unwrap();
    for (output, names) in [
        ("out/all.copc.laz", vec!["all.copc.laz"]),
        ("out/*.copc.laz", vec!["0.copc.laz", "1.copc.laz"]),
    ] {
        let document = document(&files, &dir.text(output));
        let written = |copc: CopcMemory, threads: usize, keep_going: bool| {
            let how = How {
                threads,
                batch: Some(3_000),
                change: &crowded,
                keep_going,
                copc,
                ..How::default()
            };
            let done = run(&document, how).unwrap();
            assert_eq!((done.error, done.failed.len()), (None, 0));
            let read = |name: &&str| dir.read(&format!("out/{name}"));
            names.iter().map(read).collect::<Vec<_>>()
        };
        let whole = written(CopcMemory::default(), 1, false);
        for file in &whole {
            let report = check(file).holds();
            assert!(report.nodes.keys().any(|key| key[0] > 3), "{report:?}");
        }
        for (waiting, sampling, threads, keep_going) in [
            (0, 0, 1, true),
            (0, 0, 4, false),
            (0, 1 << 18, 4, true),
            (1 << 17, 1 << 18, 1, false),
        ] {
            let memory = CopcMemory { waiting, sampling };
            let same = written(memory, threads, keep_going) == whole;
            assert!(same, "{output}, {memory:?}, {threads}");
        }
    }
}

const FULL: &str = "LASR_RS_COPC_FULL_DISK";

/// A disk that is full, which is here a limit of the system on the size of a file, for
/// a process of its own: while the points wait and while the nodes are written.
#[test]
#[cfg(target_os = "linux")]
fn a_full_disk() {
    if let Ok(case) = std::env::var(FULL) {
        let (dir, waits) = case.split_once('|').unwrap();
        let files = [0, 1].map(|i| format!("{dir}/{i}.las"));
        for output in ["all.copc.laz", "*.copc.laz"] {
            let how = How {
                batch: Some(7_000),
                copc: if waits == "disk" {
                    NONE
                } else {
                    CopcMemory::default()
                },
                ..How::default()
            };
            let done = run(&document(&files, &format!("{dir}/out/{output}")), how);
            let error = done.map_or_else(|error| error, |done| done.error.unwrap());
            println!("TOLD {error}");
        }
        return;
    }
    let dir = Dir::new();
    two(&dir);
    std::fs::create_dir(dir.0.join("out")).unwrap();
    for waits in ["disk", "memory"] {
        // In blocks of 512 bytes or of 1,024, by the shell.
        for blocks in [1, 300] {
            // A process that ignores the signal gets an error from the write.
            let script = format!("trap '' XFSZ; ulimit -f {blocks}; exec \"$0\" \"$@\"");
            let child = std::process::Command::new("sh")
                .args(["-c", &script])
                .arg(std::env::current_exe().unwrap())
                .args(["--exact", "copc::a_full_disk", "--nocapture"])
                .env(FULL, format!("{}|{waits}", dir.0.display()))
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&child.stdout);
            assert!(child.status.success(), "{waits}, {blocks}: {text}");
            let told: Vec<&str> = text.split("TOLD ").skip(1).collect();
            assert_eq!(told.len(), 2, "{text}");
            for error in told {
                assert!(
                    error.contains("File too large"),
                    "{waits}, {blocks}: {error}"
                );
            }
            let left = std::fs::read_dir(dir.0.join("out")).unwrap().count();
            assert_eq!(left, 0, "{waits}, {blocks}");
        }
    }
}

/// A file of a whole tile: the assertions of the plan, and every point as a LAS file
/// has it.
#[test]
#[ignore = "needs the data directory LASR_RS_DATA"]
fn large_fixtures_benchmark_a_copc_file_is_whole() {
    let data = std::env::var("LASR_RS_DATA").expect("LASR_RS_DATA");
    let file = format!("{data}/benchmark/USGS_LPC_CA_NorthCoastRanges_B23_503379.laz");
    let out = directory();
    let [copc, las] = ["a.copc.laz", "a.las"].map(|name| out.0.join(name));
    let document = json!({"pipeline": [
        {"algoname": "build_catalog", "files": [file]},
        {"algoname": "reader"},
        {"algoname": "write_las", "output": copc},
        {"algoname": "write_las", "output": las, "version": 4, "pdrf": 6},
    ]});
    let on = On {
        threads: 8,
        budget: 1 << 30,
        ..On::default()
    };
    assert_eq!(on_engine(&document, on).unwrap().ended.message, None);

    // The sum of a hash of each record does not depend on their order.
    let sum = |records: &[u8], length: usize| {
        assert_eq!(records.len() % length, 0);
        let hash = |record: &[u8]| {
            record.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
                (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
            })
        };
        let hashes = records.chunks(length).map(hash);
        (
            records.len() / length,
            hashes.fold(0_u64, u64::wrapping_add),
        )
    };
    let report = check(&std::fs::read(&copc).unwrap()).holds();
    let length = report.record_length;
    let nodes = report.records.values().map(|node| sum(node, length));
    let found = nodes.fold((0, 0_u64), |a, b| (a.0 + b.0, a.1.wrapping_add(b.1)));
    drop(report);

    let las = std::fs::read(&las).unwrap();
    assert_eq!(
        usize::from(u16::from_le_bytes([las[105], las[106]])),
        length
    );
    let start = u32::from_le_bytes(las[96..100].try_into().unwrap()) as usize;
    let expected = sum(&las[start..], length);
    assert!(expected.0 > 40_000_000);
    assert_eq!(found, expected);
}

/// What samples and encodes the nodes of a file of the run comes after the chunks, whose
/// memory is free by then: they keep a good part of the budget.
#[test]
fn chunks_have_memory_beside_a_file_of_the_run() {
    let dir = Dir::new();
    let files = two(&dir);
    let mut document = document(&files, &dir.text("all.copc.laz"));
    // Behind a matrix no header says where the points are: the most memory is counted.
    let matrix = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];
    let stages = document["pipeline"].as_array_mut().unwrap();
    let moved = json!({"algoname": "transform_with", "connect": "m"});
    stages.insert(2, moved);
    stages.insert(
        2,
        json!({"algoname": "load_matrix", "uid": "m", "matrix": matrix}),
    );
    super::run::planned(&document, |_, _, outputs| {
        let stage = outputs.stages().next().unwrap();
        for (threads, gib) in [(1, 1), (8, 2), (32, 4)] {
            let budget = gib << 30;
            let memory = outputs.memory(stage, threads, budget);
            assert!(memory.run < budget / 2, "{threads}, {gib}: {memory:?}");
            assert_eq!(memory.chunk, 0);
        }
        Ok(())
    })
    .unwrap();
}
