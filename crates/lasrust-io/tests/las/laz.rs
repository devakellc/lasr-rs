//! LAZ files against what LAStools and PDAL read from them, never against
//! values the reader computed (IO-28 to IO-30):
//!
//! - every LAZ file of `tests/golden/laz`, which LAStools' laszip and PDAL
//!   made from the synthetic LAS fixtures in the reference image (every
//!   point format in every LAS version, fixed and variable chunks, a last
//!   chunk full and one not, fewer points than one chunk, none, extra bytes,
//!   wave packets), every LAZ fixture of `tests/data`, and every LAZ file
//!   lasR wrote in `tests/golden/<case>`: the points LAStools' laszip
//!   decompresses from the same file (`tests/golden/laz/README.md`);
//! - each file whose records laszip gives back unchanged, against its LAS
//!   twin read by the LAS reader, which PDAL checks (`tests/golden/inputs`);
//! - `Example.laz` against `Example.las`, point for point (plan, P1-3);
//! - `example.copc.laz` and the synthetic COPC file read as the LAZ files
//!   they are: their chunks are the nodes of their hierarchy;
//! - the units of each file against the chunks its LASzip record and chunk
//!   table give;
//! - lasR's `bcts` tiles, with the data directory: what laszip decompresses
//!   and what lasR's `summarise` counts (`summarise_bcts`).

use std::path::PathBuf;

use lasrust_core::cloud::PointCloud;
use lasrust_io::las::{LasFile, Selection, Unit};
use serde_json::Value;

use super::cases::extra_bytes;
use super::golden::{self, Digest};
use super::{open, read_all};

/// A LAZ file and the summary of its points.
struct Summarised {
    name: String,
    path: PathBuf,
    summary: Value,
}

/// Every LAZ file of the tests with its summary: those of
/// `tests/golden/laz/manifest.json` but the large ones and those that are
/// refused (`laz_limits`), and lasR's outputs.
fn summarised() -> Vec<Summarised> {
    let manifest = golden::json(&golden::path("tests/golden/laz/manifest.json"));
    let mut out = Vec::new();
    for file in manifest["files"].as_array().unwrap() {
        let file = file.as_str().unwrap();
        let name = file.strip_suffix(".json").unwrap();
        if name.starts_with("made/laszip-items-refused/") {
            continue;
        }
        let path = if let Some(made) = name.strip_prefix("made/") {
            golden::path(&format!("tests/golden/laz/made/{made}"))
        } else if let Some(data) = name.strip_prefix("data/") {
            golden::path(&format!("tests/data/{data}"))
        } else {
            continue;
        };
        out.push(Summarised {
            name: name.to_owned(),
            path,
            summary: golden::json(&golden::path(&format!("tests/golden/laz/{file}"))),
        });
    }
    // The LAZ files lasR wrote, LASzip's encoder, kept with their summary.
    for case in golden::Manifest::load().cases() {
        let case = golden::Manifest::load().case(&case);
        for file in &case.files {
            if file.ends_with(".laz") {
                out.push(Summarised {
                    name: format!("{}/{file}", case.id),
                    path: case.dir.join(file),
                    summary: case.summary(file),
                });
            }
        }
    }
    out
}

/// The file at `path`, opened.
fn open_path(path: &std::path::Path) -> LasFile {
    let source = lasrust_io::LocalFile::open(path).unwrap_or_else(|e| panic!("{e}"));
    LasFile::open(std::sync::Arc::new(source)).unwrap_or_else(|e| panic!("{e}"))
}

/// The differences between a cloud and the `points` of a summary: count,
/// bounds, every attribute's sums and digests in file order and sorted, and
/// the extra bytes of each record. `in_order` false compares the points as
/// a multiset: laszip decompresses a COPC file in another order than the
/// order of its chunks in the file, which the reader follows, as PDAL's
/// `readers.las` does.
fn differences(cloud: &PointCloud, points: &Value, what: &str, in_order: bool) -> Vec<String> {
    let mut problems = Vec::new();
    if points["count"].as_u64() != Some(cloud.len() as u64) {
        problems.push(format!(
            "{what}: {} points, {}",
            cloud.len(),
            points["count"]
        ));
    }
    let bounds = golden::bounds(cloud).map(Vec::from);
    let expected: Option<Vec<f64>> = points["bounds"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_f64).collect());
    if bounds != expected {
        problems.push(format!("{what}: bounds {bounds:?}, {expected:?}"));
    }
    let attributes = points["attributes"].as_object().unwrap();
    for (name, expected) in attributes {
        let digest = match golden::attribute_values(cloud, name) {
            Some(Ok(values)) => Digest::of_integers(&values),
            Some(Err(values)) => Digest::of_floats(&values),
            None => {
                problems.push(format!("{what}: no attribute {name}"));
                continue;
            }
        };
        let mut expected = expected.clone();
        if !in_order {
            expected["sha256"] = Value::String(digest.sha256.clone());
        }
        problems.extend(digest.differences(&expected, &format!("{what} {name}")));
    }
    let records = extra_bytes(cloud);
    let per_record = records.first().map_or(0, Vec::len) as u64;
    if !cloud.is_empty() && points["extra_bytes_per_record"].as_u64() != Some(per_record) {
        problems.push(format!("{what}: {per_record} extra bytes per record"));
    }
    if per_record > 0 {
        let flat: Vec<u8> = records.iter().flatten().copied().collect();
        let mut sorted = records.clone();
        sorted.sort();
        let flat_sorted: Vec<u8> = sorted.iter().flatten().copied().collect();
        for (key, bytes) in [
            ("extra_bytes_sha256", flat),
            ("extra_bytes_sha256_sorted", flat_sorted),
        ] {
            if !in_order && key == "extra_bytes_sha256" {
                continue;
            }
            let digest = golden::sha256::hex(&golden::sha256::sha256(&bytes));
            if points[key].as_str() != Some(digest.as_str()) {
                problems.push(format!("{what}: {key} differs"));
            }
        }
    }
    problems
}

