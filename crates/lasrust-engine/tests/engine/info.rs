//! `info` (ST-2) and `nothing` (ST-1): the texts, and how often they are printed.

use std::sync::Mutex;

use lasrust_core::PointCloud;
use lasrust_engine::engine::{Engine, Message, Own, Points, StageChunk};
use lasrust_engine::plan;
use lasrust_engine::reads::{Mode, ReadPlan, ReadSettings};
use lasrust_engine::runner::Error;
use serde_json::{Value, json};

use super::golden;
use super::made::{Dir, Input, data, no_files, pool, run, tiles};

/// The texts that a run prints, in their order.
fn texts(plan: &ReadPlan<'_>, threads: usize) -> Vec<String> {
    let texts = Mutex::new(Vec::new());
    let tell = |message: Message<'_>| {
        if let Message::Text(text) = message {
            texts.lock().unwrap().push(text.to_owned());
        }
    };
    let (pool, files) = (pool(threads), no_files());
    let engine = Engine::new(plan).unwrap();
    let ended = run(engine, &pool, &files, |settings| settings.tell = &tell);
    assert!(ended.message.is_none(), "{:?}", ended.message);
    texts.into_inner().unwrap()
}

/// The texts of a pipeline over files of the repository.
fn info(files: &[&str], catalog: &Value, stages: &Value) -> Vec<String> {
    let files: Vec<String> = files.iter().map(|name| data(name)).collect();
    let input = Input::new(&files, catalog, stages);
    texts(&input.plan(), 2)
}

fn one(file: &str, stages: &Value) -> String {
    let mut all = info(&[file], &json!({}), stages);
    assert_eq!(all.len(), 1);
    all.remove(0)
}

fn just_info() -> Value {
    json!([{"algoname": "info"}])
}

/// What follows the name of a line of the header.
fn header<'t>(text: &'t str, name: &str) -> &'t str {
    let mut lines = text.lines().filter_map(|line| line.split_once(':'));
    let found = lines.find(|(start, _)| start.trim_end() == name);
    found
        .unwrap_or_else(|| panic!("no {name}: {text}"))
        .1
        .trim()
}

/// The names and the types of the attributes.
fn attributes(text: &str) -> Vec<(&str, &str)> {
    let lines = text.lines().filter_map(|line| line.strip_prefix(" Name: "));
    lines
        .map(|line| {
            let mut parts = line.split('|').map(str::trim);
            (parts.next().unwrap(), parts.next().unwrap())
        })
        .collect()
}

/// `info_example`: the text of lasR but for its internal `flags`, which counts among
/// its attributes and stands beside a byte for the flags of the file (V275), the type
/// of `PointSourceID` (V15), and the words of the descriptions, which are of this
/// engine (ST-2).
#[test]
fn the_text_is_that_of_lasr_but_for_what_is_named() {
    let case = std::fs::read_to_string(golden::path("tests/corpus/info_example.json"));
    let folder = data("").replace('\\', "/");
    let case = case
        .unwrap()
        .replace("@TESTDATA@", folder.trim_end_matches('/'));
    let [ours] = &texts(&Input::of(case.as_bytes()).plan(), 2)[..] else {
        panic!("one text")
    };
    assert_eq!(*ours, one("lasr/Example.las", &just_info()));
    let lasr = std::fs::read_to_string(golden::path("tests/golden/info_example/stdout.txt"));
    let lasr = lasr.unwrap();
    let head = |text: &str| -> Vec<String> {
        let lines = text
            .lines()
            .take_while(|line| !line.contains("attributes |"));
        lines.map(|line| line.trim_end().to_owned()).collect()
    };
    let (found, mut expected) = (head(ours), head(&lasr));
    assert_eq!(expected[1], "Size         : 930.00 B");
    expected[1] = "Size         : 900.00 B".into();
    assert_eq!(found, expected);
    assert!(lasr.contains("17 attributes | 31 bytes"));
    assert!(ours.contains("\n16 attributes | 30 bytes per point\n"));

    let mut expected = attributes(&lasr);
    assert_eq!(expected.remove(0), ("flags", "uchar"));
    let id = expected
        .iter_mut()
        .find(|(name, _)| *name == "PointSourceID");
    let id = id.unwrap();
    assert_eq!(id.1, "short");
    id.1 = "ushort";
    assert_eq!(attributes(ours), expected);
    assert!(ours.lines().all(|line| line == line.trim_end()));
}

