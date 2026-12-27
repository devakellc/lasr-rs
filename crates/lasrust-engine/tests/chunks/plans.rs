//! What a read plan decides, estimates and refuses, before a point is read.

use std::fs;
use std::path::{Path, PathBuf};

use lasrust_engine::describe::KeepsChunks;
use lasrust_engine::pipeline;
use lasrust_engine::reads::{Mode, ReadError, ReadWarning, Reader, Whole, WindowLimits};
use lasrust_io::LocalFile;
use lasrust_io::las::{LasFile, MAX_READ, Selection};
use serde_json::{Value, json};

use super::corpus::quoted;
use super::made::{Cube, Kind, directory, places, write};
use super::planned::{Run, Units, counts, pipeline as of_stages};
use super::{bytes, golden};

const CUBE: Cube = ([1010.0, 2010.0, 0.0], 32.0);

fn fixture(name: &str) -> PathBuf {
    golden::path(&format!("tests/data/{name}"))
}

/// A run over files, with the arguments of the catalog and of the reader.
fn run(files: &[PathBuf], catalog: Value, reader: Value, stages: Value) -> Run {
    Run::of(of_stages(files, catalog, reader, stages))
}

fn refusal(run: &Run) -> String {
    match run.try_plan() {
        Ok(plan) => panic!("planned: {:?}", plan.mode()),
        Err(error) => error.to_string(),
    }
}

fn count() -> Value {
    json!({"algoname": "summarise", "metrics": ["count"]})
}

fn las(output: &str) -> Value {
    json!({"algoname": "write_las", "output": output})
}

/// Plans every pipeline of the corpus over the small fixtures, or over the
/// large ones, and lists the units of every chunk. Gives those that are refused.
fn planned_cases(large: bool) -> Vec<(String, String)> {
    let mut refused = Vec::new();
    let mut planned = 0;
    for folder in ["tests/corpus", "tests/corpus/handwritten"] {
        let mut files: Vec<PathBuf> = fs::read_dir(golden::path(folder))
            .unwrap()
            .map(|f| f.unwrap().path())
            .filter(|f| f.extension().is_some_and(|e| e == "json"))
            .collect();
        files.sort();
        for file in files {
            let id = file.file_stem().unwrap().to_str().unwrap().to_owned();
            let mut text = fs::read_to_string(&file).unwrap();
            if !text.contains("\"algoname\"") || text.contains("@DATA@") != large {
                continue;
            }
            let data = std::env::var("LASRUST_DATA").unwrap_or_default();
            text = text.replace("@TESTDATA@", &quoted(golden::path("tests/data")));
            text = text.replace("@DATA@", &quoted(data.into()));
            // A plan writes nothing; if one did, it would be beside these.
            let copies = directory();
            for name in text.split("\"@COPY@/").skip(1) {
                let name = name.split('"').next().unwrap();
                let to = copies.0.join(name);
                fs::create_dir_all(to.parent().unwrap()).unwrap();
                fs::write(to, bytes(&format!("tests/data/{name}"))).unwrap();
            }
            text = text.replace("@COPY@", &quoted(copies.0.clone()));
            let read = match pipeline::read(text.as_bytes()) {
                Ok(read) => read,
                // `WAITING` of `fuzz/src/pipeline.rs` names them, by package.
                Err(error)
                    if ["is planned for phase 3", "is planned for phase 4"]
                        .iter()
                        .any(|planned| error.to_string().contains(planned)) =>
                {
                    continue;
                }
                Err(error) => {
                    refused.push((id, format!("not a pipeline: {error}")));
                    continue;
                }
            };
            let run = match Run::try_of(read.pipeline) {
                Ok(run) => run,
                Err(error) => {
                    refused.push((id, format!("no catalog: {error}")));
                    continue;
                }
            };
            let plan = match run.try_plan() {
                Ok(plan) => plan,
                Err(error) => {
                    refused.push((id, error.to_string()));
                    continue;
                }
            };
            planned += 1;
            for chunk in plan.chunks().iter().filter(|c| plan.reads(c)) {
                let reads = plan.units(&chunk).unwrap_or_else(|e| panic!("{id}: {e}"));
                assert!(reads.estimate.memory > 0 || reads.estimate.reads.decoded == 0);
                assert!(reads.estimate.reads.kept <= reads.estimate.reads.decoded as f64 + 1e-6);
                plan.done(&chunk);
            }
        }
    }
    assert!(planned > 20, "{planned}");
    refused
}

