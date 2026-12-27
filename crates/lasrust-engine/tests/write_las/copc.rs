//! COPC files whose points do not fit in the memory given to them, so that they wait
//! in the scratch file and are sampled in passes (IO-66): the same bytes, and nothing
//! left when the disk is full. What the file holds is tested with the engine
//! (`tests/engine/copc.rs`), whose least memory holds all points of a small file.

use lasrust_core::{PointCloud, ValuesMut};
use lasrust_engine::write_las::CopcMemory;
use serde_json::{Value, json};

use super::copc_check::{Report, check};
use super::engine::{On, on_engine};
use super::made::directory;
use super::random::made;
use super::run::{Dir, How, run};

/// No memory for points that wait, and the least for sampling.
const NONE: CopcMemory = CopcMemory {
    waiting: 0,
    begins: 0,
    sampling: 0,
    all: u64::MAX,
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
            let memory = CopcMemory {
                waiting,
                sampling,
                ..CopcMemory::default()
            };
            let same = written(memory, threads, keep_going) == whole;
            assert!(same, "{output}, {memory:?}, {threads}");
        }
    }
}

/// Little memory for all that comes after the last chunk changes no byte, and the run
/// says when it was too little (IO-66).
#[test]
fn a_file_says_when_its_memory_was_too_little() {
    let dir = Dir::new();
    let document = document(&two(&dir), &dir.text("all.copc.laz"));
    let written = |copc: CopcMemory| {
        let how = How {
            batch: Some(3_000),
            change: &crowded,
            copc,
            ..How::default()
        };
        let done = run(&document, how).unwrap();
        assert_eq!(done.error, None);
        (dir.read("all.copc.laz"), done.warnings)
    };
    let (whole, told) = written(CopcMemory::default());
    // Of its large nodes alone, which are the same when they are sorted in parts.
    let [large] = &told[..] else {
        panic!("{told:?}");
    };
    assert!(large.contains("nodes have more points"), "{large}");
    let little = CopcMemory { all: 0, ..NONE };
    for copc in [
        little,
        CopcMemory {
            all: 1 << 40,
            ..little
        },
    ] {
        let (same, warnings) = written(copc);
        assert!(same == whole);
        assert!(warnings.contains(large), "{warnings:?}");
        let said = warnings
            .iter()
            .filter(|w| w.contains("exceeded the budget"));
        assert_eq!(said.count(), usize::from(copc.all == 0), "{warnings:?}");
    }
}

/// What the process holds beside the file counts, and so does what encodes its nodes on
/// each thread: either alone can leave too little (IO-66). The warning has all of it, also
/// what these alone are over the budget.
#[test]
fn a_file_counts_what_the_process_holds_and_what_encodes() {
    let dir = Dir::new();
    let document = document(&two(&dir), &dir.text("all.copc.laz"));
    let warns = |threads: usize, all: u64, beside: usize| {
        let held = std::sync::Mutex::new(Vec::new());
        // After the file was created.
        let hold = |cloud: PointCloud| {
            let mut held = held.lock().unwrap();
            if held.is_empty() {
                *held = vec![1_u8; beside];
            }
            cloud
        };
        let how = How {
            threads,
            batch: Some(3_000),
            change: &hold,
            copc: CopcMemory { all, ..NONE },
            ..How::default()
        };
        let done = run(&document, how).unwrap();
        assert_eq!(done.error, None);
        let said = done
            .warnings
            .iter()
            .find(|w| w.contains("exceeded the budget"));
        said.cloned()
    };
    let said = warns(1, 256 << 20, 512 << 20).unwrap();
    let more = said.split(" needed up to ").nth(1).unwrap();
    let (more, unit) = more.split_once(' ').unwrap();
    let more: f64 = more.replace(',', "").parse().unwrap();
    let is_all = unit.starts_with("GiB") || more >= 256.0;
    assert!(is_all && !unit.starts_with("KiB"), "{said}");
    // More than 2 MiB for each thread, and no test beside this one holds so much.
    assert!(warns(64, 128 << 20, 1).is_some());
    assert_eq!(warns(1, 1 << 40, 1), None);
}

