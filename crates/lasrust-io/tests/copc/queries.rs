//! COPC files of several writers under queries, against what lasR and PDAL
//! read (`tests/golden/copc/*.json`) and against the file read as the LAZ
//! file it is, every point decoded and tested.

use std::sync::Arc;

use lasrust_io::copc::{CopcFile, Query, Region, is_copc};
use lasrust_io::las::{LasFile, Selection};
use lasrust_io::{LocalFile, MemorySource, WarningKind};
use serde_json::Value;

use super::golden;
use super::{
    DATASET, Listing, MADE, Points, bytes, down_to, keys, made, open, open_bytes, rectangle, within,
};

/// The query of an entry of a golden file.
fn query(entry: &Value) -> Query {
    let numbers = |key: &str| -> Option<Vec<f64>> {
        Some(
            entry[key]
                .as_array()?
                .iter()
                .map(|v| v.as_f64().unwrap())
                .collect(),
        )
    };
    let region = match (numbers("rectangle"), numbers("circle")) {
        (Some(r), _) => Some(rectangle([r[0], r[1], r[2], r[3]])),
        (_, Some(c)) => Some(Region::Circle {
            x: c[0],
            y: c[1],
            radius: c[2],
        }),
        _ => None,
    };
    Query {
        region,
        depth: entry["depth"].as_u64().map(|d| d as u32),
    }
}

/// The points of a file under a query, without its hierarchy but for the
/// depth of its nodes: every chunk of its chunk table, tested.
fn brute(path: &str, q: Query) -> Points {
    let source = Arc::new(LocalFile::open(golden::path(path)).unwrap());
    let las = LasFile::open(source).unwrap();
    let selected = las.select(&Selection::all());
    let file = open(path);
    let nodes = file.list(&Query::default()).unwrap();
    let units = las.units().unwrap().unwrap();
    let clouds = units
        .iter()
        .filter(|unit| {
            let node = nodes.iter().find(|n| n.bytes() == unit.bytes()).unwrap();
            q.depth.is_none_or(|d| node.key().depth <= d)
        })
        .map(|unit| las.read(unit.records(), &selected).unwrap())
        .collect();
    Points::of(clouds, q.region)
}

/// The differences between the points a tool read and ours.
fn differences(points: &Points, tool: &Value, clamped: bool, what: &str) -> Vec<String> {
    let mut found = Vec::new();
    if tool["count"].as_u64() != Some(points.len() as u64) {
        found.push(format!(
            "{what}: {} points, {}",
            points.len(),
            tool["count"]
        ));
    }
    for (name, expected) in tool["attributes"].as_object().into_iter().flatten() {
        // lasR holds it as i16 and clamps it (V15).
        if clamped && name == "PointSourceID" {
            continue;
        }
        let mut digest = points.digest(name);
        // The order is not compared, and floating-point sums are rounded.
        digest.sha256 = String::new();
        let mut expected = expected.clone();
        expected["sha256"] = "".into();
        found.extend(digest.differences(&expected, &format!("{what} {name}")));
    }
    found
}

