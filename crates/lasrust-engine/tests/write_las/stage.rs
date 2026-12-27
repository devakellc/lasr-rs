//! What only the engine does with a `write_las`: sources of every kind, both modes,
//! other stages around it, and runs that end early.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use lasrust_core::PointCloud;
use lasrust_engine::engine::StageChunk;
use lasrust_engine::platform::Signal;
use lasrust_engine::runner::Error;
use lasrust_io::MAX_WARNINGS_PER_KIND;
use serde_json::{Value, json};

use super::engine::{Gave, On, on_engine};
use super::golden;
use super::random::{made, open};
use super::run::Dir;

/// The same points as each kind of source, with GPS times.
const TWINS: [&str; 4] = [
    "dataset.las",
    "dataset.laz",
    "dataset.copc.laz",
    "ept/ept.json",
];

fn twin(name: &str) -> String {
    let path = golden::path("tests/data/synthetic/pdrf6").join(name);
    path.to_str().unwrap().to_owned()
}

/// A point as X, Y, Z, in steps of 0.01, intensity and GPS time.
pub type Point = ([i64; 3], u16, u64);

/// The points of a file, sorted.
pub fn points(data: &[u8]) -> Vec<Point> {
    let file = open(data);
    let all = file.select(&lasrust_io::las::Selection::all());
    let cloud = file.read(0..file.point_count(), &all).unwrap();
    let [x, y, z] = cloud.schema().coordinates();
    let step = |v: f64| (v * 100.0).round() as i64;
    let column = |name: &str| {
        let at = |a: &lasrust_core::Attribute| a.name() == name;
        let at = cloud.schema().attributes().iter().position(at).unwrap();
        &cloud.columns()[at]
    };
    let intensity = column("Intensity").as_bytes().chunks(2);
    let times = column("gpstime").as_bytes().chunks(8);
    let mut points: Vec<Point> = (intensity.zip(times).enumerate())
        .map(|(i, (intensity, time))| {
            let at = [
                x.coordinate(cloud.x()[i]),
                y.coordinate(cloud.y()[i]),
                z.coordinate(cloud.z()[i]),
            ];
            let time = u64::from_ne_bytes(time.try_into().unwrap());
            (
                at.map(step),
                u16::from_ne_bytes([intensity[0], intensity[1]]),
                time,
            )
        })
        .collect();
    points.sort_unstable();
    points
}

fn document(files: &Value, stages: &Value) -> Value {
    let mut all = vec![
        json!({"algoname": "build_catalog", "files": files}),
        json!({"algoname": "reader"}),
    ];
    all.extend(stages.as_array().unwrap().iter().cloned());
    json!({ "pipeline": all })
}

fn whole(document: &Value, on: On<'_>) -> Gave {
    let gave = on_engine(document, on).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((&gave.ended.message, gave.ended.failed.len()), (&None, 0));
    gave
}