#[test]
fn every_case_of_the_small_fixtures_is_planned() {
    let refused = planned_cases(false);
    let ids: Vec<&str> = refused.iter().map(|(id, _)| id.as_str()).collect();
    let expected = [
        "add_attribute_conflict",
        "add_attribute_conflict_source",
        "defect_count_larger_than_file",
        "defect_truncated_last_record",
        "edit_attribute_missing",
        "filter_text_after_number",
        "load_matrix_check",
        "summarise_las15",
        "summarise_metrics_name_tail",
        "write_las_gps_adjusted_first",
        "write_las_gps_week_first",
    ];
    assert_eq!(ids, expected, "{refused:#?}");
}

#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_every_case_is_planned() {
    let refused = planned_cases(true);
    let ids: Vec<&str> = refused.iter().map(|(id, _)| id.as_str()).collect();
    // One raster is beside the points; the parser refuses the others, for the forms
    // that it does not take.
    let expected = [
        "load_raster_outside",
        "processing_independent_files_query",
        "reader_flag_on_stage",
        "reader_head_on_stage",
    ];
    assert_eq!(ids, expected, "{refused:#?}");
}

#[test]
fn the_mode_is_of_the_stages() {
    let file = [fixture("synthetic/edges/scales/fine.las")];
    let of = |stages: Value| {
        let run = run(&file, json!({}), json!({}), stages);
        run.plan().mode()
    };
    assert_eq!(of(json!([])), Mode::NoPoints);
    assert_eq!(of(json!([{"algoname": "info"}])), Mode::NoPoints);
    assert_eq!(of(json!([{"algoname": "summarise"}])), Mode::Streaming);
    assert_eq!(of(json!([las("/nowhere/o.las")])), Mode::Streaming);
    assert_eq!(of(json!([count()])), Mode::Loaded);
    // Nothing is opened for a run that reads nothing (EN-16).
    let info = run(&file, json!({}), json!({}), json!([{"algoname": "info"}]));
    let plan = info.plan();
    let window = plan.window(0, WindowLimits::default()).unwrap();
    assert!(window.units.is_empty());
    assert!(info.catalog.sources()[0].schema().is_some());
}

/// The buffer is that of the user or the largest need, and none for files that
/// are independent (EN-15).
#[test]
fn the_buffer_of_a_run() {
    let file = [fixture("synthetic/edges/scales/fine.las")];
    let raster = json!([{"algoname": "rasterize", "res": 2, "window": 6, "method": ["z_max"],
        "output": "/nowhere/o.tif"}]);
    let of = |catalog: Value| run(&file, catalog, json!({}), raster.clone());
    let buffer = |run: &Run| run.plan().chunks().buffer();
    let none = buffer(&of(json!({"independent_files": true})));
    assert_eq!(none, lasrust_engine::plan::Buffer::NONE);
    let need = buffer(&of(json!({})));
    assert_ne!(need, none);
    assert_eq!(need, buffer(&of(json!({"buffer": 0.5}))));
    assert_ne!(need, buffer(&of(json!({"buffer": 50.0}))));
}

/// Why a chunk is not split (EN-12), with a target of one point.
#[test]
fn a_chunk_that_stays_whole_says_why() {
    let made = directory();
    let data = bytes("tests/data/synthetic/edges/scales/fine.las");
    let copc = [write(&made, "fine", &data, Kind::Copc, CUBE)];
    let laz = [write(&made, "plain", &data, Kind::Laz, CUBE)];
    let raster = json!({"algoname": "rasterize", "res": 1, "window": 1, "method": ["z_p50"],
        "output": "/nowhere/out.tif"});
    let whole = |files: &[PathBuf], catalog: Value, reader: Value, stage: Value| {
        let run = run(files, catalog, reader, json!([stage])).split_at(1);
        let plan = run.plan();
        plan.whole(&plan.chunks().get(0).unwrap())
    };
    let none = || json!({});
    assert_eq!(whole(&copc, none(), none(), raster.clone()), None);
    let grid = whole(&copc, json!({"chunk": 100.0}), none(), raster.clone());
    assert_eq!(grid, Some(Whole::Grid));
    let disc = json!({"xcenter": [1010.0], "ycenter": [2005.0], "radius": [5.0]});
    let disc = whole(&copc, none(), disc, raster.clone());
    assert_eq!(disc, Some(Whole::Circle));
    assert_eq!(
        whole(&laz, none(), none(), raster.clone()),
        Some(Whole::NoOctree)
    );
    let area = json!({"xmin": [1000.0], "ymin": [2000.0], "xmax": [1030.0], "ymax": [2030.0]});
    let two = [copc[0].clone(), laz[0].clone()];
    assert_eq!(whole(&two, none(), area, raster), Some(Whole::Sources));
    assert_eq!(
        whole(&copc, none(), none(), las("/nowhere/o.las")),
        Some(Whole::Mode)
    );
    match whole(&copc, none(), none(), count()) {
        Some(Whole::Stage(stage, KeepsChunks::ValuePerChunk)) => {
            assert_eq!(stage.algoname, "summarise");
        }
        other => panic!("{other:?}"),
    }
    // After a matrix a raster runs over the one chunk, which stays one.
    let identity = json!([1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1]);
    let moved = json!([
        {"algoname": "load_matrix", "uid": "m", "matrix": identity},
        {"algoname": "transform_with", "connect": "m"},
        {"algoname": "rasterize", "res": 1, "window": 1, "method": ["z_p50"],
         "output": "/nowhere/out.tif"},
    ]);
    let run = run(&copc, none(), none(), moved).split_at(1);
    let plan = run.plan();
    assert_eq!(plan.chunks().len(), 1);
    match plan.whole(&plan.chunks().get(0).unwrap()) {
        Some(Whole::Stage(stage, KeepsChunks::Moved)) => assert_eq!(stage.algoname, "rasterize"),
        other => panic!("{other:?}"),
    }
}