/// The schema is that of the source with what the stages before did to it, though the
/// run decodes hardly any of it.
#[test]
fn the_schema_is_that_of_the_source_at_the_place_of_the_stage() {
    let stages = json!([
        {"algoname": "info"},
        {"algoname": "remove_attributes", "names": ["Intensity", "Withheld"]},
        {"algoname": "add_rgb"},
        {"algoname": "add_attribute", "name": "h", "description": "of a tree\u{1b}[31m",
         "data_type": "float", "scale": 1.0, "offset": 0.0},
        {"algoname": "info"},
        {"algoname": "filter"},
        {"algoname": "remove_attributes", "keep": ["gpstime"]},
        {"algoname": "info"},
    ]);
    let texts = info(&["lasr/Example.las"], &json!({}), &stages);
    let all = texts
        .iter()
        .map(|text| attributes(text))
        .collect::<Vec<_>>();
    assert_eq!(all[0], attributes(&one("lasr/Example.las", &just_info())));
    let mut expected = all[0].clone();
    expected.retain(|(name, _)| !["Intensity", "Withheld"].contains(name));
    let flags = expected
        .iter()
        .position(|(_, kind)| *kind == "bit")
        .unwrap();
    let new = [
        ("R", "ushort"),
        ("G", "ushort"),
        ("B", "ushort"),
        ("h", "float"),
    ];
    expected.splice(flags..flags, new);
    assert_eq!(all[1], expected);
    assert!(
        texts[1].contains(r"Desc: of a tree\u{1b}[31m"),
        "{}",
        texts[1]
    );
    // Also where no point is left.
    let coordinates = ["X", "Y", "Z"].map(|name| (name, "int"));
    assert_eq!(all[2][..3], coordinates);
    assert_eq!(all[2][3..], [("gpstime", "double")]);
    // A point has 20 bytes and its flags.
    assert_eq!(header(&texts[2], "Size"), "630.00 B");
    // The rest is of the source.
    assert_eq!(header(&texts[2], "Points"), "30.00");
}

/// Of each chunk in the order of the chunks, whatever the threads.
#[test]
fn every_chunk_has_its_text() {
    let input = Input::new(
        &tiles(),
        &json!({"chunk": 10.0, "buffer": 5.0}),
        &json!([
        {"algoname": "info"}, {"algoname": "summarise"}]),
    );
    let plan = input.plan();
    let first = texts(&plan, 1);
    assert!(plan.chunks().len() > 20);
    assert_eq!(first.len(), plan.chunks().len());
    assert_eq!(texts(&plan, 8), first);
    // Of the first source that it owns points of.
    let extents: Vec<&str> = first.iter().map(|text| header(text, "Extent")).collect();
    let by_file = info(
        &[
            "synthetic/edges/tiles/west.las",
            "synthetic/edges/tiles/east.las",
        ],
        &json!({}),
        &just_info(),
    );
    let [west, east] = &by_file[..] else {
        panic!("{by_file:?}")
    };
    let (west, east) = (header(west, "Extent"), header(east, "Extent"));
    assert_ne!(west, east);
    for (chunk, extent) in plan.chunks().iter().zip(extents) {
        let sources = chunk.sources();
        // One that owns no point reads some for its buffer.
        let first = sources
            .iter()
            .find(|source| source.core)
            .unwrap_or(&sources[0]);
        assert_eq!(extent, [west, east][first.index], "{}", chunk.name());
    }
}