/// A query without a buffer writes the points in it and no other, whatever the
/// source (V2, IO-53), and squares give each point to one file (V13).
#[test]
fn every_kind_of_source_and_region() {
    let all = points(&std::fs::read(twin(TWINS[0])).unwrap());
    assert_eq!(all.len(), 3_002);
    // Between the steps of the coordinates.
    let rectangle = json!({"xmin": [500_020.005], "xmax": [500_035.005],
        "ymin": [4_400_004.005], "ymax": [4_400_021.005]});
    let circle = json!({"xcenter": [500_030.0], "ycenter": [4_400_016.0], "radius": [6.001]});
    let in_rectangle = |[x, y, _]: [i64; 3]| {
        (50_002_001..=50_003_500).contains(&x) && (440_000_401..=440_002_100).contains(&y)
    };
    let in_circle = |[x, y, _]: [i64; 3]| {
        let (x, y) = ((x - 50_003_000) as f64, (y - 440_001_600) as f64);
        x.hypot(y) < 600.1
    };
    let expected = |inside: &dyn Fn([i64; 3]) -> bool| {
        let inside = all.iter().filter(|point| inside(point.0));
        inside.copied().collect::<Vec<_>>()
    };
    let cases = [
        (rectangle, 0, expected(&in_rectangle)),
        (circle, 0, expected(&in_circle)),
        (json!({}), 7, all.clone()),
    ];
    for source in TWINS {
        for (query, chunk, expected) in &cases {
            assert!(expected.len() > 300);
            for output in ["all.las", "part_*.las"] {
                let mut first: Option<Vec<Vec<u8>>> = None;
                for (threads, loaded) in [(1, false), (8, true)] {
                    let out = Dir::new();
                    let write = json!([{"algoname": "write_las", "output": out.text(output)}]);
                    let mut document = document(&json!([twin(source)]), &write);
                    document["pipeline"][0]["chunk"] = json!(chunk);
                    let reader = document["pipeline"][1].as_object_mut().unwrap();
                    reader.extend(query.as_object().unwrap().clone());
                    let on = On {
                        threads,
                        loaded,
                        ..On::default()
                    };
                    whole(&document, on);
                    let files: Vec<_> = out.names().iter().map(|name| out.read(name)).collect();
                    let what = format!("{source} {query} {output} {threads} {loaded}");
                    if let Some(first) = &first {
                        assert!(*first == files, "{what}");
                        continue;
                    }
                    let mut found: Vec<_> = files.iter().flat_map(|data| points(data)).collect();
                    found.sort_unstable();
                    assert!(found == *expected, "{what}: {}", found.len());
                    first = Some(files);
                }
            }
        }
    }
}

/// The dataset with one tile whose header says that its GPS times are of the other
/// encoding, and the box of that tile.
fn other_times(dir: &Dir) -> [f64; 6] {
    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let to = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &to);
            } else {
                std::fs::write(to, std::fs::read(entry.path()).unwrap()).unwrap();
            }
        }
    }
    let ept = dir.0.join("ept");
    copy(Path::new(&twin("ept")), &ept);
    let tile = ept.join("ept-data/2-1-0-0.laz");
    let mut data = std::fs::read(&tile).unwrap();
    data[6] ^= 1;
    let bounds = open(&data).header().bounds();
    std::fs::write(tile, data).unwrap();
    bounds
}