/// D333: one warning when chunks are cut on which stages depend, with all of these.
#[test]
fn stages_that_depend_on_the_chunk_are_told_of_a_split() {
    let made = directory();
    let data = bytes("tests/data/synthetic/edges/scales/fine.las");
    let copc = [write(&made, "fine", &data, Kind::Copc, CUBE)];
    let cloth = json!({"algoname": "classify_with_csf"});
    let load = json!({"algoname": "nothing", "loop": true});
    let warnings = |catalog: Value, stages: Value, target: u64| {
        let run = run(&copc, catalog, json!({}), stages).split_at(target);
        let plan = run.plan();
        let is_cut = plan.chunks().iter().any(|chunk| chunk.piece().is_some());
        let warnings: Vec<String> = plan.warnings().iter().map(ToString::to_string).collect();
        (is_cut, warnings)
    };
    let sor = json!({"algoname": "classify_with_sor"});
    let two = json!([cloth, load, sor]);
    let (is_cut, found) = warnings(json!({}), two.clone(), 1);
    assert!(is_cut);
    let expected = "chunks of more than 1 points are cut into pieces, on which results depend: \
                    stage 3, 'classify_with_csf' has a cloth of its own for each piece, stage 5, \
                    'classify_with_sor' has a threshold of its own for each piece; with the option \
                    `chunk` the chunks have the size that you give, and none is cut";
    assert_eq!(found, [expected]);
    // Other stages, chunks that are small enough, and those of a grid.
    let ipf = json!({"algoname": "classify_with_ipf"});
    assert_eq!(warnings(json!({}), json!([load, ipf]), 1), (true, vec![]));
    assert_eq!(warnings(json!({}), two.clone(), 1 << 40), (false, vec![]));
    assert_eq!(warnings(json!({"chunk": 1e4}), two, 1), (false, vec![]));
}

/// EN-15: a cloth changes classes by what is around, so that its need adds to that of a
/// later stage, and that of an earlier one to its own.
#[test]
fn the_need_of_a_cloth_adds_up_with_others() {
    let file = [fixture("synthetic/edges/scales/fine.las")];
    let cloth = json!({"algoname": "classify_with_csf", "cloth_resolution": 2});
    let ipf = json!({"algoname": "classify_with_ipf", "radius": 3});
    let reach = |stages: Value| {
        let run = run(&file, json!({"chunk": 20.0}), json!({}), stages);
        run.plan().chunks().buffer().width()
    };
    assert_eq!(reach(json!([cloth])), 10.0);
    assert_eq!(reach(json!([cloth, ipf])), 13.0);
    assert_eq!(reach(json!([ipf, cloth])), 13.0);
    assert_eq!(reach(json!([cloth, cloth])), 20.0);
}

/// A chunk that a `stop_if` stops before any stage needs points reads none, and
/// writes no file (EN-47); its attributes are not checked against what follows.
#[test]
fn a_stopped_chunk_reads_nothing() {
    let file = [fixture("synthetic/edges/scales/fine.las")];
    let stop = json!({"algoname": "stop_if", "condition": "outside_bbox",
        "xmin": 1000.0, "ymin": 2000.0, "xmax": 1010.0, "ymax": 2010.0});
    let stages = json!([stop, las("/nowhere/*.las")]);
    let run = run(&file, json!({"chunk": 10.0}), json!({}), stages);
    let plan = run.plan();
    let mut read = 0;
    for chunk in plan.chunks().iter() {
        let core = chunk.core().bounds().unwrap();
        // The square that only touches the box is outside.
        let inside = core.xmin() < 1010.0 && core.ymin() < 2010.0;
        assert_eq!(plan.reads(&chunk), inside, "{core:?}");
        assert_eq!(plan.stopped_at(&chunk), (!inside).then_some(1));
        assert_eq!(plan.outputs().of(2, chunk.place()).is_some(), inside);
        read += usize::from(inside);
    }
    assert!(read > 0 && read < plan.chunks().len());
    let window = plan.window(0, WindowLimits::default()).unwrap();
    let listed = window
        .chunks
        .iter()
        .filter(|c| !c.as_ref().unwrap().0.is_empty());
    assert_eq!(listed.count(), read);
}