#[test]
fn every_laz_file_gives_what_laszip_decompresses() {
    let files = summarised();
    let mut problems = Vec::new();
    let mut points = 0;
    for f in &files {
        let las = open_path(&f.path);
        assert!(las.is_compressed(), "{}", f.name);
        // Of the two files whose counts disagree laszip reads the legacy
        // count, where IO-24 reads the 100 points of their chunks (V27).
        let disagree = f.name.contains("counts_legacy_");
        let cloud = if disagree {
            let count = f.summary["points"]["count"].as_u64().unwrap();
            las.read(0..count, &las.select(&Selection::all())).unwrap()
        } else {
            read_all(&las)
        };
        points += cloud.len();
        let copc = las.records().iter().any(|r| r.is("copc", 1));
        problems.extend(differences(&cloud, &f.summary["points"], &f.name, !copc));
        // Nothing was tolerated in these files, but that those of the
        // compressor 1 have no chunks.
        let kinds: Vec<_> = las.warnings().iter().map(|w| w.kind.name()).collect();
        let expected: &[&str] = if disagree {
            &["PointCountsDisagree"]
        } else if f.summary["laszip"]["compressor"] == 1 {
            &["LazSequential"]
        } else {
            &[]
        };
        if kinds != expected {
            problems.push(format!("{}: {:?}", f.name, las.warnings()));
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    // The files of tests/golden/laz and lasR's 29 outputs.
    assert!(files.len() >= 130, "{} files", files.len());
    assert!(points > 150_000, "{points} points");
}

/// The point formats, LAS versions and writers covered, from the headers of
/// the files: every pair of version and format by laszip, those PDAL writes,
/// and the forms of chunks the plan lists.
#[test]
fn the_files_cover_every_form_of_laz() {
    let mut pairs = std::collections::BTreeSet::new();
    let mut forms = std::collections::BTreeSet::new();
    for f in summarised() {
        let h = &f.summary["header"];
        let writer = f.name.split('/').nth(1).unwrap_or("").to_owned();
        pairs.insert((
            writer.clone(),
            h["version"].as_str().unwrap().to_owned(),
            h["point_format"].as_u64().unwrap(),
        ));
        let laszip = &f.summary["laszip"];
        if laszip["compressor"] == 1 {
            forms.insert("no chunks");
            continue;
        }
        let count = f.summary["points"]["count"].as_u64().unwrap();
        let chunk = laszip["chunk_size"].as_u64().unwrap_or(0);
        let chunks = laszip["chunks"].as_u64().unwrap_or(0);
        if chunk == 0 || chunk == u64::from(u32::MAX) {
            forms.insert("variable");
        } else if count == 0 {
            forms.insert("none");
        } else if chunks == 1 {
            forms.insert("fewer than one chunk");
        } else if count.is_multiple_of(chunk) {
            forms.insert("last chunk full");
        } else {
            forms.insert("last chunk not full");
        }
        if f.summary["points"]["extra_bytes_per_record"].as_u64() > Some(0) {
            forms.insert("extra bytes");
        }
    }
    let laszip: Vec<_> = pairs.iter().filter(|p| p.0 == "laszip").collect();
    assert_eq!(laszip.len(), 25, "{laszip:?}");
    let pdal: Vec<_> = pairs.iter().filter(|p| p.0 == "pdal").collect();
    // Formats 0 and 1 in LAS 1.1, 0 to 3 in 1.2 to 1.4, 6 to 8 in 1.4: PDAL
    // writes no LAS 1.0 and no format with wave packets.
    assert_eq!(pdal.len(), 2 + 4 + 4 + 7, "{pdal:?}");
    assert_eq!(
        forms.into_iter().collect::<Vec<_>>(),
        [
            "extra bytes",
            "fewer than one chunk",
            "last chunk full",
            "last chunk not full",
            "no chunks",
            "none",
            "variable"
        ]
    );
}

/// The files whose records laszip gives back unchanged hold the points of
/// their LAS twin, which the LAS reader reads as PDAL does: the same
/// schema, columns and flags, wave packets dropped from both (DM-4).
#[test]
fn laz_files_equal_their_las_twin() {
    let manifest = golden::json(&golden::path("tests/golden/laz/manifest.json"));
    let mut compared = 0;
    for file in manifest["files"].as_array().unwrap() {
        let file = file.as_str().unwrap();
        let Some(made) = file.strip_prefix("made/") else {
            continue;
        };
        let summary = golden::json(&golden::path(&format!("tests/golden/laz/{file}")));
        let Some(source) = summary["source"]
            .as_str()
            .unwrap()
            .strip_prefix("synthetic/")
        else {
            continue;
        };
        if summary["records_equal_source"] != true {
            continue;
        }
        let laz = open_path(&golden::path(&format!(
            "tests/golden/laz/made/{}",
            made.strip_suffix(".json").unwrap()
        )));
        let las = open(&format!("synthetic/{source}"));
        assert_eq!(laz.schema(), las.schema(), "{file}");
        assert_eq!(read_all(&laz), read_all(&las), "{file}");
        compared += 1;
    }
    assert!(compared >= 75, "{compared} files compared");
    // The dataset that is there as COPC and EPT too (VF-4).
    let [laz, las] = ["laz", "las"].map(|end| open(&format!("synthetic/pdrf6/dataset.{end}")));
    assert_eq!(laz.schema(), las.schema());
    assert_eq!(read_all(&laz), read_all(&las));
}

/// The plan: `Example.laz` equals `Example.las` point for point, and so do
/// their headers and records but the LASzip record.
#[test]
fn example_laz_equals_example_las() {
    let laz = open("lasr/Example.laz");
    let las = open("lasr/Example.las");
    assert_eq!(laz.point_count(), 30);
    assert_eq!(laz.schema(), las.schema());
    assert_eq!(read_all(&laz), read_all(&las));
    // Point by point through ranges of one.
    let all = laz.select(&Selection::all());
    let las_all = las.select(&Selection::all());
    for i in 0..30 {
        assert_eq!(
            laz.read(i..i + 1, &all).unwrap(),
            las.read(i..i + 1, &las_all).unwrap(),
            "{i}"
        );
    }
    let (a, b) = (laz.header(), las.header());
    assert_eq!(a.scaling(), b.scaling());
    assert_eq!(a.bounds(), b.bounds());
    assert_eq!(a.point_format(), b.point_format());
    assert_eq!(laz.crs().unwrap(), las.crs().unwrap());
    let records = |f: &LasFile| -> Vec<_> {
        f.records()
            .iter()
            .filter(|r| !r.is("laszip encoded", 22204))
            .cloned()
            .collect()
    };
    assert_eq!(records(&laz), records(&las));
}

/// The units of a COPC file are its chunks, which are the nodes of its
/// hierarchy, read as any LAZ file of variable-size chunks: the synthetic
/// one's five nodes, as PDAL wrote them (`MANIFEST.json`), and its points
/// those of its LAS twin, in another order.
#[test]
fn copc_files_read_as_the_laz_files_they_are() {
    let copc = open("synthetic/pdrf6/dataset.copc.laz");
    let units = copc.units().unwrap().unwrap();
    let mut counts: Vec<u64> = units.iter().map(Unit::len).collect();
    counts.sort_unstable();
    let manifest = golden::json(&golden::path("tests/data/synthetic/MANIFEST.json"));
    let mut nodes: Vec<u64> = manifest["files"]["pdrf6/dataset.copc.laz"]["copc_hierarchy"]
        .as_object()
        .unwrap()
        .values()
        .map(|v| v.as_u64().unwrap())
        .collect();
    nodes.sort_unstable();
    assert_eq!(counts, nodes);
    assert!(units.iter().all(|u| !u.is_sequential()));
    // As multisets, attribute by attribute.
    let las = read_all(&open("synthetic/pdrf6/dataset.las"));
    let cloud = read_all(&copc);
    assert_eq!(cloud.schema(), las.schema());
    for attribute in las.schema().attributes() {
        let sorted = |c: &PointCloud| match golden::attribute_values(c, attribute.name()) {
            Some(Ok(v)) => Digest::of_integers(&v).sha256_sorted,
            Some(Err(v)) => Digest::of_floats(&v).sha256_sorted,
            None => panic!("{}", attribute.name()),
        };
        assert_eq!(sorted(&cloud), sorted(&las), "{}", attribute.name());
    }
    // In the order of the file, which PDAL's `readers.las` follows: the root
    // node first, whose first point PDAL gives as (500022.37, 4400007.49,
    // 200.33), where laszip decompresses the nodes in another order.
    let [x, y, z] = cloud.schema().coordinates();
    assert_eq!(
        [
            x.coordinate(cloud.x()[0]),
            y.coordinate(cloud.y()[0]),
            z.coordinate(cloud.z()[0])
        ],
        [500022.37, 4400007.49, 200.33]
    );
    // lasR's COPC file: the 30 points of Example.las, in one node.
    let copc = open("lasr/example.copc.laz");
    assert_eq!(copc.units().unwrap().unwrap().len(), 1);
    assert_eq!(read_all(&copc).len(), 30);
}

/// The units of every file: one per chunk of its chunk table, records from
/// 0 to the count one after the other, the chunk size each but the last
/// for fixed-size chunks, bytes one after the other from the first chunk,
/// 8 bytes after the start of the point data.
#[test]
fn the_units_are_the_chunks_of_the_chunk_table() {
    for f in summarised() {
        // The summaries of lasR's outputs do not give the LASzip record.
        let laszip = &f.summary["laszip"];
        if laszip.is_null() {
            continue;
        }
        let las = open_path(&f.path);
        let units = las.units().unwrap().unwrap();
        if laszip["compressor"] == 1 {
            assert!(units.len() == 1 && units[0].is_sequential(), "{}", f.name);
            continue;
        }
        let count = las.point_count();
        let chunk = laszip["chunk_size"].as_u64().unwrap();
        if count > 0 {
            assert_eq!(
                Some(units.len() as u64),
                laszip["chunks"].as_u64(),
                "{}",
                f.name
            );
        } else {
            assert!(units.is_empty());
        }
        let mut record = 0;
        let mut byte = u64::from(las.header().offset_to_point_data()) + 8;
        for (i, u) in units.iter().enumerate() {
            assert_eq!(u.records().start, record, "{}", f.name);
            assert_eq!(u.bytes().start, byte, "{}", f.name);
            assert!(!u.is_sequential());
            let fixed = chunk != 0 && chunk != u64::from(u32::MAX);
            if fixed && i + 1 < units.len() {
                assert_eq!(u.len(), chunk, "{}", f.name);
            }
            record = u.records().end;
            byte = u.bytes().end;
        }
        assert_eq!(record, count, "{}", f.name);
    }
}

/// lasR's four `bcts` tiles, LAS 1.2 of format 1 in 11 to 18 chunks of
/// 50,000 points, the last not full: what laszip decompresses
/// (`tests/golden/laz/large`), and the counts of lasR's `summarise` of the
/// four (`summarise_bcts`).
#[test]
#[ignore = "needs lasR's large fixtures: tools/data/fetch.py --group lasr, LASRUST_DATA"]
fn the_bcts_tiles_of_the_large_fixtures_match_the_reference() {
    let data = std::env::var_os("LASRUST_DATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| golden::path("data"));
    let read = |n: u32| {
        let name = format!("bcts_{n}.laz");
        let las = open_path(&data.join("lasr").join("bcts").join(&name));
        assert!(las.units().unwrap().unwrap().len() >= 11);
        let cloud = read_all(&las);
        let summary = golden::json(&golden::path(&format!(
            "tests/golden/laz/large/lasr/bcts/{name}.json"
        )));
        (differences(&cloud, &summary["points"], &name, true), cloud)
    };
    let (problems, clouds): (Vec<_>, Vec<_>) = std::thread::scope(|scope| {
        let read = &read;
        let all = [1, 2, 3, 4].map(|n| scope.spawn(move || read(n)));
        all.map(|one| one.join().unwrap()).into_iter().unzip()
    });
    let problems = problems.concat();
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    let summary = &golden::Manifest::load().case("summarise_bcts").result()[0]["summary"];
    let npoints: usize = clouds.iter().map(PointCloud::len).sum();
    assert_eq!(summary["npoints"].as_u64(), Some(npoints as u64));
    for (key, attribute) in [
        ("npoints_per_class", "Classification"),
        ("npoints_per_return", "ReturnNumber"),
    ] {
        let mut counts = std::collections::BTreeMap::new();
        for c in &clouds {
            for v in golden::attribute_values(c, attribute).unwrap().unwrap() {
                *counts.entry(v).or_insert(0u64) += 1;
            }
        }
        let actual: Vec<Value> = counts
            .into_iter()
            .map(|(k, n)| Value::Array(vec![k.into(), n.into()]))
            .collect();
        assert_eq!(summary[key], Value::Array(actual), "{key}");
    }
}