/// EN-12, D208: once for the pieces of a chunk, which `info` lets be cut, also when the
/// first piece fails.
#[test]
fn the_pieces_of_a_chunk_have_one_text() {
    let files = [
        "synthetic/pdrf6/dataset.copc.laz",
        "synthetic/edges/scales/fine.copc.laz",
    ];
    let files = files.map(data);
    let stages = json!([
        {"algoname": "filter", "filter": ["Z < -1000"]},
        {"algoname": "nothing", "read": true},
        {"algoname": "info"},
    ]);
    let input = Input::new(&files, &json!({}), &stages);
    let mut settings = ReadSettings::default();
    settings.split.target = 20;
    let plan = ReadPlan::new(
        &input.pipeline,
        &input.catalog,
        &input.sources,
        settings,
        &[],
    );
    let plan = plan.unwrap();
    assert_eq!(plan.mode(), Mode::Loaded);
    let pieces = |index| {
        let of = |chunk: &plan::Chunk| chunk.index() == index && chunk.piece().is_some();
        plan.chunks().iter().filter(of).count()
    };
    assert!(
        pieces(0) > 1 && pieces(1) > 1,
        "{} {}",
        pieces(0),
        pieces(1)
    );
    let whole = texts(&plan, 8);
    assert_eq!(whole.len(), 2);
    assert_ne!(whole[0], whole[1]);

    let told = Mutex::new(Vec::new());
    let tell = |message: Message<'_>| {
        if let Message::Text(text) = message {
            told.lock().unwrap().push(text.to_owned());
        }
    };
    let engine = Engine::with(&plan, |setup| {
        (setup.index() == 1).then(|| {
            Own::new(Points(
                |chunk: &StageChunk<'_>, _: &mut PointCloud| match chunk.plan().place() {
                    0 => Err(Error::Stage("it fails".into())),
                    _ => Ok(()),
                },
            ))
        })
    });
    let (pool, files) = (pool(2), no_files());
    let ended = run(engine.unwrap(), &pool, &files, |settings| {
        settings.keep_going = true;
        settings.tell = &tell;
    });
    assert_eq!(ended.failed.len(), 1);
    assert_eq!(*told.lock().unwrap(), whole);
}

/// EN-47.
#[test]
fn a_chunk_that_is_stopped_has_none() {
    let stop = json!({"algoname": "stop_if", "condition": "chunk_id_below", "index": 2});
    let files = [
        "synthetic/edges/tiles/west.las",
        "synthetic/edges/tiles/east.las",
    ];
    let all = info(&files, &json!({}), &just_info());
    let last = info(&files, &json!({}), &json!([stop, {"algoname": "info"}]));
    assert_eq!(last, all[1..]);
    let first = info(&files, &json!({}), &json!([{"algoname": "info"}, stop]));
    assert_eq!(first, all);
}

/// DM-37, DM-39, DM-40, and an `info` before the reader (V147).
#[test]
fn the_crs_is_that_of_the_place_of_the_stage() {
    let name = |text: &String| header(text, "Coord. ref.").to_owned();
    let of = |file: &str| name(&one(&format!("synthetic/crs/{file}.las"), &just_info()));
    assert_eq!(of("none"), "none");
    assert_eq!(of("wkt2_compound"), "NAD83 / UTM zone 17N + NAVD88 height");
    assert_eq!(of("geotiff_projected"), "NAD83 / UTM zone 17N");
    // No WKT is known of these: the codes, or nothing.
    assert_eq!(of("geotiff_projected_vertical"), "EPSG:26917 + EPSG:5703");
    assert_eq!(of("geotiff_user_defined"), "not known");

    let text = json!({"pipeline": [
        {"algoname": "build_catalog", "files": [data("lasr/Example.las")]},
        {"algoname": "info"},
        {"algoname": "set_crs", "epsg": 2263},
        {"algoname": "reader"},
        {"algoname": "info"},
    ]});
    let input = Input::of(text.to_string().as_bytes());
    let texts = texts(&input.plan(), 1);
    assert_eq!(name(&texts[0]), "NAD83 / UTM zone 17N");
    assert_eq!(header(&texts[0], "Area"), "15.2 m²");
    assert_eq!(name(&texts[1]), "NAD83 / New York Long Island (ftUS)");
    assert_eq!(header(&texts[1], "Density"), "2.0 pts/ft²");
}