/// GPS times of two encodings (D137): refused in one file, wherever that is
/// found, told of where a stage reads them, and fine where they are dropped.
#[test]
fn gps_times_of_two_encodings() {
    let files = ["adjusted", "week"].map(|n| fixture(&format!("synthetic/gps/{n}.las")));
    let of = |catalog: Value, stages: Value| run(&files, catalog, json!({}), stages);
    let merged = refusal(&of(json!({}), json!([las("/nowhere/o.las")])));
    assert!(merged.contains("two encodings"), "{merged}");
    assert!(
        merged.contains("adjusted.las") && merged.contains("week.las"),
        "{merged}"
    );
    assert!(
        merged.contains("`gps_time_type` of `write_las`"),
        "{merged}"
    );
    let one = refusal(&of(json!({"chunk": 1e4}), json!([las("/nowhere/*.las")])));
    assert!(one.contains("the file of the chunk"), "{one}");

    // What the user states is that of all, whichever comes first (D140); of the
    // stage that states it alone.
    let [adjusted, week] = files.clone();
    for files in [[adjusted.clone(), week.clone()], [week, adjusted]] {
        for value in ["week", "adjusted"] {
            for (catalog, output) in [
                (json!({}), "/nowhere/o.las"),
                (json!({"chunk": 1e4}), "/nowhere/*.las"),
            ] {
                let stated = json!({"algoname": "write_las", "output": output,
                    "gps_time_type": value});
                let run = |stages| run(&files, catalog.clone(), json!({}), stages);
                assert_eq!(run(json!([stated])).plan().warnings(), []);
                let other = output.replace("nowhere", "elsewhere");
                let error = refusal(&run(json!([stated, las(&other)])));
                assert!(
                    error.contains("stage 4") && error.contains("two encodings"),
                    "{error}"
                );
                let error = refusal(&run(json!([las(&other), stated])));
                assert!(
                    error.contains("stage 3") && error.contains("two encodings"),
                    "{error}"
                );
            }
        }
    }

    let planned = |catalog: Value, stages: Value| {
        let run = of(catalog, stages);
        let plan = run.plan();
        let is = |w: &&ReadWarning| matches!(w, ReadWarning::GpsTimes { .. });
        plan.warnings().iter().filter(is).count()
    };
    // One file for each.
    assert_eq!(planned(json!({}), json!([las("/nowhere/*.las")])), 0);
    let old = json!({"algoname": "write_las", "output": "/nowhere/o.las", "pdrf": 0,
        "version": 2});
    assert_eq!(planned(json!({}), json!([old])), 0);
    let removed = json!({"algoname": "remove_attributes", "names": ["gpstime"]});
    assert_eq!(
        planned(json!({}), json!([removed, las("/nowhere/o.las")])),
        0
    );
    let filtered = json!({"algoname": "filter", "filter": ["gpstime > 5"]});
    assert_eq!(planned(json!({}), json!([filtered, count()])), 1);
    assert_eq!(planned(json!({}), json!([count()])), 0);
}