/// GPS times of two encodings, which only the header of a tile tells, do not come
/// into one file (D137, D140), in both modes. What gives the times no meaning, or
/// one, is written, and so is a query without the tile.
#[test]
fn a_tile_with_gps_times_of_another_encoding() {
    let dir = Dir::new();
    let bounds = other_times(&dir);
    // A square within the tile, and one far from it.
    let centre = [0, 1].map(|axis| f64::midpoint(bounds[axis], bounds[axis + 3]));
    let near = json!({"xcenter": [centre[0]], "ycenter": [centre[1]], "radius": [1.0]});
    let away = json!({"xmin": [500_040.005], "xmax": [500_047.0],
        "ymin": [4_400_024.005], "ymax": [4_400_031.0]});
    let write = |more: Value| {
        let mut stage = json!({"algoname": "write_las"});
        let more = more.as_object().unwrap().clone();
        stage.as_object_mut().unwrap().extend(more);
        stage
    };
    let gone = json!({"algoname": "remove_attributes", "names": ["gpstime"]});
    let cases = [
        (json!({}), json!([write(json!({}))]), true),
        (near, json!([write(json!({}))]), true),
        (away.clone(), json!([write(json!({}))]), false),
        (
            json!({}),
            json!([write(json!({"gps_time_type": "adjusted"}))]),
            false,
        ),
        (json!({}), json!([gone, write(json!({}))]), false),
    ];
    for (query, stages, refused) in cases {
        for output in ["all.las", "*_out.las"] {
            for loaded in [false, true] {
                let out = Dir::new();
                let mut stages = stages.clone();
                let last = stages.as_array_mut().unwrap().last_mut().unwrap();
                last["output"] = json!(out.text(output));
                let mut document = document(&json!([dir.text("ept/ept.json")]), &stages);
                let reader = document["pipeline"][1].as_object_mut().unwrap();
                reader.extend(query.as_object().unwrap().clone());
                let on = On {
                    loaded,
                    ..On::default()
                };
                let what = format!("{query} {stages} {loaded}");
                let gave = on_engine(&document, on).unwrap_or_else(|e| panic!("{what}: {e}"));
                if refused {
                    let error = gave.ended.message.unwrap_or_else(|| panic!("{what}"));
                    assert!(error.contains("GPS times of two encodings"), "{error}");
                    assert!(error.contains("gps_time_type"), "{error}");
                    assert_eq!(out.names(), [""; 0], "{what}");
                } else {
                    assert_eq!(gave.ended.message, None, "{what}");
                    assert_eq!(out.names().len(), 1, "{what}");
                }
            }
        }
    }

    // A buffer point of the tile counts where buffer points are written.
    let mut beside = away;
    beside["xmin"] = json!([bounds[3] + 0.5]);
    beside["ymin"] = json!([bounds[1]]);
    for keep_buffer in [false, true] {
        for loaded in [false, true] {
            let out = Dir::new();
            let stage = write(json!({"output": out.text("a.las"), "keep_buffer": keep_buffer}));
            let mut document = document(&json!([dir.text("ept/ept.json")]), &json!([stage]));
            document["pipeline"][0]["buffer"] = json!(3);
            let reader = document["pipeline"][1].as_object_mut().unwrap();
            reader.extend(beside.as_object().unwrap().clone());
            let on = On {
                loaded,
                ..On::default()
            };
            let gave = on_engine(&document, on).unwrap();
            assert_eq!(gave.ended.message.is_some(), keep_buffer, "{loaded}");
        }
    }
}

/// Four files of 3,000 points.
fn four(dir: &Dir) -> Value {
    let names = (0..4).map(|i| {
        let name = dir.text(&format!("{i}.las"));
        std::fs::write(&name, made(3_000, i, [f64::from(i) * 100.0, 0.0])).unwrap();
        name
    });
    names.collect()
}

/// Each `write_las` writes the points as they are where it stands.
#[test]
fn two_around_a_stage_that_changes_points() {
    let dir = Dir::new();
    let files = four(&dir);
    let write = |out: &Dir, name: &str| json!({"algoname": "write_las", "output": out.text(name)});
    let edit = json!({"algoname": "edit_attribute", "attribute": "Intensity", "value": 7,
        "filter": ["ReturnNumber == 1"]});
    let drop = json!({"algoname": "filter", "filter": ["ReturnNumber == 2"]});
    for loaded in [false, true] {
        let on = On {
            loaded,
            threads: 8,
            ..On::default()
        };
        let out = Dir::new();
        let stages = json!([
            write(&out, "a.las"),
            edit,
            drop,
            write(&out, "b.las"),
            write(&out, "*_c.las")
        ]);
        let gave = whole(&document(&files, &stages), on);
        assert_eq!(gave.files[..2], [[out.text("a.las")], [out.text("b.las")]]);
        let of_chunks = [0, 1, 2, 3].map(|i| out.text(&format!("{i}_c.las")));
        assert_eq!(gave.files[2], of_chunks);

        // Each as alone.
        let alone = Dir::new();
        whole(&document(&files, &json!([write(&alone, "a.las")])), on);
        whole(
            &document(&files, &json!([edit, drop, write(&alone, "b.las")])),
            on,
        );
        for name in ["a.las", "b.las"] {
            assert!(out.read(name) == alone.read(name), "{name}");
        }
        assert!(points(&out.read("b.las")).len() < points(&out.read("a.las")).len());
    }
}