/// Every query of every file: the points of the nodes selected, tested
/// against the region, are those of the whole file tested, and those lasR and
/// PDAL read. Only the two files with points beyond the cubes of their nodes,
/// by rounding (`coarse`) or beyond the root cube (`clamped`), give more than
/// both tools, which leave those points out (V114).
#[test]
fn queries_give_what_the_whole_file_filtered_gives() {
    let mut problems = Vec::new();
    let (mut asked, mut lost) = (0, 0);
    for name in MADE {
        let path = made(name);
        let golden = golden::json(&golden::path(&format!("tests/golden/copc/{name}.json")));
        for entry in golden["queries"].as_array().unwrap() {
            let q = query(&entry["query"]);
            let what = format!("{name} {}", entry["query"]);
            // A file of its own, whose pages this query is the first to load.
            let file = open(&path);
            let nodes = file.list(&q).unwrap();
            let points = Points::read(&file, &nodes, q.region);
            let expected = brute(&path, q);
            if points.sorted_records() != expected.sorted_records() {
                problems.push(format!(
                    "{what}: {} points of {}",
                    points.len(),
                    expected.len()
                ));
            }
            let kinds: Vec<_> = file.warnings().iter().map(|w| w.kind.name()).collect();
            let expected: &[&str] = if name == "clamped" {
                &["BoundsBeyondCube"]
            } else {
                &[]
            };
            assert_eq!(kinds, expected, "{what}");
            asked += 1;
            for tool in ["lasr", "pdal"] {
                if entry[tool].is_null() {
                    continue;
                }
                let count = entry[tool]["count"].as_u64().unwrap() as usize;
                if ["coarse", "clamped"].contains(&name) && count < points.len() {
                    lost += 1;
                    continue;
                }
                let what = format!("{what} by {tool}");
                problems.extend(differences(&points, &entry[tool], tool == "lasr", &what));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    assert!(asked >= 100, "{asked} queries");
    // Four rectangles of `coarse`, each read by both, and five answers on
    // `clamped`.
    assert_eq!(lost, 13, "answers of the tools that lose points");
}

/// The hierarchy of each file as the step that made it read it: the nodes
/// with points, with their counts (IO-36), in the order of the file.
#[test]
fn the_nodes_are_those_of_the_hierarchy() {
    for name in MADE {
        let file = open(&made(name));
        let nodes = file.list(&Query::default()).unwrap();
        let golden = golden::json(&golden::path(&format!("tests/golden/copc/{name}.json")));
        let mut expected: Vec<(String, u64)> = golden["hierarchy"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["points"].as_i64().unwrap() > 0)
            .map(|e| {
                let key = e["key"].as_str().unwrap().to_owned();
                (key, e["points"].as_u64().unwrap())
            })
            .collect();
        let mut found: Vec<_> = nodes
            .iter()
            .map(|n| (n.key().to_string(), n.point_count()))
            .collect();
        expected.sort();
        found.sort();
        assert_eq!(found, expected, "{name}");
        assert!(nodes.is_sorted_by_key(|n| n.bytes().start), "{name}");
        // Which is that of its chunks.
        let units = file.las().units().unwrap().unwrap();
        assert_eq!(units.len(), nodes.len(), "{name}");
        for (unit, node) in units.iter().zip(&nodes) {
            assert_eq!(unit.bytes(), node.bytes(), "{name}");
            assert_eq!(unit.len(), node.point_count(), "{name}");
        }
    }
}

/// What the files are there for: five depths, a page below a page, an empty
/// node with children that are not, nodes of one point, formats 6 to 8,
/// extra bytes.
#[test]
fn the_files_cover_what_they_are_for() {
    let hierarchy = |name: &str| -> Vec<(String, i64)> {
        golden::json(&golden::path(&format!("tests/golden/copc/{name}.json")))["hierarchy"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                let key = e["key"].as_str().unwrap().to_owned();
                (key, e["points"].as_i64().unwrap())
            })
            .collect()
    };
    let pages = hierarchy("pages");
    assert_eq!(pages.iter().filter(|e| e.1 == -1).count(), 4);
    assert!(pages.iter().any(|e| e.0.starts_with("4-")));
    // The page of 2-1-1-0 starts with that node, which is empty; one below it
    // is not.
    assert!(pages.contains(&("2-1-1-0".into(), 0)));
    assert!(pages.iter().any(|e| e.0.starts_with("3-2-2-") && e.1 > 0));
    let lasr = hierarchy("lasr");
    assert!(lasr.iter().any(|e| e.1 == 0) && lasr.iter().any(|e| e.1 == 1));
    let formats: Vec<_> = MADE
        .iter()
        .map(|name| open(&made(name)).las().header().point_format().id())
        .collect();
    assert_eq!(formats, [6, 6, 6, 6, 6, 7, 8, 6]);
    assert!(open(&made("pdal-extra")).las().header().extra_bytes() > 100);
}

/// The plan: the format 6 dataset read as COPC equals its LAS twin as a
/// multiset of whole points, whoever wrote the COPC file.
#[test]
fn copc_files_equal_their_las_twin() {
    let twin = |path: &str| {
        let las = LasFile::open(Arc::new(LocalFile::open(golden::path(path)).unwrap())).unwrap();
        let cloud = las
            .read(0..las.point_count(), &las.select(&Selection::all()))
            .unwrap();
        (
            las.schema().clone(),
            Points::of(vec![cloud], None).sorted_records(),
        )
    };
    let dataset = "tests/data/synthetic/pdrf6/dataset.las";
    let formats = |f| format!("tests/data/synthetic/formats/las1.4_pdrf{f}.las");
    for (copc, las) in [
        (DATASET.to_owned(), dataset.to_owned()),
        (made("pages"), dataset.to_owned()),
        (made("lasr"), dataset.to_owned()),
        (made("small"), formats(6)),
        (made("clamped"), formats(6)),
        (made("pdal-pdrf7"), formats(7)),
        (made("pdal-pdrf8"), formats(8)),
    ] {
        let file = open(&copc);
        let nodes = file.list(&Query::default()).unwrap();
        let (schema, expected) = twin(&las);
        assert_eq!(*file.las().schema(), schema, "{copc}");
        let points = Points::read(&file, &nodes, None);
        assert_eq!(points.len() as u64, file.las().point_count());
        let records = points.sorted_records();
        // PDAL's text of the GPS times and lasR's clamp of the point source
        // (V15) do not change these files.
        assert!(records == expected, "{copc} differs from {las}");
    }
}

/// The depth limit on a file of five depths (IO-35): the nodes at the limit
/// are read, those reached through a page of their own included, and none
/// below; a limit deeper than the file reads it all.
#[test]
fn the_depth_limit_reads_the_nodes_at_the_limit() {
    let file = open(&made("pages"));
    let all = file.list(&Query::default()).unwrap();
    let mut counts = Vec::new();
    for limit in 0..=6 {
        // The pages at the limit are loaded by a file that has no other.
        for file in [&file, &open(&made("pages"))] {
            let nodes = file.list(&down_to(limit)).unwrap();
            let expected: Vec<_> = all
                .iter()
                .filter(|n| n.key().depth <= limit)
                .cloned()
                .collect();
            assert_eq!(nodes, expected, "{limit}");
        }
        let nodes = file.list(&down_to(limit)).unwrap();
        counts.push(nodes.iter().map(|n| n.point_count()).sum::<u64>());
    }
    // lasR's counts at 0 to 4 (tests/golden/copc/pages.json).
    assert_eq!(counts, [7, 38, 126, 634, 3002, 3002, 3002]);
    // 1-1-0-0 has a page of its own.
    let at_one = keys(&file.list(&down_to(1)).unwrap());
    assert!(at_one.contains(&"1-1-0-0".to_owned()), "{at_one:?}");
}

/// Points beyond the root cube, which a writer that trusts a stale header
/// puts in the nearest node (DM-24): a query out there finds them, though
/// lasR and PDAL do not, and a warning says that box and cube disagree.
#[test]
fn points_beyond_the_cube_are_found() {
    let file = open(&made("clamped"));
    let [xmin, _, _, xmax, _, _] = file.info().cube(lasrust_io::copc::VoxelKey::ROOT);
    let truth = brute(&made("small"), Query::default());
    let mut found = 0;
    for beyond in [
        [399_990.0, 2_999_990.0, xmin - 0.5, 3_000_030.0],
        [xmax + 0.5, 2_999_990.0, 400_030.0, 3_000_030.0],
        [399_990.0, 2_999_990.0, 400_030.0, 3_000_003.0],
        [399_990.0, 3_000_017.0, 400_030.0, 3_000_030.0],
    ] {
        let region = rectangle(beyond);
        let nodes = file.list(&within(region)).unwrap();
        let all = file.list(&Query::default()).unwrap();
        assert!(nodes.len() < all.len(), "{beyond:?}");
        let points = Points::read(&file, &nodes, Some(region));
        let expected = Points::of(truth.clouds.clone(), Some(region));
        assert_eq!(points.sorted_records(), expected.sorted_records());
        found += points.len();
    }
    assert!(found > 40, "{found}");
    let warnings = file.warnings();
    assert_eq!(warnings.len(), 1);
    let text = warnings[0].to_string();
    // Y 3000019.99 against 3000016.4.
    assert!(
        text.contains("reaches 3.59") && text.contains("beyond the cube"),
        "{text}"
    );
}

/// A cube that is not that of the nodes, moved 5 m west: the box of the header
/// gives it away, and that is a warning only, since the box may be the one
/// that is wrong. What a query then misses is seen when it decodes a node of
/// which points lie outside, not when it decodes none (IO-34).
#[test]
fn a_cube_that_is_not_that_of_the_nodes_gives_a_warning() {
    let moved = |field: usize, by: f64| {
        let mut data = bytes(&made("pages"));
        let at = 375 + 54 + 8 * field;
        let v = f64::from_le_bytes(data[at..at + 8].try_into().unwrap());
        data[at..at + 8].copy_from_slice(&(v + by).to_le_bytes());
        open_bytes(data).unwrap()
    };
    let kinds = |f: &CopcFile| -> Vec<_> { f.warnings().iter().map(|w| w.kind.name()).collect() };
    // X from 500016 to 500047.99 in a cube from 500000 to 500064.
    assert!(kinds(&moved(0, 0.0)).is_empty());
    assert_eq!(kinds(&moved(0, -17.0)), ["BoundsBeyondCube"]);
    // Half a stored step beyond the western side, and two.
    assert!(kinds(&moved(0, 16.005)).is_empty());
    assert_eq!(kinds(&moved(0, 16.02)), ["BoundsBeyondCube"]);
    assert_eq!(kinds(&moved(1, 5.0)), ["BoundsBeyondCube"]);
    assert_eq!(kinds(&moved(3, -20.0)), ["BoundsBeyondCube"]);
    // These are not seen by the box, since the cube is wider than the points,
    // but by the nodes beside it, once the hierarchy is loaded; a move by 1 m
    // is seen by neither. Nodes on a side of the root cube do not count: they
    // may hold points beyond it.
    let listed = |field, by| {
        let file = moved(field, by);
        assert!(kinds(&file).is_empty());
        file.list(&down_to(0)).unwrap();
        let warnings = file.warnings();
        match warnings.first().map(|w| &w.kind) {
            Some(&WarningKind::NodesBesideBounds { nodes, of }) => {
                assert_eq!((warnings.len(), of), (1, 149));
                assert!(warnings[0].to_string().contains("beside the box"));
                nodes
            }
            None => 0,
            other => panic!("{other:?}"),
        }
    };
    let beside = [(0, -5.0), (3, 32.0), (0, 0.0), (0, -1.0)].map(|(f, by)| listed(f, by));
    assert_eq!(beside, [10, 82, 0, 0]);
    let file = moved(0, -5.0);
    let region = rectangle([500_018.0, 4_400_000.0, 500_030.0, 4_400_032.0]);
    let nodes = file.list(&within(region)).unwrap();
    let selected = file.las().select(&Selection::all());
    let refused = nodes.iter().find_map(|n| file.read(n, &selected).err());
    assert!(matches!(
        refused,
        Some(lasrust_io::Error::CopcPlaces { .. })
    ));
}

/// One file used by several threads at once, each query loading pages.
#[test]
fn threads_share_a_file() {
    let file = open(&made("pages"));
    let expected: Vec<_> = (0..=4)
        .map(|d| keys(&open(&made("pages")).list(&down_to(d)).unwrap()))
        .collect();
    std::thread::scope(|scope| {
        for turn in 0..10 {
            let (file, expected) = (&file, &expected);
            scope.spawn(move || {
                let depth = turn % 5;
                let nodes = file.list(&down_to(depth)).unwrap();
                assert_eq!(keys(&nodes), expected[depth as usize]);
            });
        }
    });
}

/// What is a COPC file and what is not (IO-32).
#[test]
fn only_copc_files_open_as_copc() {
    for path in [
        "tests/data/lasr/Example.laz",
        "tests/data/lasr/las14_pdrf6.laz",
        "tests/data/synthetic/pdrf6/dataset.laz",
        "tests/data/synthetic/pdrf6/dataset.las",
    ] {
        let source = Arc::new(LocalFile::open(golden::path(path)).unwrap());
        assert!(!is_copc(&LasFile::open(source.clone()).unwrap()), "{path}");
        let e = lasrust_io::copc::CopcFile::open(source)
            .unwrap_err()
            .to_string();
        assert!(e.contains("not a COPC file"), "{e}");
    }
    // Marked as not compressed, or with a header of another size, the bytes of
    // a COPC file are not one.
    let las = |data: Vec<u8>| {
        let location = lasrust_io::Location::local("x");
        LasFile::open(Arc::new(MemorySource::new(location, data)))
    };
    let mut data = bytes("tests/data/synthetic/pdrf6/dataset.las");
    let info = bytes(DATASET)[375..375 + 54 + 160].to_vec();
    data.splice(375..375, info.clone());
    let shift = |data: &mut Vec<u8>, by: u32, records: u32| {
        for (at, add) in [(96, by), (100, records)] {
            let v = u32::from_le_bytes(data[at..at + 4].try_into().unwrap()) + add;
            data[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
    };
    shift(&mut data, info.len() as u32, 1);
    let plain = las(data).unwrap();
    assert!(plain.records()[0].is("copc", 1) && !is_copc(&plain));
    let mut data = bytes(DATASET);
    data.splice(375..375, [0; 4]);
    data[94..96].copy_from_slice(&379u16.to_le_bytes());
    shift(&mut data, 4, 0);
    let longer = las(data).unwrap();
    assert!(longer.records()[0].is("copc", 1) && !is_copc(&longer));
    // Point format 9 in the header and in the LASzip record of a file that is
    // marked as COPC: refused by its format. The record length grows by the
    // 29 bytes of a wave packet.
    let mut data = bytes(DATASET);
    data[104] = 0x80 | 9;
    data[105] = 59;
    let record = data
        .windows(14)
        .position(|w| w == b"laszip encoded")
        .unwrap()
        - 2;
    // One more item takes 6 bytes of the record that follows, whose length
    // gives way.
    let length = u16::from_le_bytes([data[record + 20], data[record + 21]]);
    data[record + 20..record + 22].copy_from_slice(&(length + 6).to_le_bytes());
    let payload = record + 54;
    data[payload + 32] = 2;
    data.splice(
        payload + usize::from(length)..payload + usize::from(length),
        [13, 0, 29, 0, 3, 0],
    );
    let start = u32::from_le_bytes(data[96..100].try_into().unwrap()) + 6;
    data[96..100].copy_from_slice(&start.to_le_bytes());
    let e = open_bytes(data).unwrap_err().to_string();
    assert!(e.contains("its point format is 9, where COPC has"), "{e}");
}

/// The info record: values, and the refusal of one that gives no cube.
#[test]
fn the_info_record() {
    let file = open(DATASET);
    let info = file.info();
    assert_eq!(info.center(), [500031.995, 4400016.015, 215.99499999999534]);
    assert_eq!(info.halfsize(), 15.994999999995343);
    assert_eq!(info.spacing(), 0.21761904761898426);
    assert_eq!(info.gps_time(), [300000000.0, 300000000.02335]);
    assert_eq!(info.root_page(), 30470..30630);
    let at = 375 + 54;
    for (field, value, what) in [
        (0, f64::NAN, "gives no cube"),
        (3, -1.0, "gives no cube"),
        (3, f64::INFINITY, "gives no cube"),
        (3, 1e308, "gives no cube"),
        (6, f64::from_bits(161), "161 bytes long, not a whole number"),
        (5, f64::from_bits(u64::MAX - 31), "within a file"),
    ] {
        let mut data = bytes(DATASET);
        data[at + 8 * field..at + 8 * field + 8].copy_from_slice(&value.to_le_bytes());
        let e = open_bytes(data).unwrap_err();
        // As a fault of the pages, which the planner tells by its kind (D84).
        assert!(
            matches!(e, lasrust_io::Error::CopcHierarchy { .. }),
            "{e:?}"
        );
        assert!(e.to_string().contains(what), "{e}");
    }
    // Cut to 100 bytes, the rest of its place taken by the next record's.
    let mut data = bytes(DATASET);
    data[375 + 20..375 + 22].copy_from_slice(&100u16.to_le_bytes());
    data.drain(at + 100..at + 160);
    let start = u32::from_le_bytes(data[96..100].try_into().unwrap()) - 60;
    data[96..100].copy_from_slice(&start.to_le_bytes());
    let e = open_bytes(data).unwrap_err();
    assert!(
        matches!(e, lasrust_io::Error::CopcHierarchy { .. }),
        "{e:?}"
    );
    assert!(
        e.to_string().contains("is 100 bytes long, less than 160"),
        "{e}"
    );
}

/// A file of no point, whose hierarchy is empty, and one that says so of a
/// file with points.
#[test]
fn a_file_of_no_point_has_no_node() {
    let mut data = bytes(DATASET);
    let at = 375 + 54;
    data[at + 40..at + 56].fill(0);
    let e = open_bytes(data.clone())
        .unwrap()
        .list(&Query::default())
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("hold 0 points, and its header counts 3002"),
        "{e}"
    );
    data[247..255].fill(0);
    let file = open_bytes(data).unwrap();
    assert!(file.list(&Query::default()).unwrap().is_empty());
}

/// Bytes that a caller holds decode to what a read gives; those of another
/// node do not decode.
#[test]
fn a_node_decodes_from_its_bytes_only() {
    let data = bytes(&made("pages"));
    let file = open_bytes(data.clone()).unwrap();
    let nodes = file.list(&Query::default()).unwrap();
    let selected = file.las().select(&Selection::of(["Classification"]));
    let slice = |i: usize| {
        let b = nodes[i].bytes();
        &data[b.start as usize..b.end as usize]
    };
    let cloud = file.decode(&nodes[3], slice(3), &selected).unwrap();
    assert_eq!(cloud, file.read(&nodes[3], &selected).unwrap());
    assert_eq!(cloud.schema().attributes().len(), 4);
    assert!(file.decode(&nodes[3], slice(4), &selected).is_err());
    let other = MemorySource::new(lasrust_io::Location::local("x"), data.clone());
    let other = LasFile::open(Arc::new(other)).unwrap();
    let foreign = other.select(&Selection::all());
    assert!(file.decode(&nodes[3], slice(3), &foreign).is_err());
    assert!(
        !file
            .warnings()
            .iter()
            .any(|w| matches!(w.kind, WarningKind::PointsOutsideNodes { .. }))
    );
}