/// The depths of a COPC file, of all of its nodes whatever the reader reads (VF-3).
#[test]
fn the_depths_of_a_copc_file() {
    let file = "synthetic/pdrf6/dataset.copc.laz";
    let text = one(file, &just_info());
    let depths = |text: &str| -> Vec<String> {
        let from = text.lines().skip_while(|line| !line.starts_with("COPC"));
        let lines = from.take_while(|line| !line.starts_with("Schema"));
        lines.map(str::to_owned).collect()
    };
    let expected = [
        "COPC structure  : octree with 2 levels",
        "    Level 0: 2914 points in 1 voxels",
        "       - Point spacing: 0.22 m",
        "       - Estimated local density: 2.85 pts/m²",
        "       - Estimated cumulated density: 2.85 pts/m²",
        "    Level 1: 88 points in 4 voxels",
        "       - Point spacing: 0.11 m",
        "       - Estimated local density: 0.09 pts/m²",
        "       - Estimated cumulated density: 2.94 pts/m²",
    ];
    assert_eq!(depths(&text), expected);
    let of_reader = json!({"pipeline": [
        {"algoname": "build_catalog", "files": [data(file)]},
        {"algoname": "reader", "filter": ["-depth 0"]},
        {"algoname": "info"},
        {"algoname": "summarise"},
    ]});
    let input = Input::of(of_reader.to_string().as_bytes());
    assert_eq!(depths(&texts(&input.plan(), 1)[0]), depths(&text));
    let las = one("synthetic/pdrf6/dataset.laz", &just_info());
    assert!(depths(&las).is_empty());
}

/// A dataset says less of itself, and a VPC less than its files, which a run without
/// points opens for `info` alone.
#[test]
fn other_kinds_of_sources() {
    let ept = one("synthetic/pdrf6/ept/ept.json", &just_info());
    assert_eq!(header(&ept, "Source"), "EPT");
    let vpc = info(&["synthetic/edges/tiles.vpc"], &json!({}), &just_info());
    let files = [
        "synthetic/edges/tiles/west.las",
        "synthetic/edges/tiles/east.las",
    ];
    let files = info(&files, &json!({}), &just_info());
    assert_eq!(vpc.len(), 2);
    for (vpc, file) in vpc.iter().zip(&files) {
        for line in ["Source", "Points", "Coord. ref."] {
            assert_eq!(header(vpc, line), header(file, line));
        }
        assert_eq!(attributes(vpc), attributes(file));
    }
}

/// ST-1: `nothing` has the points read when it is told to, without one attribute, and
/// changes none.
#[test]
fn nothing_costs_nothing() {
    for (read, stream) in [(false, false), (true, false), (true, true), (false, true)] {
        let stages = json!([{"algoname": "nothing", "read": read, "stream": stream}]);
        let input = Input::new(&tiles(), &json!({}), &stages);
        let plan = input.plan();
        let expected = match (read, stream) {
            (false, false) => Mode::NoPoints,
            (_, true) => Mode::Streaming,
            (true, false) => Mode::Loaded,
        };
        assert_eq!(plan.mode(), expected);
        let engine = Engine::new(&plan).unwrap();
        let ended = run(engine, &pool(2), &no_files(), |_| {});
        assert!(ended.message.is_none() && ended.results.is_empty());
        let all = input.catalog.point_count().unwrap();
        let points = if read || stream { all } else { 0 };
        let nothing = ended.report.stages.last().unwrap();
        assert_eq!((nothing.points_in, nothing.points_out), (points, points));
    }
}