/// What the stages that remove and keep attributes name, and what neither a source nor a
/// stage before them gives, is told once for each stage (ST-6).
#[test]
fn names_of_no_attribute_are_told() {
    let format = |n: u8| fixture(&format!("synthetic/formats/las1.2_pdrf{n}.las"));
    let told = |run: &Run| {
        let plan = run.plan();
        let is = |w: &&ReadWarning| matches!(w, ReadWarning::NoAttributes { .. });
        let told = plan.warnings().iter().filter(is);
        told.map(ToString::to_string).collect::<Vec<_>>()
    };
    let of = |files: &[PathBuf], stages: Value| told(&run(files, json!({}), json!({}), stages));
    let remove = |names: Value| json!({"algoname": "remove_attributes", "names": names});
    let keep = |names: Value| json!({"algoname": "keep_attributes", "keep": names});
    let none: [&str; 0] = [];

    // One warning for a stage, however many sources and chunks there are.
    let both = [format(0), format(1)];
    let stages = json!([
        remove(json!(["foo", "i", "foo"])),
        keep(json!(["x", "Z", "c"])),
        count()
    ]);
    let expected = [
        "stage 3, 'remove_attributes': the points that are read have no attribute 'foo', 'i' \
         (write 'Intensity' if that is meant); they are ignored",
        "stage 4, 'remove_attributes' with `keep`, or 'keep_attributes': the points that are read have no attribute 'c' (write \
         'Classification' if that is meant); it is ignored",
    ];
    assert_eq!(of(&both, stages.clone()), expected);
    let cut = run(&both, json!({"chunk": 5.0}), json!({}), stages);
    assert!(cut.plan().chunks().len() > 2);
    assert_eq!(told(&cut), expected);

    // One that some of the sources have, a flag, and one that is removed twice.
    let gps = json!([
        remove(json!(["gpstime", "Withheld"])),
        remove(json!(["gpstime"])),
        count()
    ]);
    assert_eq!(of(&both, gps.clone()), none);
    assert_eq!(of(&both[..1], gps).len(), 2);

    // One that a stage adds, before and not after.
    let add = json!({"algoname": "add_attribute", "data_type": "int", "name": "foo",
        "description": "none"});
    let rgb = json!({"algoname": "add_rgb"});
    let removes = remove(json!(["foo", "R"]));
    assert_eq!(of(&both, json!([add, rgb, removes, count()])), none);
    let after = of(&both, json!([removes, add, rgb, count()]));
    assert!(
        after.len() == 1 && after[0].contains("'foo', 'R'; they"),
        "{after:?}"
    );

    // No hint of what the points do not have, where the stage is, or what it names too.
    let red = remove(json!(["red"]));
    let hint = |stages: Value| {
        let told = of(&both, stages);
        told.last().unwrap().contains("if that is meant")
    };
    assert!(!hint(json!([red, count()])));
    assert!(hint(json!([rgb, red, count()])));
    assert!(!hint(
        json!([rgb, {"algoname": "remove_rgb"}, red, count()])
    ));
    assert!(!hint(json!([red, rgb, count()])));
    let i = remove(json!(["i"]));
    assert!(hint(json!([i, count()])));
    assert!(!hint(json!([remove(json!(["Intensity"])), i, count()])));
    assert!(!hint(json!([keep(json!(["R"])), i, count()])));
    assert!(!hint(json!([remove(json!(["i", "Intensity"])), count()])));

    // A long list is cut, and what acts on a terminal is shown as its escape.
    let many: Vec<String> = (0..12).map(|i| format!("\u{1b}{i}")).collect();
    let many = of(&both, json!([remove(json!(many)), count()]));
    assert!(
        many[0].ends_with("'\\u{1b}9' and 2 others that it names; they are ignored"),
        "{many:?}"
    );
    let many: Vec<String> = (0..11).map(|i| format!("a{i}")).collect();
    let many = of(&both, json!([remove(json!(many)), count()]));
    assert!(
        many[0].ends_with("'a9' and 1 other that it names; they are ignored"),
        "{many:?}"
    );
}

/// The headers of the files of a VPC are not read to tell of a name: it goes by those
/// that the chunks need, and says nothing when they need none.
#[test]
fn names_are_told_by_the_headers_that_are_read() {
    let file = [fixture("synthetic/edges/tiles.vpc")];
    let stages = json!([{"algoname": "remove_attributes", "names": ["foo"]}, count()]);
    let circle = |x: f64, y: f64| {
        let reader = json!({"xcenter": [x], "ycenter": [y], "radius": [0.1]});
        run(&file, json!({}), reader, stages.clone())
    };
    let filled = |run: &Run| {
        run.catalog
            .sources()
            .iter()
            .filter(|s| s.is_filled())
            .count()
    };

    let whole = run(&file, json!({}), json!({}), stages.clone());
    assert_eq!(whole.plan().warnings().len(), 1);
    let missed = circle(-1e6, 0.0);
    let plan = missed.plan();
    assert!(
        matches!(plan.warnings(), [ReadWarning::Missed(_)]),
        "{:?}",
        plan.warnings()
    );
    // That of the first source, for its CRS (DM-39).
    assert!(filled(&missed) == 1 && missed.catalog.sources().len() > 1);

    let bounds = whole.catalog.sources()[0].bounds();
    let one = circle(bounds.xmin() + 0.5, bounds.ymin() + 0.5);
    assert_eq!(one.plan().warnings().len(), 1);
    assert!((1..one.catalog.sources().len()).contains(&filled(&one)));
}

