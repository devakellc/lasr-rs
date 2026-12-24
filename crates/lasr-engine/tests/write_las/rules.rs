//! What is decided before a point is read.

use lasr_core::cloud::GpsTimeType;
use lasr_io::las::Selection;
use serde_json::{Value, json};

use super::golden;
use super::random::{made, open};
use super::run::{Dir, Done, How, run};

fn data(name: &str) -> String {
    let path = golden::path(&format!("tests/data/{name}"));
    path.to_str().unwrap().to_owned()
}

/// A pipeline over files: the stages after the reader, whose outputs are in
/// `out`.
fn document(files: &[String], stages: &Value, out: &Dir) -> Value {
    let mut all = vec![
        json!({"algoname": "build_catalog", "files": files}),
        json!({"algoname": "reader"}),
    ];
    for stage in stages.as_array().unwrap() {
        let mut stage = stage.clone();
        if let Some(name) = stage["output"].as_str() {
            stage["output"] = json!(out.text(name));
        }
        all.push(stage);
    }
    json!({"pipeline": all})
}

fn try_write(files: &[String], stages: &Value) -> Result<(Dir, Done), String> {
    let out = Dir::new();
    let done = run(&document(files, stages, &out), How::default());
    if done.is_err() {
        assert_eq!(out.names(), [""; 0], "nothing is there after a refusal");
    }
    Ok((out, done?))
}

fn write(files: &[String], stages: &Value) -> (Dir, Done) {
    let (out, done) = try_write(files, stages).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!((&done.error, done.failed.len()), (&None, 0));
    (out, done)
}

/// Every refusal says the stage, the file and why, before anything is written.
#[test]
fn what_is_refused() {
    let wide: Vec<Value> = (0..600)
        .map(|i| {
            json!({"algoname": "add_attribute", "data_type": "double", "name": format!("a{i}"),
                "description": "", "scale": 1, "offset": 0})
        })
        .collect();
    let mut wide = wide;
    wide.push(json!({"algoname": "write_las", "output": "a.laz"}));
    let long = |end: &str| {
        json!({"algoname": "add_attribute", "data_type": "int",
            "name": format!("a_name_of_more_than_32_characters_{end}"),
            "description": "", "scale": 1, "offset": 0})
    };
    let wkt = "LOCAL_CS[\"here\",UNIT[\"metre\",1]]";
    let cases = [
        (
            "synthetic/pdrf6/dataset.las",
            json!([{"algoname": "write_las", "output": "a.las", "version": 2, "pdrf": 6}]),
            vec!["'write_las'", "version"],
        ),
        (
            "lasr/Example.las",
            Value::Array(wide),
            vec!["stage 603, 'write_las'", "a.laz", "4800 extra bytes"],
        ),
        (
            "lasr/Example.las",
            json!([long("1"), long("2"), {"algoname": "write_las", "output": "a.las"}]),
            vec!["stage 5, 'write_las'", "a.las", "a_name_of_more_than_32"],
        ),
        (
            "lasr/Example.las",
            json!([{"algoname": "set_crs", "wkt": wkt},
                {"algoname": "write_las", "output": "a.las", "version": 2, "pdrf": 1}]),
            vec!["stage 4, 'write_las'", "a.las"],
        ),
    ];
    for (file, stages, parts) in cases {
        let error = match try_write(&[data(file)], &stages) {
            Err(error) => error,
            Ok((_, done)) => panic!("{parts:?}: {done:?}"),
        };
        for part in parts {
            assert!(error.contains(part), "{part}: {error}");
        }
    }
}

/// Of files by chunk, each kind is planned, not only the first.
#[test]
fn a_later_file_is_refused_too() {
    // An extended record, which needs LAS 1.4 (IO-25), at the end of the file.
    let dir = Dir::new();
    let mut bytes = std::fs::read(data("synthetic/formats/las1.4_pdrf6.las")).unwrap();
    let start = bytes.len() as u64;
    bytes[235..243].copy_from_slice(&start.to_le_bytes());
    bytes[243..247].copy_from_slice(&1u32.to_le_bytes());
    let mut record = vec![0; 60 + 70_000];
    record[2..6].copy_from_slice(b"mine");
    record[18] = 7;
    record[20..28].copy_from_slice(&70_000u64.to_le_bytes());
    bytes.extend(record);
    std::fs::write(dir.0.join("extended.las"), bytes).unwrap();
    let files = [data("lasr/Example.las"), dir.text("extended.las")];
    let stages = json!([{"algoname": "write_las", "output": "*_out.las", "version": 2}]);
    let error = try_write(&files, &stages).unwrap_err();
    for part in ["stage 3, 'write_las'", "extended_out.las", "mine"] {
        assert!(error.contains(part), "{error}");
    }
    let stages = json!([{"algoname": "write_las", "output": "*_out.las"}]);
    let (out, _) = write(&files, &stages);
    let written = open(&out.read("extended_out.las"));
    assert_eq!(written.extended_records().unwrap()[0].payload.len(), 70_000);
}