/// A VPC of two files that gives no CRS, and a pipeline that reads the second alone.
fn second_of_a_vpc(folder: &Dir, first: &str, stages: &[Value]) -> Input {
    let mut vpc = golden::json(&golden::path("tests/data/synthetic/edges/tiles.vpc"));
    let files = [
        (first.to_owned(), [339002.0, 5247999.0, 339016.0, 5248002.0]),
        (
            data("synthetic/crs/none.las"),
            [499990.0, 4399990.0, 500010.0, 4400010.0],
        ),
    ];
    for (k, (file, [x0, y0, x1, y1])) in files.into_iter().enumerate() {
        let feature = &mut vpc["features"][k];
        feature["assets"]["data"]["href"] = json!(file);
        feature["properties"]["proj:bbox"] = json!([x0, y0, 0.0, x1, y1, 1000.0]);
    }
    let path = folder.text("two.vpc");
    std::fs::write(&path, vpc.to_string()).unwrap();
    let mut all = vec![
        json!({"algoname": "build_catalog", "files": [path]}),
        json!({"algoname": "reader", "xmin": [499990], "ymin": [4399990],
               "xmax": [500010], "ymax": [4400010]}),
    ];
    all.extend_from_slice(stages);
    Input::of(json!({ "pipeline": all }).to_string().as_bytes())
}

/// DM-39: the CRS is that of the first source, also where a VPC does not give it and
/// the run reads others alone.
#[test]
fn the_crs_of_a_vpc_is_that_of_its_first_file() {
    let (info, summarise) = (
        json!({"algoname": "info"}),
        json!({"algoname": "summarise"}),
    );
    let folder = Dir::new();
    let of = |stages: &[Value]| second_of_a_vpc(&folder, &data("lasr/Example.las"), stages);
    let summary = |stages: &[Value]| {
        let input = of(stages);
        let plan = input.plan();
        let ended = run(Engine::new(&plan).unwrap(), &pool(1), &no_files(), |_| {});
        assert!(ended.message.is_none(), "{:?}", ended.message);
        lasrust_engine::result::to_json(&ended.results)
    };
    let alone = summary(std::slice::from_ref(&summarise));
    assert!(alone.contains("NAD83 / UTM zone 17N"), "{alone}");
    assert_eq!(summary(&[info.clone(), summarise]), alone);

    // And in the files, of the run and of the chunk.
    for name in ["run.las", "*_chunk.las"] {
        let input = of(&[json!({"algoname": "write_las", "output": folder.text(name)})]);
        let plan = input.plan();
        let ended = run(Engine::new(&plan).unwrap(), &pool(1), &no_files(), |_| {});
        assert!(ended.message.is_none(), "{:?}", ended.message);
    }
    let written = folder.names();
    let written = written.iter().filter(|name| name.ends_with(".las"));
    let written: Vec<_> = written.collect();
    assert_eq!(written.len(), 2);
    for name in written {
        let file = lasrust_io::LocalFile::open(folder.0.join(name)).unwrap();
        let file = lasrust_io::las::LasFile::open(std::sync::Arc::new(file)).unwrap();
        let crs = file.crs().unwrap().unwrap();
        assert_eq!(crs.info().code, Some(26917), "{name}");
    }

    // Also of a run that reads no point.
    let all = texts(&of(&[info]).plan(), 1);
    assert_eq!(all.len(), 1);
    // What a VPC says of a file is what the catalog has of it, as in lasR.
    assert!(header(&all[0], "Extent").starts_with("499990.00 "));
    assert_eq!(header(&all[0], "Coord. ref."), "NAD83 / UTM zone 17N");
}

/// OQ-225: a first file that cannot be read ends the plan of a run that needs its CRS, and
/// of no other.
#[test]
fn a_first_file_that_cannot_be_read() {
    let folder = Dir::new();
    let broken = folder.text("broken.las");
    std::fs::write(&broken, "no LAS file").unwrap();
    let [summarise, nothing] = [
        json!({"algoname": "summarise"}),
        json!({"algoname": "nothing", "read": true}),
    ];
    let set = json!({"algoname": "set_crs", "epsg": 2263});
    let plan = |stages: &[Value]| {
        let input = second_of_a_vpc(&folder, &broken, stages);
        let settings = ReadSettings::default();
        let plan = ReadPlan::new(
            &input.pipeline,
            &input.catalog,
            &input.sources,
            settings,
            &[],
        );
        plan.map(|_| ()).map_err(|error| error.to_string())
    };
    let write = json!({"algoname": "write_las", "output": folder.text("a.las")});
    let ground = json!({"algoname": "classify_with_csf"});
    for stage in [&summarise, &write, &ground] {
        let error = plan(&[stage.clone(), set.clone()]).unwrap_err();
        assert!(error.contains("broken.las"), "{error}");
    }
    assert_eq!(plan(&[set.clone(), write]), Ok(()));
    assert_eq!(plan(&[set, summarise]), Ok(()));
    assert_eq!(plan(&[nothing]), Ok(()));
}