/// The refusals come when the stages are made, for `lasrust plan`; so does what the
/// files do not hold; and nothing is created by then (EN-10).
#[test]
fn stages_that_are_made_create_nothing() {
    let dir = Dir::new();
    let files = four(&dir);
    let out = Dir::new();
    let write = |more: Value| {
        let mut stage = json!({"algoname": "write_las", "output": out.text("new/a.las")});
        stage
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        stage
    };
    let was_made = AtomicBool::new(false);
    let on = On {
        made: &|| {
            was_made.store(true, Ordering::SeqCst);
            assert_eq!(out.names(), [""; 0]);
        },
        ..On::default()
    };
    // The error of the second.
    let refused = json!([
        write(json!({})),
        write(json!({"output": out.text("b.las"), "version": 2, "pdrf": 6}))
    ]);
    let error = on_engine(&document(&files, &refused), on).unwrap_err();
    assert!(
        error.contains("write_las") && error.contains('6'),
        "{error}"
    );
    assert!(!was_made.load(Ordering::SeqCst));
    assert_eq!(out.names(), [""; 0]);

    whole(&document(&files, &json!([write(json!({}))])), on);
    assert!(was_made.load(Ordering::SeqCst));
    assert_eq!(out.names(), ["new"]);
}

fn fails(chunk: &StageChunk<'_>, _: &mut PointCloud) -> Result<(), Error> {
    if chunk.plan().place() == 1 {
        return Err(Error::Stage("a later stage failed".into()));
    }
    Ok(())
}

fn panics(chunk: &StageChunk<'_>, _: &mut PointCloud) -> Result<(), Error> {
    assert!(chunk.plan().place() != 1, "a later stage has a defect");
    Ok(())
}

/// A stage after the `write_las` fails: its chunk has no file, and gives nothing to
/// that of the run (EN-39, EN-44, D212).
#[test]
fn a_later_stage_that_fails() {
    let dir = Dir::new();
    let files = four(&dir);
    for hook in [fails, panics] {
        for loaded in [false, true] {
            for (output, keep_going) in [
                ("a.laz", false),
                ("a.laz", true),
                ("*.las", false),
                ("*.las", true),
            ] {
                let out = Dir::new();
                let stages = json!([
                    {"algoname": "write_las", "output": out.text(output)},
                    {"algoname": "nothing", "stream": true},
                ]);
                let on = On {
                    threads: 1,
                    keep_going,
                    loaded,
                    hook: &hook,
                    ..On::default()
                };
                let gave = on_engine(&document(&files, &stages), on).unwrap();
                assert_eq!(gave.ended.message.is_none(), keep_going);
                let names = out.names();
                match (output, keep_going) {
                    ("a.laz", false) => assert_eq!(names, [""; 0]),
                    ("*.las", false) => {
                        assert!(!names.contains(&"1.las".to_owned()), "{names:?}");
                        assert!(names.iter().all(|n| !n.contains("part")), "{names:?}");
                    }
                    ("*.las", true) => assert_eq!(names, ["0.las", "2.las", "3.las"]),
                    _ => {
                        assert_eq!(names, ["a.laz"]);
                        let others = json!([files[0], files[2], files[3]]);
                        let alone = Dir::new();
                        let stages =
                            json!([{"algoname": "write_las", "output": alone.text(output)}]);
                        whole(&document(&others, &stages), On::default());
                        assert!(out.read(output) == alone.read(output));
                    }
                }
                let listed: usize = gave.files.iter().map(Vec::len).sum();
                if keep_going {
                    assert_eq!(listed, names.len());
                }
            }
        }
    }
}