/// A COPC file with a damaged hierarchy is read as the LAZ file it is, with a
/// warning, and not when the depth of its octree is limited (D84, D87).
#[test]
fn a_damaged_hierarchy_is_not_used() {
    let file = golden::path("tests/golden/copc/made/damaged/page-cycle.copc.laz");
    let whole = golden::path("tests/golden/copc/made/pages.copc.laz");
    let of = |file: &Path, reader: Value| {
        run(
            &[file.to_owned()],
            json!({"chunk": 20.0}),
            reader,
            json!([count()]),
        )
    };
    let owned = |run: &Run| {
        let plan = run.plan();
        let open = plan.source(0).unwrap();
        let is_plain = matches!(open.reader(), Reader::Plain(_));
        let counts = counts(&mut Units::new(run, &plan, true));
        let points: usize = counts.iter().flatten().map(|c| c[0]).sum();
        assert_eq!(Some(points as u64), run.catalog.point_count());
        (is_plain, plan.warnings_of_sources())
    };
    let (is_plain, warnings) = owned(&of(&file, json!({})));
    assert!(is_plain);
    assert!(
        matches!(warnings[..], [ReadWarning::HierarchyNotUsed(_)]),
        "{warnings:?}"
    );
    let (is_plain, warnings) = owned(&of(&whole, json!({})));
    assert!(!is_plain && warnings.is_empty(), "{warnings:?}");
    // Refused while the run is planned, since the file is local (EN-10).
    let run = of(&file, json!({"filter": ["-depth 1"]}));
    let error = run.try_plan().unwrap_err();
    assert!(matches!(error, ReadError::DepthLimit(_)), "{error}");
}

#[test]
fn a_depth_limit_is_of_an_octree() {
    let file = [fixture("synthetic/edges/scales/fine.las")];
    let run = run(
        &file,
        json!({}),
        json!({"filter": ["-depth 1"]}),
        json!([count()]),
    );
    let error = refusal(&run);
    assert!(
        error.contains("-depth") && error.contains("fine.las"),
        "{error}"
    );
}

#[test]
fn an_output_is_no_input_and_no_other_output() {
    let made = directory();
    let data = bytes("tests/data/synthetic/edges/scales/fine.las");
    let file = [write(&made, "in", &data, Kind::Las, CUBE)];
    let path = file[0].to_str().unwrap();
    let over = refusal(&run(&file, json!({}), json!({}), json!([las(path)])));
    assert!(over.contains("in.las"), "{over}");
    let out = made.0.join("o.las");
    let out = las(out.to_str().unwrap());
    let twice = refusal(&run(&file, json!({}), json!({}), json!([out, out])));
    assert!(twice.contains("o.las"), "{twice}");
    // Nothing was written.
    assert_eq!(fs::read_dir(&made.0).unwrap().count(), 1);
    assert_eq!(fs::read(&file[0]).unwrap(), data);
}

/// An EPT dataset, with the hierarchy given and one tile to take the schema of.
/// `conforming` is the box of its points.
fn dataset(at: &Path, half: f64, conforming: [f64; 2], hierarchy: &Value) -> PathBuf {
    let made = directory();
    let data = bytes("tests/data/synthetic/edges/scales/fine.las");
    // Any tile will do: only its header is read.
    let laz = super::made::laz(data, None);
    drop(made);
    fs::create_dir_all(at.join("ept-data")).unwrap();
    fs::create_dir_all(at.join("ept-hierarchy")).unwrap();
    let bounds = [-half, -half, -half, half, half, half];
    let [x, y] = conforming;
    let info = json!({"dataType": "laszip", "hierarchyType": "json", "bounds": bounds,
        "boundsConforming": [-x, -y, -half, x, y, half]});
    fs::write(at.join("ept.json"), info.to_string()).unwrap();
    for key in hierarchy.as_object().unwrap().keys() {
        fs::write(at.join(format!("ept-data/{key}.laz")), &laz).unwrap();
        if at.join("ept-data").read_dir().unwrap().count() > 4 {
            break;
        }
    }
    fs::write(at.join("ept-hierarchy/0-0-0-0.json"), hierarchy.to_string()).unwrap();
    at.join("ept.json")
}

/// A loaded chunk of more points than a cloud holds is refused before anything
/// is read (DM-12), and one that streams is not.
#[test]
fn a_chunk_of_too_many_points_is_refused() {
    let made = directory();
    let most = 2_000_000_000;
    let hierarchy = json!({"0-0-0-0": most, "1-0-0-0": most, "1-1-1-0": most});
    let file = [dataset(&made.0, 1000.0, [1000.0; 2], &hierarchy)];
    let of = |catalog: Value, stage: Value| run(&file, catalog, json!({}), json!([stage]));
    let error = refusal(&of(json!({}), count()));
    assert!(error.contains("6000000000 points"), "{error}");
    of(json!({}), json!({"algoname": "summarise"})).plan();
    // Each holds a half of the root and one of the others.
    of(json!({"chunk": 1000.0}), count()).plan();
}