/// The depths are those of the source of each chunk.
#[test]
fn two_copc_files_have_their_own_depths() {
    let files = [
        "synthetic/pdrf6/dataset.copc.laz",
        "synthetic/edges/scales/fine.copc.laz",
    ];
    let both = info(&files, &json!({}), &just_info());
    let each = files.map(|file| one(file, &just_info()));
    // The CRS is that of the first alone (DM-39).
    let nodes = |text: &str| -> Vec<String> {
        let lines = text.lines().filter(|line| line.starts_with("    Level"));
        lines.map(str::to_owned).collect()
    };
    assert_ne!(nodes(&each[0]), nodes(&each[1]));
    for (both, each) in both.iter().zip(&each) {
        assert_eq!(nodes(both), nodes(each));
    }
    // Also when a file comes again after the other.
    let text = json!({"pipeline": [
        {"algoname": "build_catalog", "files": files.map(data)},
        {"algoname": "reader", "xmin": [500016, 1000, 500030], "xmax": [500030, 1020, 500040],
         "ymin": [4400000, 2000, 4400000], "ymax": [4400030, 2020, 4400030]},
        {"algoname": "info"},
    ]});
    let input = Input::of(text.to_string().as_bytes());
    let found: Vec<_> = texts(&input.plan(), 1)
        .iter()
        .map(|text| nodes(text))
        .collect();
    assert_eq!(found, [0, 1, 0].map(|file: usize| nodes(&each[file])));
}