/// `bbox` holds every point up to the rounding of a coordinate, half a step; the cube
/// holds them all then too, and its depth is that of the box (IO-68).
#[test]
fn a_box_holds_points_up_to_their_rounding() {
    let dir = Dir::new();
    let files = two(&dir);
    // Of the headers, which hold the largest and the smallest X, then Y, then Z.
    let mut own = [f64::INFINITY; 6];
    own[3..].fill(f64::NEG_INFINITY);
    for file in &files {
        let header = std::fs::read(file).unwrap();
        let of = |i: usize| f64::from_le_bytes(header[179 + 8 * i..][..8].try_into().unwrap());
        for axis in 0..3 {
            own[axis] = own[axis].min(of(2 * axis + 1));
            own[axis + 3] = own[axis + 3].max(of(2 * axis));
        }
    }
    let written = |bbox: [f64; 6]| {
        let mut document = document(&files, &dir.text("box.copc.laz"));
        let stage = &mut document["pipeline"][2];
        stage["bbox"] = json!(bbox);
        stage.as_object_mut().unwrap().remove("max_depth");
        stage["max_points_per_chunk"] = json!(1_000);
        let how = How {
            batch: Some(3_000),
            ..How::default()
        };
        run(&document, how).map(|done| (done.error, dir.0.join("box.copc.laz")))
    };
    // Steps of 0.01, each side this much within the points.
    let within = |by: f64| std::array::from_fn(|i| own[i] + if i < 3 { by } else { -by });
    let (error, file) = written(within(0.004)).unwrap();
    assert_eq!(error, None);
    check(&std::fs::read(&file).unwrap()).holds();
    assert!(written(within(0.006)).unwrap_err().contains("bbox"));

    // 800 by 100 by 100: 20,000 points are halved three times along X alone, then
    // divided by 8, and one depth comes on top. Their own box would give 4.
    let long = [own[0], own[1], own[2], own[0] + 800.0, own[4], own[5]];
    let (error, file) = written(long).unwrap();
    assert_eq!(error, None);
    let report = check(&std::fs::read(&file).unwrap()).holds();
    assert_eq!(report.nodes.keys().map(|key| key[0]).max(), Some(5));
}

/// What tells the process of [`a_full_disk`] its case.
#[cfg(target_os = "linux")]
const FULL: &str = "LASRUST_COPC_FULL_DISK";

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

/// The number of records and the sum of a hash of each, which does not depend on their
/// order.
pub fn sum(records: &[u8], length: usize) -> (usize, u64) {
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
}

/// [`sum`] of all nodes of a file.
pub fn sum_of(report: &Report) -> (usize, u64) {
    let nodes = report.records.values();
    let nodes = nodes.map(|node| sum(node, report.record_length));
    nodes.fold((0, 0), |a, b| (a.0 + b.0, a.1.wrapping_add(b.1)))
}

/// A file of a whole tile: the assertions of the plan, and every point as a LAS file
/// has it.
#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_benchmark_a_copc_file_is_whole() {
    let data = std::env::var("LASRUST_DATA").expect("LASRUST_DATA");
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

    let took = lasrust_engine::platform::process_memory();
    println!("peak: {:?} MiB", took.map(|took| took.peak >> 20));

    let report = check(&std::fs::read(&copc).unwrap()).holds();
    let length = report.record_length;
    let found = sum_of(&report);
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

/// A small chunk with a COPC file of its own counts with its points, not with the most
/// that such a file takes: many run at once.
#[test]
fn a_small_chunk_counts_with_its_points() {
    let dir = Dir::new();
    let files = two(&dir);
    let of = |output: &str| {
        let document = document(&files, &dir.text(output));
        super::run::planned(&document, |_, _, outputs| {
            let stage = outputs.stages().next().unwrap();
            Ok(outputs.memory(stage, 8, 1 << 32))
        })
        .unwrap()
    };
    let (copc, las) = (of("o_*.copc.laz"), of("o_*.las"));
    assert!(copc.point > las.point && copc.point < las.point + 200);
    assert!(copc.at_most > las.at_most);
}