fn encoding(data: &[u8]) -> GpsTimeType {
    open(data).cloud_header().unwrap().gps_time_type
}

/// `gps_time_type` (D140): what the user says of the times stands in the header,
/// whatever the source says, and the times stay.
#[test]
fn stated_gps_times() {
    let names = ["week", "adjusted"];
    let files = names.map(|n| data(&format!("synthetic/gps/{n}.las")));
    let times = |data: &[u8]| {
        let file = open(data);
        let cloud = file.read(0..file.point_count(), &file.select(&Selection::all()));
        let cloud = cloud.unwrap();
        let at = cloud.schema().attributes().iter();
        let at = at
            .enumerate()
            .find(|(_, a)| a.name() == "gpstime")
            .unwrap()
            .0;
        cloud.columns()[at].as_bytes().to_vec()
    };
    for stated in [
        None,
        Some(GpsTimeType::Week),
        Some(GpsTimeType::AdjustedStandard),
    ] {
        let mut stage = json!({"algoname": "write_las", "output": "*_out.laz"});
        if let Some(stated) = stated {
            stage["gps_time_type"] = json!(names[usize::from(stated != GpsTimeType::Week)]);
        }
        let (out, done) = write(&files, &json!([stage]));
        assert_eq!(done.warnings, [""; 0]);
        for (name, file) in names.iter().zip(&files) {
            let source = std::fs::read(file).unwrap();
            let written = out.read(&format!("{name}_out.laz"));
            assert_eq!(
                encoding(&written),
                stated.unwrap_or(encoding(&source)),
                "{name}"
            );
            assert_eq!(times(&written), times(&source));
        }
    }
}

/// Times that a stage gives every point are of no source: files of both encodings
/// go into one, with the bit of the first, or what the user says.
#[test]
fn times_that_a_stage_sets() {
    let files = ["adjusted", "week"].map(|n| data(&format!("synthetic/gps/{n}.las")));
    let edit = json!({"algoname": "edit_attribute", "attribute": "gpstime", "value": 5});
    let (out, _) = write(
        &files,
        &json!([edit, {"algoname": "write_las", "output": "a.las"},
            {"algoname": "write_las", "output": "b.las", "gps_time_type": "week"}]),
    );
    assert_eq!(encoding(&out.read("a.las")), GpsTimeType::AdjustedStandard);
    assert_eq!(encoding(&out.read("b.las")), GpsTimeType::Week);

    // Of some points only, those of the others stay: one encoding or none.
    let some = json!({"algoname": "edit_attribute", "attribute": "gpstime", "value": 5,
        "filter": ["ReturnNumber == 1"]});
    let stages = json!([some, {"algoname": "write_las", "output": "a.las"}]);
    let (out, _) = write(&files[..1], &stages);
    assert_eq!(encoding(&out.read("a.las")), GpsTimeType::AdjustedStandard);
    assert!(try_write(&files, &stages).is_err());
}

/// A stated encoding of points without times is a mistake that is told, once.
#[test]
fn a_stated_encoding_without_times() {
    let files = ["0", "3"].map(|_| data("synthetic/formats/las1.2_pdrf0.las"));
    let stages =
        json!([{"algoname": "write_las", "output": "*_{ID}.las", "gps_time_type": "week"}]);
    let (_, done) = write(&files[..1], &stages);
    assert_eq!(done.warnings.len(), 1, "{:?}", done.warnings);
    assert!(done.warnings[0].starts_with("stage 3, 'write_las': `gps_time_type` has no effect"));
}