/// A run that is interrupted while chunks write leaves the files of whole chunks.
#[test]
fn an_interrupted_run() {
    let dir = Dir::new();
    let files = four(&dir);
    for output in ["a.las", "*.las"] {
        let out = Dir::new();
        let asked = AtomicBool::new(false);
        let stages = json!([
            {"algoname": "write_las", "output": out.text(output)},
            {"algoname": "nothing", "stream": true},
        ]);
        let on = On {
            threads: 1,
            hook: &|chunk, _| {
                if chunk.plan().place() == 1 {
                    asked.store(true, Ordering::SeqCst);
                    let waits = std::time::Instant::now();
                    while chunk.runner().check().is_ok() {
                        assert!(waits.elapsed().as_secs() < 60, "nothing stops the chunk");
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                }
                Ok(())
            },
            interrupted: &|| asked.load(Ordering::SeqCst).then_some(Signal::Interrupt),
            ..On::default()
        };
        let gave = on_engine(&document(&files, &stages), on).unwrap();
        assert_eq!(gave.ended.message.unwrap(), "the run was interrupted");
        let names = out.names();
        if output == "a.las" {
            assert_eq!(names, [""; 0]);
        } else {
            assert!(!names.contains(&"1.las".to_owned()), "{names:?}");
            for name in names {
                assert_eq!(points(&out.read(&name)).len(), 3_000, "{name}");
            }
        }
    }
}

/// The variable that makes a test the process that is killed, and names its files.
const KILLED: &str = "LASRUST_TEST_WRITE_LAS_KILLED";

/// The process of the test below: ends itself as `kill -9` ends it, in its third
/// chunk.
#[test]
fn killed_process() {
    let Some(dir) = std::env::var_os(KILLED) else {
        return;
    };
    let document = std::fs::read(Path::new(&dir).join("pipeline.json")).unwrap();
    let document = serde_json::from_slice(&document).unwrap();
    let on = On {
        threads: 1,
        hook: &|chunk, _| {
            if chunk.plan().place() == 2 {
                // Neither destructors nor handlers run.
                std::process::abort();
            }
            Ok(())
        },
        ..On::default()
    };
    let _ = on_engine(&document, on);
}

/// A process that ends in the middle leaves files of chunks that are whole, those of
/// others under their temporary names, and what had the name of the output (EN-39).
#[test]
fn a_killed_run_leaves_no_false_file() {
    for output in ["a.las", "*.las"] {
        let dir = Dir::new();
        let files = four(&dir);
        let out = Dir::new();
        for name in ["a.las", "2.las"] {
            std::fs::write(out.0.join(name), "before").unwrap();
        }
        let stages = json!([
            {"algoname": "write_las", "output": out.text(output)},
            {"algoname": "nothing", "stream": true},
        ]);
        let document = document(&files, &stages).to_string();
        std::fs::write(dir.0.join("pipeline.json"), document).unwrap();
        let ended = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["stage::killed_process", "--exact"])
            .env(KILLED, &dir.0)
            .output()
            .unwrap();
        assert!(!ended.status.success());
        for name in ["a.las", "2.las"] {
            assert_eq!(out.read(name), b"before", "{name}");
        }
        let names = out.names();
        // Of chunks there may be some or none: two run at once.
        let begun = names.iter().any(|name| name.contains(".part"));
        assert!(begun || output == "*.las", "{names:?}");
        for name in names {
            if !name.contains(".part") && !["a.las", "2.las"].contains(&name.as_str()) {
                assert_eq!(points(&out.read(&name)).len(), 3_000, "{name}");
            }
        }
    }
}