/// EN-17: what the end of a run takes, and what waits on the disk, in amounts worked out
/// by hand for six files of a million points, whose records have 34 bytes.
#[test]
fn the_end_of_a_run_is_planned() {
    let dir = Dir::new();
    let files: Vec<String> = (0..6)
        .map(|i| {
            let name = dir.text(&format!("{i}.las"));
            let mut bytes = made(10, i, [f64::from(i) * 1_000.0, 0.0]);
            // Only the header is read, so the points are a hole in the file.
            let short = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
            let length = u64::from(u32::from_le_bytes(bytes[96..100].try_into().unwrap()))
                + 1_000_000 * u64::from(short(105));
            assert_eq!((bytes[25] < 4, bytes[104]), (true, 1));
            bytes[107..111].copy_from_slice(&1_000_000_u32.to_le_bytes());
            std::fs::write(&name, bytes).unwrap();
            let file = std::fs::OpenOptions::new().write(true).open(&name);
            file.unwrap().set_len(length).unwrap();
            name
        })
        .collect();
    let ends = |output: &str, budget: u64, asked: &[(usize, u64)]| {
        let mut document = document(&files, &dir.text(output));
        let stage = &mut document["pipeline"][2];
        stage["max_points_per_chunk"] = json!(100_000);
        super::run::planned(&document, |_, _, outputs| {
            let stage = outputs.stages().next().unwrap();
            let end = |&(threads, spare): &(usize, u64)| {
                let run = outputs.memory(stage, threads, budget).run;
                (outputs.ending(stage, threads, budget, spare), run)
            };
            Ok(asked.iter().map(end).collect::<Vec<_>>())
        })
        .unwrap()
    };
    let scratch = |output: &str, budget: u64, threads: usize| {
        let [(end, _)] = ends(output, budget, &[(threads, 0)])[..] else {
            panic!("one was asked for");
        };
        end.scratch
    };
    // Two chunks run at once for each thread, and there are six.
    for (threads, points) in [(1, 2_000_000), (2, 4_000_000), (8, 6_000_000)] {
        assert_eq!(scratch("o_*.copc.laz", 512 << 20, threads), points * 34);
        assert_eq!(scratch("all.copc.laz", 512 << 20, threads), 6_000_000 * 34);
        assert_eq!(scratch("all.copc.laz", 16 << 30, threads), 0);
    }

    let asked = [(8, u64::MAX), (8, 0), (1, u64::MAX)];
    let [(all, run), (least, _), (one, run_of_one)] = ends("all.copc.laz", 512 << 20, &asked)[..]
    else {
        panic!("three were asked for");
    };
    // Sampling takes 3/8 of the budget, and 16 MiB when nothing is left.
    assert!(least.memory > 0);
    assert_eq!(all.memory - least.memory, (192 << 20) - (16 << 20));
    let between = least.memory + 1_000_000;
    let [(end, _)] = ends("all.copc.laz", 512 << 20, &[(8, between)])[..] else {
        panic!("one was asked for");
    };
    assert_eq!(end.memory, between);
    // Seven more threads encode a node each, whose records are there twice.
    let more = (all.memory + run) - (one.memory + run_of_one);
    assert!(more >= 7 * 2 * 100_000 * 34, "{more}");
}

/// Each thread takes the points of a run through the first pass, and the plan has set that
/// aside. The memory for encoding is that of the first writer.
#[test]
fn the_pass_of_the_jobs_is_planned() {
    let dir = Dir::new();
    let mut document = document(&two(&dir), &dir.text("a.copc.laz"));
    let stages = document["pipeline"].as_array_mut().unwrap();
    stages.push(json!({"algoname": "write_las", "output": dir.text("b.copc.laz")}));
    stages.push(json!({"algoname": "write_las", "output": dir.text("c.laz")}));
    super::run::planned(&document, |_, _, outputs| {
        let stages: Vec<usize> = outputs.stages().collect();
        let more = |at: usize| {
            let run = |threads| outputs.memory(stages[at], threads, 64 << 30).run;
            run(9) - run(1)
        };
        // Only the first counts what encodes.
        assert_eq!(more(2), 0);
        assert!(more(1) > 0);
        assert!(more(0) > more(1));
        Ok(())
    })
    .unwrap();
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
        }
        Ok(())
    })
    .unwrap();
}