/// One warning for the run, whatever the number of files.
#[test]
fn a_warning_comes_once() {
    let files = ["las1.4_pdrf6", "las1.4_pdrf7", "las1.4_pdrf8"]
        .map(|n| data(&format!("synthetic/formats/{n}.las")));
    let stages = json!([{"algoname": "write_las", "output": "*_out.las", "pdrf": 6}]);
    let (out, done) = write(&files, &stages);
    assert_eq!(out.names().len(), 3);
    let mut seen = done.warnings.clone();
    seen.dedup();
    assert_eq!(seen, done.warnings);
    assert!(done.warnings.len() <= 2, "{:?}", done.warnings);
}

/// A merged file of extended and other sources is one that holds both.
#[test]
fn sources_of_two_formats() {
    let files =
        ["las1.2_pdrf1", "las1.4_pdrf6"].map(|n| data(&format!("synthetic/formats/{n}.las")));
    let (out, done) = write(
        &files,
        &json!([{"algoname": "write_las", "output": "a.las"}]),
    );
    let file = open(&out.read("a.las"));
    assert_eq!(file.header().point_format().id(), 6);
    let points = done.points.iter().flatten().map(|p| p[0]).sum::<u64>();
    assert_eq!(file.point_count(), points);
}

/// Two stages write what each gets, and a value that a stage changed takes the
/// range of its descriptor with it (IO-23).
#[test]
fn stages_write_what_reaches_them() {
    let dir = Dir::new();
    std::fs::write(dir.0.join("in.las"), made(500, 3, [0.0, 0.0])).unwrap();
    let files = [dir.text("in.las")];
    let stages = json!([
        {"algoname": "write_las", "output": "before.las"},
        {"algoname": "filter", "filter": ["ReturnNumber > 2"]},
        {"algoname": "edit_attribute", "attribute": "value", "value": 9},
        {"algoname": "write_las", "output": "after.las", "filter": ["Classification == 2"]},
    ]);
    let (out, done) = write(&files, &stages);
    let [before, after] = ["before.las", "after.las"].map(|n| open(&out.read(n)));
    assert_eq!(before.point_count(), 500);
    let kept = after.point_count();
    assert!(kept > 0 && kept < 200, "{kept}");
    assert_eq!(done.points, [Some(vec![500, kept])]);
    let cloud = after
        .read(0..kept, &after.select(&Selection::all()))
        .unwrap();
    let at = cloud.schema().attributes().iter();
    let at = at.enumerate().find(|(_, a)| a.name() == "value").unwrap().0;
    assert_eq!(
        cloud.columns()[at].get::<i32>().unwrap(),
        vec![9; kept as usize]
    );
}

/// A run without a point to write makes a merged file of 0 points (OQ-199), and no
/// file by chunk (V35); a run whose chunks all stop before the stage makes none
/// (EN-47).
#[test]
fn runs_without_points() {
    let files = [data("lasr/Example.las")];
    for name in ["a.las", "a.laz"] {
        let stage = json!({"algoname": "write_las", "output": name, "filter": ["Z > 1e6"]});
        let (out, done) = write(&files, &json!([stage]));
        assert_eq!(done.points, [Some(vec![0])]);
        let file = open(&out.read(name));
        assert_eq!(file.point_count(), 0);
        assert_eq!(file.header().bounds(), [0.0; 6]);
        assert!(file.crs().unwrap().is_some());
    }
    let stage = json!({"algoname": "write_las", "output": "*_out.las", "filter": ["Z > 1e6"]});
    let (out, _) = write(&files, &json!([stage]));
    assert_eq!(out.names(), [""; 0]);

    let stop = json!({"algoname": "stop_if", "condition": "outside_bbox",
        "xmin": 0, "ymin": 0, "xmax": 1, "ymax": 1});
    let (out, _) = write(
        &files,
        &json!([stop, {"algoname": "write_las", "output": "a.las"}]),
    );
    assert_eq!(out.names(), [""; 0]);
}

/// A `.lax` index beside a file that was replaced is told of (D206), and stays.
#[test]
fn an_index_that_is_left() {
    for name in ["Example.las", "*.las"] {
        let out = Dir::new();
        std::fs::write(out.0.join("Example.lax"), "old").unwrap();
        let stages = json!([{"algoname": "write_las", "output": name}]);
        let document = document(&[data("lasr/Example.las")], &stages, &out);
        let done = run(&document, How::default()).unwrap();
        assert_eq!(done.warnings.len(), 1, "{:?}", done.warnings);
        for part in ["Example.lax", "Example.las", "other points"] {
            assert!(done.warnings[0].contains(part), "{:?}", done.warnings);
        }
        assert_eq!(out.read("Example.lax"), b"old");
    }
}