/// Spatial indexes that lie beside the files of many chunks are told of a few times,
/// and then counted.
#[test]
fn indexes_beside_many_files() {
    let dir = Dir::new();
    let data = made(3_000, 1, [0.0, 0.0]);
    let name = dir.text("in.las");
    std::fs::write(&name, data).unwrap();
    let out = Dir::new();
    let stages = json!([{"algoname": "write_las", "output": out.text("*.las")}]);
    let mut document = document(&json!([name]), &stages);
    document["pipeline"][0]["chunk"] = json!(25);
    let files = whole(&document, On::default()).files.remove(0);
    assert!(files.len() > MAX_WARNINGS_PER_KIND + 1);
    for file in &files {
        std::fs::write(Path::new(file).with_extension("lax"), "of an earlier file").unwrap();
    }
    let gave = whole(&document, On::default());
    let told = gave.warnings.iter().filter(|w| w.contains(".lax")).count();
    assert!((MAX_WARNINGS_PER_KIND..=MAX_WARNINGS_PER_KIND + 1).contains(&told));
    assert_eq!(
        gave.warnings.len(),
        MAX_WARNINGS_PER_KIND + 1,
        "{:?}",
        gave.warnings
    );
    let more = (files.len() - MAX_WARNINGS_PER_KIND).to_string();
    assert!(
        gave.warnings.last().unwrap().contains(&more),
        "{:?}",
        gave.warnings
    );
}

/// A merged file to which no chunk comes is not written, whether `stop_if` stops every
/// chunk or the query meets no source, and the run says so (D237).
#[test]
fn a_merged_file_to_which_no_chunk_comes() {
    let dir = Dir::new();
    let files = four(&dir);
    let nowhere = json!({"xmin": -9.0, "ymin": -9.0, "xmax": -8.0, "ymax": -8.0});
    let mut stop = nowhere.clone();
    stop["algoname"] = json!("stop_if");
    stop["condition"] = json!("outside_bbox");
    let query = json!({"xcenter": [-900.0], "ycenter": [-900.0], "radius": [5.0]});
    for (stages, query) in [(vec![stop], json!({})), (vec![], query)] {
        for keep_going in [false, true] {
            let out = Dir::new();
            std::fs::write(out.0.join("a.las"), "an earlier file").unwrap();
            let mut stages = stages.clone();
            stages.push(json!({"algoname": "write_las", "output": out.text("a.las")}));
            let mut document = document(&files, &json!(stages));
            let reader = document["pipeline"][1].as_object_mut().unwrap();
            reader.extend(query.as_object().unwrap().clone());
            let on = On {
                keep_going,
                any_mode: true,
                ..On::default()
            };
            let gave = whole(&document, on);
            assert_eq!(out.read("a.las"), b"an earlier file");
            assert_eq!(out.names(), ["a.las"]);
            assert_eq!(gave.files.concat(), [""; 0]);
            let told = gave.warnings.iter().filter(|w| {
                w.contains("write_las") && w.contains("a.las") && w.contains("no chunk comes")
            });
            assert_eq!(told.count(), 1, "{:?}", gave.warnings);
        }
    }
}

/// Files that are left out on purpose are no defect of the stage, and leave nothing
/// behind, also where incomplete files are kept (D237, V253).
#[test]
fn files_that_are_not_to_be() {
    let dir = Dir::new();
    let files = four(&dir);
    for keep_partial in [false, true] {
        for (output, failed) in [("a.laz", 1), ("*.las", 0), ("*.las", 1)] {
            let out = Dir::new();
            std::fs::write(out.0.join(output.replace('*', "0")), "before").unwrap();
            let names = out.names();
            let stages = json!([
                {"algoname": "write_las", "output": out.text(output),
                    "filter": ["Intensity < 0"]},
                {"algoname": "nothing", "stream": true},
            ]);
            let on = On {
                keep_going: true,
                keep_partial,
                hook: &|chunk, points| match failed {
                    0 => Ok(()),
                    _ => fails(chunk, points),
                },
                ..On::default()
            };
            let gave = on_engine(&document(&files, &stages), on).unwrap();
            assert_eq!(gave.ended.message, None, "{output}");
            assert_eq!(gave.ended.failed.len(), failed, "{output}");
            assert_eq!(gave.files.concat(), [""; 0]);
            assert_eq!(out.names(), names);
            assert_eq!(out.read(&names[0]), b"before");
            let told = gave
                .warnings
                .iter()
                .filter(|w| w.contains("was not written"));
            assert_eq!(told.count(), usize::from(output == "a.laz"));
        }
    }
}