/// A damaged page of a local dataset is found while the run is planned (D133).
#[test]
fn a_damaged_page_is_refused_while_planned() {
    let made = directory();
    let hierarchy = json!({"0-0-0-0": 50, "1-1-1-0": -1});
    let file = [dataset(&made.0, 100.0, [100.0; 2], &hierarchy)];
    fs::write(made.0.join("ept-hierarchy/1-1-1-0.json"), "{ damaged").unwrap();
    // Of one chunk, elsewhere.
    let reader = json!({"xmin": [-90.0], "ymin": [-90.0], "xmax": [-80.0], "ymax": [-80.0]});
    // Neither split nor held in memory, for which the nodes are looked at.
    let stages = json!([{"algoname": "summarise"}]);
    let error = refusal(&run(&file, json!({}), reader, stages));
    assert!(error.contains("1-1-1-0"), "{error}");
}

/// Points that lie in a corner of a local dataset: the nodes say so while the
/// run is planned, where the share of the box does not (DM-12, OQ-179).
#[test]
fn a_dense_corner_is_refused_while_planned() {
    let made = directory();
    let most = 2_500_000_000u64;
    let hierarchy = json!({"0-0-0-0": 50, "1-1-0-0": 1, "2-3-0-0": 1,
        "3-7-0-0": most, "3-7-0-1": most});
    let file = [dataset(&made.0, 1000.0, [1000.0; 2], &hierarchy)];
    let of = |reader: Value| run(&file, json!({}), reader, json!([count()]));
    let error = refusal(&run(
        &file,
        json!({"chunk": 250.0}),
        json!({}),
        json!([count()]),
    ));
    assert!(error.contains("points"), "{error}");
    // One query of a sixty-fourth of the box, in the corner and elsewhere.
    let at =
        |x: f64| of(json!({"xmin": [x], "ymin": [-1000.0], "xmax": [x + 250.0], "ymax": [-750.0]}));
    refusal(&at(750.0));
    at(-1000.0).plan();
}

/// A run over a dataset of many nodes in many chunks: a window at a time, with
/// no more units than its limits say.
#[test]
fn many_chunks_over_many_nodes() {
    let made = directory();
    let mut hierarchy = serde_json::Map::new();
    for depth in 0..6u32 {
        for x in 0..1u32 << depth {
            for y in 0..1u32 << depth {
                hierarchy.insert(format!("{depth}-{x}-{y}-0"), json!(1000));
            }
        }
    }
    let nodes = hierarchy.len();
    let file = [dataset(
        &made.0,
        1600.0,
        [1600.0; 2],
        &Value::Object(hierarchy),
    )];
    let run = run(&file, json!({"chunk": 100.0}), json!({}), json!([count()]));
    let plan = run.plan();
    let chunks = plan.chunks().len();
    assert!(chunks >= 1024, "{chunks}");
    let limits = WindowLimits {
        units: 500,
        ..WindowLimits::default()
    };
    let (mut from, mut decoded, mut kept) = (0, 0, 0.0);
    while let Some(window) = plan.window(from, limits) {
        let refs: u32 = window.units.iter().map(|u| u.chunks).sum();
        assert!(refs <= 500 && window.units.len() < nodes);
        for chunk in &window.chunks {
            let (_, estimate) = chunk.as_ref().unwrap();
            decoded += estimate.reads.decoded;
            kept += estimate.reads.kept;
        }
        from = window.places.end;
    }
    assert_eq!(from, chunks);
    // The nodes tile the plane evenly, so each point is kept once, but for the
    // little by which a region is wider than its core.
    let all = (nodes * 1000) as f64;
    assert!((kept / all - 1.0).abs() < 0.01, "{kept} of {all}");
    assert!(decoded > nodes as u64 * 1000);
}

/// A plan over a VPC reads the headers of the files that its queries meet, and
/// no others (IO-47): here the others do not exist.
#[test]
fn files_that_no_query_meets_are_not_opened() {
    let made = directory();
    fs::create_dir(made.0.join("tiles")).unwrap();
    for name in ["west", "east"] {
        let data = bytes(&format!("tests/data/synthetic/edges/tiles/{name}.las"));
        fs::write(made.0.join(format!("tiles/{name}.las")), data).unwrap();
    }
    let vpc = fixture("synthetic/edges/tiles.vpc");
    fs::write(made.0.join("tiles.vpc"), fs::read(vpc).unwrap()).unwrap();
    let reader = json!({"xmin": [1010.0], "ymin": [2010.0], "xmax": [1020.0], "ymax": [2020.0]});
    let run = run(
        &[made.0.join("tiles.vpc")],
        json!({}),
        reader,
        json!([count()]),
    );
    fs::remove_file(made.0.join("tiles/east.las")).unwrap();
    let plan = run.plan();
    assert_eq!(plan.chunks().len(), 1);
    let chunk = plan.chunks().get(0).unwrap();
    assert_eq!(plan.units(&chunk).unwrap().sources.len(), 1);
}