/// The whole text of a small file, and what is printed of a hostile name.
#[test]
fn a_whole_text() {
    let stages = json!([
        {"algoname": "add_attribute", "name": "h\u{1b}[2J", "description": "", "data_type": "double",
         "scale": 1.0, "offset": 0.0},
        {"algoname": "remove_attributes", "names": ["gpstime", "PointSourceID", "ScanAngle"]},
        {"algoname": "info"},
    ]);
    let expected = r"Source       : LASF (v1.2)
Size         : 432.00 B
Extent       : 1011.10 1018.60 2001.10 2001.10 (xmin, xmax, ymin, ymax)
Points       : 16.00
Area         : 0.0 units²
Density      : 0.0 pts/units²
Coord. ref.  : none
Schema       :
14 attributes | 27 bytes per point
 Name: X                 | int    | Desc: X coordinate
 Name: Y                 | int    | Desc: Y coordinate
 Name: Z                 | int    | Desc: Z coordinate
 Name: Intensity         | ushort | Desc: Pulse return magnitude
 Name: ReturnNumber      | uchar  | Desc: Pulse return number for a given output pulse
 Name: NumberOfReturns   | uchar  | Desc: Total number of returns for a given pulse
 Name: Classification    | uchar  | Desc: Class of the point
 Name: UserData          | uchar  | Desc: Used at the user's discretion
 Name: h\u{1b}[2J        | double | Desc: (none)
 Name: EdgeOfFlightline  | bit    | Desc: The last point of a scan line
 Name: ScanDirectionFlag | bit    | Desc: Direction in which the scanner mirror was moving
 Name: Synthetic         | bit    | Desc: Created by a technique other than direct observation
 Name: Keypoint          | bit    | Desc: A model key-point
 Name: Withheld          | bit    | Desc: To be considered deleted";
    let text = one("synthetic/edges/scales/coarse.las", &stages);
    // The added attribute has no description.
    assert_eq!(text, expected.replace("(none)", ""));
}

/// The names of all types, those of extra bytes too.
#[test]
fn the_types_have_their_names() {
    let text = one("synthetic/extrabytes/all_types.las", &just_info());
    let all = attributes(&text);
    for (name, storage) in [
        ("t1_raw", "uchar"),
        ("t2_raw", "char"),
        ("t3_raw", "ushort"),
        ("t4_raw", "short"),
        ("t5_raw", "uint"),
        ("t6_raw", "int"),
        ("t7_raw", "uint64"),
        ("t8_raw", "int64"),
        ("t9_raw", "float"),
        ("t10_raw", "double"),
        ("t0_undocumented", "3 bytes"),
        ("Withheld", "bit"),
    ] {
        assert!(all.contains(&(name, storage)), "{name}: {all:?}");
    }
}

/// D95: an `ept.json` that does not say how many points there are.
#[test]
fn a_count_that_is_not_known() {
    let from = golden::path("tests/data/synthetic/pdrf6/ept");
    let folder = Dir::new();
    for part in ["ept-data", "ept-hierarchy"] {
        std::fs::create_dir(folder.0.join(part)).unwrap();
        for entry in std::fs::read_dir(from.join(part)).unwrap() {
            let entry = entry.unwrap();
            std::fs::copy(entry.path(), folder.0.join(part).join(entry.file_name())).unwrap();
        }
    }
    let mut ept = golden::json(&from.join("ept.json"));
    ept.as_object_mut().unwrap().remove("points");
    std::fs::write(folder.0.join("ept.json"), ept.to_string()).unwrap();
    let input = Input::new(&[folder.text("ept.json")], &json!({}), &just_info());
    let text = &texts(&input.plan(), 1)[0];
    for line in ["Size", "Points", "Density"] {
        assert_eq!(header(text, line), "not known");
    }
    assert_eq!(header(text, "Area"), "1022.7 m²");
}

/// EN-46 skips the stages behind one that left no point, but not the text.
#[test]
fn a_chunk_without_points_has_its_text() {
    let none = json!({"algoname": "filter", "filter": ["Z > -1000"]});
    for stream in [false, true] {
        let nothing = json!({"algoname": "nothing", "read": true, "stream": stream});
        let text = one(
            "lasr/Example.las",
            &json!([nothing, none, {"algoname": "info"}]),
        );
        assert_eq!(text, one("lasr/Example.las", &just_info()));
    }
}

/// D293: only the headers that a text needs are read, also in a run without points.
#[test]
fn info_reads_the_headers_that_it_needs() {
    let folder = Dir::new();
    let broken = folder.text("broken.las");
    std::fs::write(&broken, "no LAS file").unwrap();
    let (info, set) = (
        json!({"algoname": "info"}),
        json!({"algoname": "set_crs", "epsg": 2263}),
    );
    let refused = |stages: &[Value]| {
        let input = second_of_a_vpc(&folder, &broken, stages);
        let plan = input.plan();
        assert_eq!(plan.mode(), Mode::NoPoints);
        Engine::new(&plan).err().map(|error| error.to_string())
    };
    let error = refused(&[info.clone(), set.clone()]).unwrap();
    assert!(error.contains("broken.las"), "{error}");
    assert_eq!(refused(&[set.clone(), info.clone()]), None);

    // Nor that of a chunk that is stopped before the stage.
    let mut vpc = golden::json(&golden::path("tests/data/synthetic/edges/tiles.vpc"));
    for (k, file) in [broken, data("synthetic/edges/tiles/east.las")]
        .iter()
        .enumerate()
    {
        vpc["features"][k]["assets"]["data"]["href"] = json!(file);
    }
    let path = folder.text("stopped.vpc");
    std::fs::write(&path, vpc.to_string()).unwrap();
    let stop = json!({"algoname": "stop_if", "condition": "chunk_id_below", "index": 2});
    let input = Input::new(&[path], &json!({}), &json!([set, stop, info]));
    let all = texts(&input.plan(), 1);
    assert_eq!(all.len(), 1);
    assert_eq!(header(&all[0], "Points"), "112.00");
}
