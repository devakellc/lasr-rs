//! What is decided before a point is read.

use lasrust_core::cloud::GpsTimeType;
use lasrust_engine::runner::WAITING_MEMORY;
use lasrust_engine::write_las::LasMemory;
use lasrust_io::las::{MAX_DESCRIPTORS, Selection};
use serde_json::{Value, json};

use super::engine::{On, on_engine};
use super::golden;
use super::random::{made, open};
use super::run::{Dir, Done, How, planned, run};

pub fn data(name: &str) -> String {
    let path = golden::path(&format!("tests/data/{name}"));
    path.to_str().unwrap().to_owned()
}

/// A pipeline over files: the stages after the reader, whose outputs are in
/// `out`.
pub fn document(files: &[String], stages: &Value, out: &Dir) -> Value {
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

pub fn try_write(files: &[String], stages: &Value) -> Result<(Dir, Done), String> {
    let out = Dir::new();
    let done = run(&document(files, stages, &out), How::default());
    if done.is_err() {
        assert_eq!(out.names(), [""; 0], "nothing is there after a refusal");
    }
    Ok((out, done?))
}

pub fn write(files: &[String], stages: &Value) -> (Dir, Done) {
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

/// The bytes of the GPS times of a file.
fn times(data: &[u8]) -> Vec<u8> {
    let file = open(data);
    let cloud = file.read(0..file.point_count(), &file.select(&Selection::all()));
    let cloud = cloud.unwrap();
    let all = cloud.schema().attributes();
    let at = all.iter().position(|a| a.name() == "gpstime").unwrap();
    cloud.columns()[at].as_bytes().to_vec()
}

/// `gps_time_type` (D140): what the user says of the times stands in the header,
/// whatever the source says, and the times stay.
#[test]
fn stated_gps_times() {
    let names = ["week", "adjusted"];
    let files = names.map(|n| data(&format!("synthetic/gps/{n}.las")));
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

/// The option takes sources of both encodings into one file, in either order and
/// of one chunk or more, with the bit that is stated (D140).
#[test]
fn a_stated_encoding_of_sources_of_both() {
    let [week, adjusted] = ["week", "adjusted"].map(|n| data(&format!("synthetic/gps/{n}.las")));
    for files in [[week.clone(), adjusted.clone()], [adjusted, week]] {
        for (stated, name) in [
            (GpsTimeType::Week, "week"),
            (GpsTimeType::AdjustedStandard, "adjusted"),
        ] {
            for chunk in [0, 1_000_000] {
                let stage = json!([{"algoname": "write_las", "output": "a.las",
                    "gps_time_type": name}]);
                let out = Dir::new();
                let mut document = document(&files, &stage, &out);
                document["pipeline"][0]["chunk"] = json!(chunk);
                let done = run(&document, How::default()).unwrap();
                assert_eq!((done.error, done.warnings), (None, vec![]));
                let written = out.read("a.las");
                assert_eq!(encoding(&written), stated);
                let sources = files.iter().map(|f| times(&std::fs::read(f).unwrap()));
                assert_eq!(times(&written), sources.collect::<Vec<_>>().concat());
            }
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

    // Nor does a raster give every point one: without a value it keeps its own (ST-13).
    // The other operators delete such a point, so that no time of a source is left.
    for operator in ["=", "-", "+"] {
        let stages = json!([
            {"algoname": "rasterize", "uid": "r", "res": 5, "method": "max"},
            {"algoname": "transform_with", "connect": "r", "operator": operator,
                "store_in_attribute": "gpstime"},
            {"algoname": "write_las", "output": "a.las"}
        ]);
        let out = Dir::new();
        let on = On {
            any_mode: true,
            ..On::default()
        };
        let done = on_engine(&document(&files, &stages, &out), on);
        match operator {
            "=" => {
                let error = done.unwrap_err();
                assert!(error.contains("GPS times of two encodings"), "{error}");
            }
            _ => {
                assert!(done.unwrap().ended.error.is_none(), "{operator}");
                let encoding = encoding(&out.read("a.las"));
                assert_eq!(encoding, GpsTimeType::AdjustedStandard, "{operator}");
            }
        }
    }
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
    assert!(done.warnings.len() <= 2, "{:?}", done.warnings);

    let dir = Dir::new();
    let copies = ["a", "b", "c"].map(|n| dir.text(&format!("{n}.las")));
    for copy in &copies {
        std::fs::copy(data("synthetic/formats/las1.2_pdrf3.las"), copy).unwrap();
    }
    let stages = json!([{"algoname": "write_las", "output": "*_out.las", "version": 2, "pdrf": 1}]);
    let (_, done) = write(&copies, &stages);
    assert_eq!(done.warnings.len(), 1, "{:?}", done.warnings);
    assert!(done.warnings[0].contains("not written"));
}

/// Ten points with more extra-bytes descriptors than are read (D166).
fn with_many_descriptors() -> Vec<u8> {
    let names: Vec<String> = (0..=MAX_DESCRIPTORS).map(|i| format!("a{i:05}")).collect();
    with_descriptors(&names)
}

/// Ten points with extra bytes of these names, of a byte each, all with a minimum
/// and a maximum.
fn with_descriptors<N: AsRef<str>>(names: &[N]) -> Vec<u8> {
    const OF_A_RECORD: usize = 341;
    let count = names.len();
    let source = std::fs::read(data("synthetic/formats/las1.2_pdrf0.las")).unwrap();
    let short = |at: usize| usize::from(u16::from_le_bytes([source[at], source[at + 1]]));
    let (start, length) = (short(96), short(105));
    let mut records = Vec::new();
    for some in names.chunks(OF_A_RECORD) {
        let mut header = [0; 54];
        header[2..11].copy_from_slice(b"LASF_Spec");
        header[18] = 4;
        header[20..22].copy_from_slice(&(192 * some.len() as u16).to_le_bytes());
        records.extend(header);
        for name in some {
            let mut descriptor = [0; 192];
            (descriptor[2], descriptor[3]) = (1, 0b110);
            let name = name.as_ref().as_bytes();
            descriptor[4..4 + name.len()].copy_from_slice(name);
            descriptor[88] = 200;
            records.extend(descriptor);
        }
    }
    let mut out = source[..start].to_vec();
    out[96..100].copy_from_slice(&((start + records.len()) as u32).to_le_bytes());
    let number = short(100) + count.div_ceil(OF_A_RECORD);
    out[100..104].copy_from_slice(&(number as u32).to_le_bytes());
    out[105..107].copy_from_slice(&((length + count) as u16).to_le_bytes());
    out[107..111].copy_from_slice(&10u32.to_le_bytes());
    out.extend(records);
    for point in source[start..].chunks(length).take(10) {
        out.extend(point);
        out.extend(vec![9; count]);
    }
    out
}

/// The descriptors of a source are copied when not all were read: the minimum and
/// the maximum hold until a stage writes the values (IO-23).
#[test]
fn a_changed_attribute_loses_its_range() {
    let dir = Dir::new();
    std::fs::write(dir.0.join("in.las"), with_many_descriptors()).unwrap();
    let edit = json!({"algoname": "edit_attribute", "attribute": "a00001", "value": 7});
    let (out, _) = write(
        &[dir.text("in.las")],
        &json!([{"algoname": "write_las", "output": "a.las"}, edit,
            {"algoname": "write_las", "output": "b.las"}]),
    );
    for (file, expected) in [("a.las", [0b110; 3]), ("b.las", [0b110, 0, 0b110])] {
        let written = out.read(file);
        let last = format!("a{MAX_DESCRIPTORS:05}");
        let found = ["a00000", "a00001", &last].map(|name| {
            let mut all = written.windows(6);
            let at = all.position(|w| w == name.as_bytes()).unwrap();
            // The options lie before the name.
            written[at - 1] & 0b111
        });
        assert_eq!(found, expected, "{file}");
    }
}

/// What the plan of a pipeline that writes a file warns of.
fn told(files: &[String], stages: &Value, dir: &Dir) -> Result<Vec<String>, String> {
    let mut stages = stages.clone();
    let writer = json!({"algoname": "write_las", "output": "a.las"});
    stages.as_array_mut().unwrap().push(writer);
    planned(&document(files, &stages, dir), |_, reads, _| {
        Ok(reads.warnings().iter().map(ToString::to_string).collect())
    })
}

/// The hint for a name that extra bytes of a source have, and that they are not carried
/// under, is the name that they are carried under, never the standard attribute that it
/// is short for: with that the wrong one would be removed (ST-6, DM-3).
#[test]
fn a_name_that_extra_bytes_have_in_their_file() {
    let dir = Dir::new();
    std::fs::write(dir.0.join("in.las"), with_descriptors(&["h", "class", "i"])).unwrap();
    std::fs::write(dir.0.join("b.las"), with_descriptors(&["class"])).unwrap();
    let one = [dir.text("in.las")];
    let plain = data("synthetic/formats/las1.2_pdrf1.las");
    for (stage, key) in [("remove_attributes", "names"), ("keep_attributes", "keep")] {
        let of = |files: &[String], names: &[&str]| {
            let told = told(files, &json!([{"algoname": stage, key: names}]), &dir).unwrap();
            told.iter().find(|w| w.contains("have no")).cloned()
        };
        let found = of(&one, &["class", "i"]).unwrap();
        let expected = "'class' (write 'extrabytes_1' if that is meant), 'i' (write \
                        'extrabytes_2' if that is meant); they";
        assert!(found.contains(expected), "{found}");
        // What it says to write is right.
        assert_eq!(of(&one, &["extrabytes_1", "extrabytes_2"]), None);
        // Also when a source before it has none.
        let found = of(&[plain.clone(), one[0].clone()], &["class"]).unwrap();
        assert!(found.contains("(write 'extrabytes_1' if"), "{found}");
        let found = of(&[one[0].clone(), dir.text("b.las")], &["class"]).unwrap();
        let expected = "(write 'extrabytes_1' or 'extrabytes_0' if that is meant)";
        assert!(found.contains(expected), "{found}");
        // Named beside it, or gone before, it is no hint, and nor is another.
        let found = of(&one, &["class", "extrabytes_1"]).unwrap();
        assert!(found.contains("'class'; it is ignored"), "{found}");
    }
    let remove = |name: &str| json!({"algoname": "remove_attributes", "names": [name]});
    let stages = json!([remove("extrabytes_1"), remove("class")]);
    let found = told(&one, &stages, &dir).unwrap();
    let last = found.last().unwrap();
    assert!(last.contains("'class'; it is ignored"), "{found:?}");
}

/// A name that may be one of the descriptors that were not read is refused (D210), and
/// one that can be none of them told (ST-6).
#[test]
fn a_name_that_may_not_have_been_read() {
    let dir = Dir::new();
    std::fs::write(dir.0.join("in.las"), with_many_descriptors()).unwrap();
    let of = |name: &str| {
        let stage = json!({"algoname": "remove_attributes", "names": [name]});
        told(&[dir.text("in.las")], &json!([stage]), &dir)
    };
    let error = of("foo").unwrap_err();
    assert!(
        error.contains("'foo'") && error.contains("left out"),
        "{error}"
    );
    let told = of("NIR").unwrap();
    assert!(
        told.len() == 1 && told[0].contains("'NIR'; it is ignored"),
        "{told:?}"
    );
    // One of the descriptors may have the name that is short for another attribute.
    let told = of("i").unwrap();
    assert!(told[0].contains("'i'; it is ignored"), "{told:?}");
}

/// The CRS is that of the first source (DM-39), also when a VPC does not say it
/// and no chunk reads that source.
#[test]
fn the_crs_of_a_source_that_is_not_read() {
    let dir = Dir::new();
    let source = std::fs::read(data("lasr/Example.las")).unwrap();
    let bounds = open(&source).header().bounds();
    std::fs::write(dir.0.join("0.las"), &source).unwrap();
    std::fs::write(dir.0.join("1.las"), made(100, 1, [0.0, 0.0])).unwrap();
    let boxes = [
        json!([bounds[0], bounds[1], bounds[3], bounds[4]]),
        json!([0, 0, 100, 100]),
    ];
    let items: Vec<Value> = (boxes.iter().enumerate())
        .map(|(i, bbox)| {
            json!({"type": "Feature", "stac_version": "1.0.0", "id": i.to_string(),
                "assets": {"data": {"href": format!("./{i}.las")}},
                "properties": {"pc:count": 30, "proj:bbox": bbox}})
        })
        .collect();
    let vpc = json!({"type": "FeatureCollection", "features": items});
    std::fs::write(dir.0.join("a.vpc"), vpc.to_string()).unwrap();
    let stages = json!([{"algoname": "write_las", "output": "a.las"}]);
    let mut document = document(&[dir.text("a.vpc")], &stages, &dir);
    for (key, value) in [("xcenter", 50), ("ycenter", 50), ("radius", 40)] {
        document["pipeline"][1][key] = json!([value]);
    }
    let done = run(&document, How::default()).unwrap();
    assert_eq!(done.error, None);
    let file = open(&dir.read("a.las"));
    assert!(file.point_count() > 0);
    let code = |file: &lasrust_io::las::LasFile| file.crs().unwrap().unwrap().info().code;
    assert_eq!(code(&file), code(&open(&source)));
}

/// A neighbour whose points only fill the buffer changes nothing in the file of a
/// source.
#[test]
fn a_neighbour_in_the_buffer() {
    let files =
        ["las1.2_pdrf1", "las1.4_pdrf6"].map(|n| data(&format!("synthetic/formats/{n}.las")));
    let stages = json!([{"algoname": "write_las", "output": "*_out.las"}]);
    let [alone, beside] = [0, 1_000].map(|buffer| {
        let out = Dir::new();
        let mut document = document(&files, &stages, &out);
        document["pipeline"][0]["buffer"] = json!(buffer);
        assert_eq!(run(&document, How::default()).unwrap().error, None);
        out.names()
            .iter()
            .map(|name| out.read(name))
            .collect::<Vec<_>>()
    });
    assert_eq!(alone.len(), 2);
    assert!(alone == beside);
}

/// A merged file that may receive more points than an old version counts is LAS
/// 1.4 (IO-25, D61), by the counts of the catalog: here what a VPC says.
#[test]
fn more_points_than_an_old_version_counts() {
    let dir = Dir::new();
    let mut items = Vec::new();
    for i in 0..2 {
        std::fs::write(dir.0.join(format!("{i}.las")), made(10, i, [0.0, 0.0])).unwrap();
        items.push(
            json!({"type": "Feature", "stac_version": "1.0.0", "id": i.to_string(),
            "assets": {"data": {"href": format!("./{i}.las")}},
            "properties": {"pc:count": 1u64 << 31, "proj:bbox": [0, 0, 100, 100],
                "proj:epsg": 26917}}),
        );
    }
    let vpc = json!({"type": "FeatureCollection", "features": items});
    std::fs::write(dir.0.join("a.vpc"), vpc.to_string()).unwrap();
    for (output, version) in [("all.las", 4), ("*_out.las", 2)] {
        // Described extra bytes would be a reason too.
        let stages = json!([{"algoname": "remove_attributes", "names": ["value"]},
            {"algoname": "write_las", "output": output, "pdrf": 1}]);
        let document = document(&[dir.text("a.vpc")], &stages, &dir);
        let found = planned(&document, |_, reads, outputs| {
            let chunk = reads.chunks().get(0).unwrap();
            let stage = outputs.stages().next().unwrap();
            let own = outputs.of_chunk(reads, stage, &chunk).unwrap();
            let file = outputs.merged(stage).or(own.as_ref()).unwrap();
            Ok(file.plan().version())
        });
        assert_eq!(found, Ok(version), "{output}");
    }
}

/// The memory of the files (EN-23, EN-24): that of encoding for each thread, once
/// for all stages, that of the pieces that wait for each merged file, and that of
/// the points of a chunk that wait: of a run for each thread and one more, or of
/// all that a chunk can have; and the buffer of each file.
#[test]
fn memory() {
    let dir = Dir::new();
    let stages = json!([{"algoname": "write_las", "output": "a.las"},
        {"algoname": "write_las", "output": "b.laz"},
        {"algoname": "write_las", "output": "*_c.las"}]);
    std::fs::write(dir.0.join("in.las"), made(1_000, 1, [0.0, 0.0])).unwrap();
    let document = document(&[dir.text("in.las")], &stages, &dir);
    // Of a stage for one thread, and for eight.
    let of = |place: usize| {
        let found = planned(&document, |_, _, outputs| {
            let stage = outputs.stages().nth(place).unwrap();
            Ok([1, 8].map(|threads| outputs.memory(stage, threads, 1 << 30)))
        });
        found.unwrap()
    };
    let [first, second, own] = [0, 1, 2].map(of);
    let buffer = 1 << 20;
    let merged = WAITING_MEMORY + buffer;
    let encoding = first[0].run - merged;
    // A run of points, of 20 bytes at least, and their records.
    assert!(
        encoding > 2 * 20 * 50_000 && encoding < 50 << 20,
        "{encoding}"
    );
    assert_eq!(first[1].run, 8 * encoding + merged);
    assert_eq!([second[0].run, second[1].run], [merged; 2]);
    assert_eq!([own[0].run, own[1].run], [0; 2]);
    // As columns and as a record: 1,000 points are all that there are.
    let point = first[0].point;
    assert!((2 * 20..2 * 60).contains(&point), "{point}");
    assert_eq!(
        first.map(|of| (of.point, of.at_most)),
        [(point, 1_000 * point); 2]
    );
    // The file of a chunk has a buffer beside them, for its records at most, and
    // whatever the points and the threads.
    assert_eq!(
        own.map(|of| (of.point, of.at_most)),
        [(point, 1_000 * point); 2]
    );
    let record = own[0].chunk / 1_000;
    assert!((20..60).contains(&record), "{record}");
    assert_eq!(own.map(|of| of.chunk), [1_000 * record; 2]);
    assert_eq!([first, second].map(|of| of.map(|of| of.chunk)), [[0; 2]; 2]);

    // Of which a VPC says that it has fewer, or many: only the file itself knows.
    for many in [10, 10_000_000] {
        let vpc = json!({"type": "FeatureCollection", "features": [{"type": "Feature",
        "stac_version": "1.0.0", "id": "a", "assets": {"data": {"href": "./in.las"}},
        "properties": {"pc:count": many, "proj:bbox": [0, 0, 100, 100],
            "proj:epsg": 26917}}]});
        std::fs::write(dir.0.join("a.vpc"), vpc.to_string()).unwrap();
        let document = json!({"pipeline": [
        {"algoname": "build_catalog", "files": [dir.text("a.vpc")]},
        {"algoname": "reader"},
        {"algoname": "write_las", "output": dir.text("a.las")},
        {"algoname": "write_las", "output": dir.text("*_a.las")}]});
        planned(&document, |_, _, outputs| {
            for (stage, buffer) in outputs.stages().zip([0, buffer]) {
                let found = [1, 8].map(|threads| outputs.memory(stage, threads, 1 << 30));
                let most = [100_000, 450_000].map(|points| points * point);
                assert_eq!(found.map(|of| of.at_most), most, "{many}");
                assert_eq!(found.map(|of| (of.point, of.chunk)), [(point, buffer); 2]);
            }
            assert_eq!(outputs.memory(9, 8, 1 << 30), LasMemory::default());
            Ok(())
        })
        .unwrap();
    }
}

/// A LAS file with other scales and offsets of its coordinates, whose header
/// says the bounds of what its points then are.
fn placed(scale: f64, offset: [f64; 3]) -> Vec<u8> {
    let mut bytes = made(50, 1, [0.0, 0.0]);
    let bounds = open(&bytes).header().bounds();
    for axis in 0..3 {
        let old = [bounds[axis + 3], bounds[axis]];
        bytes[131 + 8 * axis..][..8].copy_from_slice(&scale.to_le_bytes());
        bytes[155 + 8 * axis..][..8].copy_from_slice(&offset[axis].to_le_bytes());
        for (i, edge) in old.into_iter().enumerate() {
            let edge = edge / 0.01 * scale + offset[axis];
            bytes[179 + 16 * axis + 8 * i..][..8].copy_from_slice(&edge.to_le_bytes());
        }
    }
    bytes
}

/// A source that lies beyond the coordinates that the first one's scale can hold
/// is refused before a point is read (DM-14, EN-10), with what to do, and is
/// written when it comes first.
#[test]
fn a_source_too_far_for_the_first_scale() {
    let dir = Dir::new();
    let far = |axis: usize| {
        let mut offset = [0.0; 3];
        offset[axis] = 500.0;
        placed(0.01, offset)
    };
    std::fs::write(dir.0.join("fine.las"), placed(1e-7, [0.0; 3])).unwrap();
    let write_las = |output: &str| json!([{"algoname": "write_las", "output": output}]);
    for (axis, name) in ["X", "Y", "Z"].into_iter().enumerate() {
        std::fs::write(dir.0.join("far.las"), far(axis)).unwrap();
        let files = ["fine.las", "far.las"].map(|n| dir.text(n));
        for chunk in [0, 10_000, 250] {
            if (name, chunk) == ("Y", 250) {
                // The squares go from the north: the far file is the first.
                continue;
            }
            let out = Dir::new();
            let mut document = document(&files, &write_las("a.las"), &out);
            document["pipeline"][0]["chunk"] = json!(chunk);
            let error = run(&document, How::default()).unwrap_err();
            let axis = format!("its {name} has the scale 0.0000001");
            for part in [
                "stage 3, 'write_las'",
                "far.las",
                "fine.las",
                &axis,
                "coarser scale first",
            ] {
                assert!(error.contains(part), "{part}: {error}");
            }
            assert_eq!(out.names(), [""; 0]);
        }
        let [fine, far] = files;
        write(&[far.clone(), fine.clone()], &write_las("a.las"));
        write(&[fine, far], &write_las("*_out.las"));
    }

    // In a file by chunk that reads both, and in one of a source alone when the
    // run also writes a merged file, in whose schema all is read.
    std::fs::write(dir.0.join("far.las"), far(0)).unwrap();
    let files = ["fine.las", "far.las"].map(|n| dir.text(n));
    let own = json!({"algoname": "write_las", "output": "*_out.las"});
    let out = Dir::new();
    let mut squares = document(&files, &json!([own]), &out);
    squares["pipeline"][0]["chunk"] = json!(10_000);
    let merged = json!({"algoname": "write_las", "output": "a.las"});
    for document in [squares, document(&files, &json!([own, merged]), &out)] {
        let error = run(&document, How::default()).unwrap_err();
        assert!(error.contains("coarser scale first"), "{error}");
        assert_eq!(out.names(), [""; 0]);
    }

    // Without a file too: the points of a chunk have one scale.
    let count = json!({"algoname": "summarise"});
    let mut read_alone = document(&files, &json!([count]), &out);
    read_alone["pipeline"][0]["chunk"] = json!(10_000);
    let error = on_engine(&read_alone, On::default()).unwrap_err();
    for part in ["the chunk ", "far.las", "fine.las", "coarser scale first"] {
        assert!(error.contains(part), "{part}: {error}");
    }

    // One that a query leaves out, or takes a part of, is not refused for it.
    std::fs::write(dir.0.join("far.las"), far(0)).unwrap();
    let files = ["fine.las", "far.las"].map(|n| dir.text(n));
    let out = Dir::new();
    let mut document = document(&files, &write_las("a.las"), &out);
    // The second disc lies in the corner of the box, and has no point.
    let corner = open(&far(0)).header().bounds();
    document["pipeline"][1]["xcenter"] = json!([0, corner[0] + 0.05]);
    document["pipeline"][1]["ycenter"] = json!([0, corner[1] + 0.05]);
    document["pipeline"][1]["radius"] = json!([50, 0.05]);
    let done = run(&document, How::default()).unwrap();
    assert_eq!(done.error, None);

    // A header that is wrong is found while the points are read, by the same
    // numbers.
    let mut wrong = placed(0.01, [500.0, 0.0, 0.0]);
    wrong[187..195].copy_from_slice(&0f64.to_le_bytes());
    std::fs::write(dir.0.join("far.las"), wrong).unwrap();
    let error = write_failed(&files, &write_las("a.las"));
    assert!(
        error.contains("far.las") && error.contains("X coordinate"),
        "{error}"
    );
}

/// A source below what the first one's scale can hold, as one beyond it.
#[test]
fn a_source_too_low_for_the_first_scale() {
    let dir = Dir::new();
    std::fs::write(dir.0.join("fine.las"), placed(1e-7, [0.0; 3])).unwrap();
    let files = ["fine.las", "far.las"].map(|n| dir.text(n));
    for axis in 0..3 {
        let mut offset = [0.0; 3];
        offset[axis] = -500.0;
        std::fs::write(&files[1], placed(0.01, offset)).unwrap();
        let document = document(
            &files,
            &json!([{"algoname": "write_las", "output": "a.las"}]),
            &dir,
        );
        let error = run(&document, How::default()).unwrap_err();
        assert!(error.contains("coarser scale first"), "{error}");
    }
}

/// A box in which the points of its own source cannot lie refuses nothing: the
/// points are where they are.
#[test]
fn a_wrong_box_does_not_make_a_source_far() {
    let dir = Dir::new();
    std::fs::write(dir.0.join("in.las"), made(50, 1, [0.0, 0.0])).unwrap();
    let boxed = |z: Option<[f64; 2]>, offset: f64| {
        let mut bytes = placed(0.01, [0.0, offset, 1.0]);
        match z {
            // The highest is before the lowest.
            Some([low, high]) => {
                bytes[211..219].copy_from_slice(&high.to_le_bytes());
                bytes[219..227].copy_from_slice(&low.to_le_bytes());
            }
            None => bytes[179..227].fill(0),
        }
        bytes
    };
    let max = f64::MAX;
    // The first with a scale of 0.01 around 30,000,000: 0 is not within.
    let north = 30_000_000.0;
    std::fs::write(dir.0.join("north.las"), placed(0.01, [0.0, north, 0.0])).unwrap();
    for (first, wrong) in [
        ("in.las", boxed(Some([max, -max]), 0.0)),
        ("in.las", boxed(Some([1e9, 1e9]), 0.0)),
        ("north.las", boxed(None, north)),
    ] {
        std::fs::write(dir.0.join("wrong.las"), wrong).unwrap();
        let files = [first, "wrong.las"].map(|n| dir.text(n));
        let stages = json!([{"algoname": "write_las", "output": "a.las"}]);
        let done = run(&document(&files, &stages, &dir), How::default()).unwrap();
        assert_eq!((done.error, done.points), (None, vec![100]), "{first}");
        std::fs::remove_file(dir.0.join("a.las")).unwrap();
    }
}

/// What says nothing of the points refuses nothing: a box that lies beyond by no more
/// than its decimals, a file without points, and points that `head` drops before they
/// are converted.
#[test]
fn a_source_that_is_far_by_its_header_alone() {
    let dir = Dir::new();
    std::fs::write(dir.0.join("fine.las"), placed(1e-7, [0.0; 3])).unwrap();
    let files = ["fine.las", "far.las"].map(|n| dir.text(n));
    // The points of the first end at 214.7483647.
    let mut near = placed(0.01, [100.0, 0.0, 0.0]);
    for edge in [179, 187] {
        near[edge..edge + 8].copy_from_slice(&214.7485f64.to_le_bytes());
    }
    let far = placed(0.01, [500.0, 0.0, 0.0]);
    let mut empty = far.clone();
    let points = u32::from_le_bytes(far[96..100].try_into().unwrap()) as usize;
    empty.truncate(points);
    // The count, and those by return.
    empty[107..131].fill(0);
    for (second, head, count) in [(near, false, 100), (empty, false, 50), (far, true, 50)] {
        std::fs::write(&files[1], second).unwrap();
        // By file, where each would have a chunk, `head` counts for each.
        for (output, chunk) in [("a.las", 10_000), ("*_a.las", 10_000), ("a.las", 0)] {
            if head && chunk == 0 {
                continue;
            }
            let out = Dir::new();
            let stages = json!([{"algoname": "write_las", "output": output}]);
            let mut document = document(&files, &stages, &out);
            document["pipeline"][0]["chunk"] = json!(chunk);
            if head {
                document["pipeline"][1]["filter"] = json!(["head 50"]);
            }
            let done = run(&document, How::default()).unwrap();
            assert_eq!((done.error, done.points), (None, vec![count]), "{output}");
        }
    }
}

/// A chunk that reads a part of a source is not refused for the whole, whose box says
/// nothing of the part.
#[test]
fn a_source_too_far_that_a_chunk_reads_in_part() {
    let dir = Dir::new();
    // Its points are at Z 500 and more, and none is in the strip that is read.
    let far = placed(0.01, [0.0, 0.0, 500.0]);
    let cloud = open(&far);
    let cloud = cloud.read(0..50, &cloud.select(&Selection::all())).unwrap();
    let mut x: Vec<i32> = cloud.x().to_vec();
    x.sort_unstable();
    let gap = x.windows(2).max_by_key(|w| w[1] - w[0]).unwrap();
    std::fs::write(dir.0.join("far.las"), &far).unwrap();
    let files = ["fine.las", "far.las"].map(|n| dir.text(n));
    let low = f64::from(gap[0]) * 0.01 + 0.005;
    let high = f64::from(gap[1]) * 0.01 - 0.005;
    // The first source lies in the strip.
    let within = placed(1e-7, [low + 0.001, 50.0, 0.0]);
    std::fs::write(dir.0.join("fine.las"), within).unwrap();
    let own = json!([{"algoname": "write_las", "output": "*_a.las"}]);
    let mut document = document(&files, &own, &dir);
    for (axis, [from, to]) in [("x", [low, high]), ("y", [-1.0, 101.0])] {
        document["pipeline"][1][format!("{axis}min")] = json!([from]);
        document["pipeline"][1][format!("{axis}max")] = json!([to]);
    }
    let done = run(&document, How::default()).unwrap();
    assert_eq!((done.error, done.points), (None, vec![50]));
}

/// As above for a run of many chunks, of which none reads the whole source, but
/// all do together; not when some are stopped before the stage.
#[test]
fn a_source_too_far_that_is_cut() {
    let dir = Dir::new();
    std::fs::write(dir.0.join("north.las"), placed(1e-7, [0.0, 100.0, 0.0])).unwrap();
    std::fs::write(dir.0.join("far.las"), placed(0.01, [500.0, 0.0, 0.0])).unwrap();
    let files = ["north.las", "far.las"].map(|n| dir.text(n));
    let out = Dir::new();
    let stages = json!([{"algoname": "write_las", "output": "a.las"}]);
    let mut document = document(&files, &stages, &out);
    document["pipeline"][0]["chunk"] = json!(30);
    let error = run(&document, How::default()).unwrap_err();
    assert!(error.contains("coarser scale first"), "{error}");

    // Only the square around the points of the first comes to the stage, in which
    // the other has none.
    let far = placed(0.01, [0.0, 0.0, 500.0]);
    let cloud = open(&far);
    let cloud = cloud.read(0..50, &cloud.select(&Selection::all())).unwrap();
    let points: Vec<_> = cloud.x().iter().zip(cloud.y()).collect();
    let near = |a: i32, b: i32| (a - b * 100).abs() < 210;
    let (x, y) = (12..90)
        .flat_map(|x| (12..90).map(move |y| (x, y)))
        .find(|&(x, y)| !points.iter().any(|(a, b)| near(**a, x) && near(**b, y)))
        .unwrap();
    std::fs::write(&files[0], placed(1e-7, [f64::from(x), f64::from(y), 0.0])).unwrap();
    std::fs::write(&files[1], far).unwrap();
    document["pipeline"][0]["chunk"] = json!(2);
    let stop = json!({"algoname": "stop_if", "condition": "outside_bbox",
        "xmin": x, "ymin": y, "xmax": f64::from(x) + 0.001, "ymax": f64::from(y) + 0.001});
    document["pipeline"].as_array_mut().unwrap().insert(1, stop);
    let done = run(&document, How::default()).unwrap();
    assert_eq!(done.error, None);
    assert_eq!(done.points, [50]);
}

/// The error of a run that is not refused.
fn write_failed(files: &[String], stages: &Value) -> String {
    try_write(files, stages).unwrap().1.error.unwrap()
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
    assert_eq!(done.points, [file.point_count()]);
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
    assert_eq!(done.points, [500, kept]);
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
        assert_eq!(done.points, [0]);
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