/// The nodes that a writer of COPC or EPT makes of points: a node takes one
/// point for each cell of a grid of 128 along its cube, and what is left goes
/// down. Gives the number of points of each.
fn octree(points: &[[f64; 3]], half: f64) -> Value {
    let mut nodes = std::collections::HashMap::<(u32, [u32; 3]), u64>::new();
    let mut taken = std::collections::HashSet::new();
    for point in points {
        for depth in 0.. {
            let cells = f64::from(128u32 << depth) / (2.0 * half);
            let cell = point.map(|v| ((v + half) * cells) as u32);
            if taken.insert((depth, cell)) {
                *nodes.entry((depth, cell.map(|c| c / 128))).or_default() += 1;
                break;
            }
        }
    }
    let entries = nodes
        .into_iter()
        .map(|((d, [x, y, z]), n)| (format!("{d}-{x}-{y}-{z}"), json!(n)));
    Value::Object(entries.collect())
}

/// The estimates against the points of a file of real density laid out as an
/// octree (EN-13): for chunks above a million points kept is right to 10 %.
#[test]
#[ignore = "needs the data directory LASRUST_DATA"]
fn large_fixtures_benchmark_estimates_of_an_octree() {
    let data = std::env::var("LASRUST_DATA").expect("LASRUST_DATA");
    let path = Path::new(&data).join("benchmark/USGS_LPC_CA_NorthCoastRanges_B23_502379.laz");
    let source = std::sync::Arc::new(LocalFile::open(path).unwrap());
    let file = LasFile::open(source).unwrap();
    let selected = file.select(&Selection::of(["Intensity"]));
    let mut points = Vec::new();
    // The box of the points that are read, moved to the origin.
    let mut edges = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for i in 0..5 {
        let cloud = file
            .read(i * MAX_READ..(i + 1) * MAX_READ, &selected)
            .unwrap();
        let z = cloud.schema().coordinates()[2];
        for ((x, y), &z_stored) in places(&cloud).into_iter().zip(cloud.z()) {
            edges = [
                edges[0].min(x),
                edges[1].min(y),
                edges[2].max(x),
                edges[3].max(y),
            ];
            points.push([x, y, z.coordinate(z_stored)]);
        }
    }
    let half = (edges[2] - edges[0]).max(edges[3] - edges[1]) / 2.0 + 1.0;
    let centre = [(edges[0] + edges[2]) / 2.0, (edges[1] + edges[3]) / 2.0];
    let ground = points[0][2];
    for [x, y, z] in &mut points {
        *z -= ground;
        *x -= centre[0];
        *y -= centre[1];
    }
    let [w, h] = [(edges[2] - edges[0]) / 2.0, (edges[3] - edges[1]) / 2.0];
    let made = directory();
    let file = [dataset(&made.0, half, [w, h], &octree(&points, half))];
    let of = |area: [f64; 4]| {
        let [xmin, ymin, xmax, ymax] = area.map(|v| json!([v]));
        let reader = json!({"xmin": xmin, "ymin": ymin, "xmax": xmax, "ymax": ymax});
        let run = run(&file, json!({}), reader, json!([count()]));
        let plan = run.plan();
        let chunk = plan.chunks().get(0).unwrap();
        plan.units(&chunk).unwrap().estimate.reads
    };
    let mut above = 0;
    for area in [
        [-w, -h, w, h],
        [-w, -h, 0.3 * w, h],
        [-w, -h, w, -0.2 * h],
        [-0.61 * w, -0.47 * h, 0.53 * w, 0.71 * h],
        [-0.33 * w, -0.9 * h, w, 0.37 * h],
    ] {
        let [xmin, ymin, xmax, ymax] = area;
        let inside = |p: &&[f64; 3]| xmin <= p[0] && p[0] <= xmax && ymin <= p[1] && p[1] <= ymax;
        let count = points.iter().filter(inside).count() as f64;
        let estimate = of(area);
        let ratio = estimate.kept / count;
        println!(
            "{count} points, kept {ratio:.3}, decoded {}",
            estimate.decoded
        );
        assert!(estimate.decoded as f64 >= count);
        if count > 1e6 {
            above += 1;
            assert!((ratio - 1.0).abs() < 0.1, "{count}: {ratio}");
        }
    }
    assert!(above >= 3, "{above}");
}
