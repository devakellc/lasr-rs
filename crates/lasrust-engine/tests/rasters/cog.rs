//! `write_cog` on the engine (IO-60): the raster of the run, whatever made it and however
//! the run goes. What is in the file besides is tested in `lasrust-io`.

use std::sync::Arc;

use lasrust_engine::engine::{Engine, Outlook, RunKind};
use lasrust_engine::reads::Mode;
use lasrust_engine::result::{StageResult, to_json};
use lasrust_io::LocalFile;
use lasrust_io::geotiff::GeoTiff;
use serde_json::{Value, json};

use super::corpus::Image;
use super::gaps;
use super::golden::{self, sha256};
use super::made::{Dir, Input, data, text, tiles};
use super::random::Rng;
use super::runs::{FAR, Made, WAYS, Way, image, made, odd_crs, steps, stopped_at};

fn raster(output: &str, methods: &[&str], res: f64) -> Value {
    json!({"algoname": "rasterize", "res": res, "window": res, "method": methods,
        "output": output, "uid": "r"})
}

fn cog(output: &str) -> Value {
    json!({"algoname": "write_cog", "connect": "r", "output": output})
}

fn document(files: &[String], catalog: &Value, stages: &Value) -> String {
    String::from_utf8(text(files, catalog, stages)).unwrap()
}

/// The places of the directories of a TIFF that is no BigTIFF, and of the places of the
/// next that end them.
fn directories(bytes: &[u8]) -> Vec<(usize, usize)> {
    let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
    let mut all = Vec::new();
    let mut next = word(4);
    while next != 0 {
        let entries = u16::from_le_bytes([bytes[next], bytes[next + 1]]);
        let end = next + 2 + 12 * usize::from(entries);
        all.push((next, end));
        next = word(end);
    }
    all
}

/// The full image of a COG.
fn full(bytes: &[u8]) -> Image {
    assert!(bytes[8..].starts_with(b"GDAL_STRUCTURAL_METADATA_SIZE="));
    let dir = Dir::new();
    let path = dir.0.join("cog.tif");
    std::fs::write(&path, bytes).unwrap();
    let file = GeoTiff::open(Arc::new(LocalFile::open(&path).unwrap())).unwrap();
    let (nrows, ncols) = (file.nrows(), file.ncols());
    // The full image is the first, whose text has the names.
    let [start, end] = directories(bytes)
        .get(..2)
        .map_or([0, bytes.len()], |two| [0, two[1].0]);
    let text = String::from_utf8_lossy(&bytes[start..end]).into_owned();
    let names = text.split("role=\"description\">").skip(1);
    let names: Vec<_> = names
        .map(|t| t[..t.find('<').unwrap()].to_owned())
        .collect();
    let bands = (0..file.band_count()).map(|band| {
        let mut cells = vec![0.0; nrows as usize * ncols as usize];
        file.read(band + 1, 0..nrows, 0..ncols, &mut cells).unwrap();
        let name = names.get(band as usize).cloned().unwrap_or_default();
        (name, cells)
    });
    let placement = file.placement();
    assert_eq!(placement.width, placement.height);
    Image {
        size: [ncols, nrows].map(u64::from),
        origin: [placement.xmin, placement.ymax, placement.width],
        bands: bands.collect(),
    }
}

fn assert_same(found: &Image, expected: &Image, what: &str) {
    assert_eq!(found.size, expected.size, "{what}");
    assert_eq!(found.origin, expected.origin, "{what}");
    assert!(found.bands == expected.bands, "{what}");
}

fn results(made: &Made) -> Vec<&StageResult> {
    let results = made.ended.results.iter();
    results
        .filter(|result| matches!(result, StageResult::WriteCog(_)))
        .collect()
}

fn values(image: &Image) -> usize {
    let bands = image.bands.iter();
    bands
        .map(|(_, cells)| cells.iter().filter(|&&v| v != -9999.0).count())
        .sum()
}

/// D377 and D382: the raster that a `rasterize` of one file for the run writes, whatever
/// the one here writes, in the same bytes for any threads and memory.
#[test]
fn a_cog_is_the_raster_of_the_run_whatever_files_its_maker_writes() {
    // The first streams; the cells of the second have a window.
    for (methods, window) in [(["max", "count"], 5.0), (["z_mean", "max"], 12.0)] {
        let catalog = json!({"chunk": 70});
        let of = |output: &str, way| {
            let dir = Dir::new();
            let output = if output.is_empty() {
                String::new()
            } else {
                dir.text(output)
            };
            let mut maker = raster(&output, &methods, 5.0);
            maker["window"] = window.into();
            let stages = json!([maker, cog(&dir.text("cog.tif"))]);
            made(&document(&tiles(), &catalog, &stages), &dir, way, &|| false).well()
        };
        let whole = of("a.tif", WAYS[0]);
        let expected = whole.image("a.tif");
        assert!(values(&expected) > 100);
        let bytes = &whole.files["cog.tif"];
        assert_same(&full(bytes), &expected, "a.tif");
        for output in ["a.tif", "*_a.tif", "a.vrt", ""] {
            for way in WAYS {
                let made = of(output, way);
                assert!(made.files["cog.tif"] == *bytes, "{output} {way:?}");
                // The files of the maker are there, and none that waited.
                let others = match output {
                    "" => 0..1,
                    "a.tif" => 1..2,
                    _ => 3..100,
                };
                assert!(others.contains(&(made.files.len() - 1)), "{output}");
            }
        }
    }
}

/// What a maker writes itself does not change when a `write_cog` takes its raster.
#[test]
fn the_files_of_the_maker_stay_as_they_are() {
    for name in ["a.tif", "*_a.tif", "a.vrt"] {
        let of = |with: bool| {
            let dir = Dir::new();
            let mut stages = vec![raster(&dir.text(name), &["max", "z_mean"], 5.0)];
            stages.extend(with.then(|| cog(&dir.text("cog.tif"))));
            let text = document(&tiles(), &json!({"chunk": 70}), &stages.into());
            made(&text, &dir, WAYS[1], &|| false).well()
        };
        let (mut with, without) = (of(true), of(false));
        assert!(with.files.remove("cog.tif").is_some());
        assert!(with.files == without.files, "{name}");
    }
}

/// A raster with overviews, whose store and whose overviews find no room in the memory.
#[test]
fn a_cog_of_several_levels_has_the_same_bytes_with_little_memory() {
    let of = |way, resampling: &str| {
        let dir = Dir::new();
        let mut stage = cog(&dir.text("cog.tif"));
        stage["resampling"] = resampling.into();
        let stages = json!([raster(&dir.text("a.tif"), &["max"], 0.1), stage]);
        let text = document(&tiles(), &json!({}), &stages);
        made(&text, &dir, way, &|| false).well()
    };
    let first = of(WAYS[0], "average");
    let bytes = &first.files["cog.tif"];
    assert_eq!(directories(bytes).len(), 3);
    assert_same(&full(bytes), &first.image("a.tif"), "a.tif");
    assert!(of(WAYS[1], "AVERAGE").files["cog.tif"] == *bytes);
    assert!(of(WAYS[1], "nearest").files["cog.tif"] != *bytes);
}

/// The raster stays in batches (EN-16), and asks for no buffer because of the COG.
#[test]
fn a_cog_does_not_have_the_chunks_loaded() {
    for output in ["a.tif", "*_a.tif", ""] {
        let stages = json!([raster(output, &["max"], 5.0), cog("cog.tif")]);
        let input = Input::new(&tiles(), &json!({}), &stages);
        let plan = input.plan();
        assert_eq!(plan.mode(), Mode::Streaming, "{output}");
        assert_eq!(plan.chunks().buffer().width(), 0.0);
        let run = RunKind {
            budget: 1 << 30,
            keep_going: false,
        };
        Outlook::new(&plan, run, 2).unwrap();
    }
}

/// Two on one raster, each with its element in the result.
#[test]
fn a_raster_can_have_several_cogs() {
    let dir = Dir::new();
    let stages = json!([
        raster("", &["max"], 5.0),
        cog(&dir.text("a.tif")),
        cog(&dir.text("b.TIFF"))
    ]);
    let text = document(&tiles(), &json!({}), &stages);
    let made = made(&text, &dir, WAYS[1], &|| false).well();
    assert!(made.files["a.tif"] == made.files["b.TIFF"]);
    let expected = json!([{"rasterize": []}, {"write_cog": [dir.text("a.tif")]},
        {"write_cog": [dir.text("b.TIFF")]}]);
    let found: Value = serde_json::from_str(&to_json(&made.ended.results)).unwrap();
    // A stage without a file has no element.
    assert_eq!(
        found.as_array().unwrap()[..],
        expected.as_array().unwrap()[1..]
    );
}

/// D377: a raster of a file, of which each chunk reads its window.
#[test]
fn a_cog_of_a_loaded_raster_has_its_cells() {
    let source = Dir::new();
    let load = json!({"algoname": "load_raster", "file": source.text("a.tif"), "band": 2,
        "uid": "r"});
    // The file of both tiles, and that of one, which ends within the run.
    for files in [tiles(), tiles()[1..].to_vec()] {
        let stages = json!([raster(&source.text("a.tif"), &["max", "z_mean"], 5.0)]);
        let first = made(
            &document(&files, &json!({}), &stages),
            &source,
            WAYS[0],
            &|| false,
        );
        let of_file = first.well().image("a.tif");
        let of = |catalog: Value, way| {
            let dir = Dir::new();
            let stages = json!([load, cog(&dir.text("cog.tif"))]);
            let text = document(&tiles(), &catalog, &stages);
            made(&text, &dir, way, &|| false).well().files["cog.tif"].clone()
        };
        let bytes = of(json!({}), WAYS[0]);
        let found = full(&bytes);
        assert_eq!(found.bands.len(), 1);
        for (at, value) in found.bands[0].1.iter().enumerate() {
            let [col, row] = [at as u64 % found.size[0], at as u64 / found.size[0]];
            let of = |place: u64, axis: usize, sign: f64| {
                let before = sign * (found.origin[axis] - of_file.origin[axis]) / 5.0;
                let place = place as i64 + before.round() as i64;
                (0..of_file.size[axis] as i64)
                    .contains(&place)
                    .then_some(place as usize)
            };
            let there = of(col, 0, 1.0).zip(of(row, 1, -1.0));
            let expected = there.map_or(-9999.0, |(col, row)| {
                of_file.bands[1].1[row * of_file.size[0] as usize + col]
            });
            assert_eq!(*value, expected, "{col} {row}");
        }
        assert!(values(&found) > 0);
        for way in WAYS {
            assert!(of(json!({"chunk": 40}), way) == bytes, "{way:?}");
        }
    }
}

/// D258: cells that lie between those of the run have no place in it.
#[test]
fn a_loaded_raster_beside_the_grid_is_refused() {
    let load = json!({"algoname": "load_raster",
        "file": data("raster/topo_10m_beside.tif"), "uid": "r"});
    let input = Input::new(
        &[data("heights/topography.laz")],
        &json!({}),
        &json!([load, cog("cog.tif")]),
    );
    let refused = input.try_plan().err().unwrap().to_string();
    assert!(refused.contains("write_cog"), "{refused}");
}

/// The raster is that of the points where its maker was, though a matrix moved them since.
#[test]
fn a_matrix_after_the_maker_changes_nothing() {
    let of = |moves: bool| {
        let dir = Dir::new();
        let mut stages = vec![raster("", &["max"], 5.0)];
        if moves {
            stages.push(json!({"algoname": "load_matrix", "uid": "m",
                "matrix": [1, 0, 0, 500, 0, 1, 0, 70, 0, 0, 1, 3, 0, 0, 0, 1]}));
            stages.push(json!({"algoname": "transform_with", "connect": "m"}));
        }
        stages.push(cog(&dir.text("cog.tif")));
        let text = document(&tiles(), &json!({}), &stages.into());
        made(&text, &dir, WAYS[1], &|| false).well().files["cog.tif"].clone()
    };
    assert!(of(true) == of(false));
}

/// What cannot be is refused before the run.
#[test]
fn what_cannot_be_written_is_refused_before_the_run() {
    let read = |stage: Value| {
        let stages = json!([raster("a.tif", &["max"], 5.0), stage]);
        let text = text(&tiles(), &json!({}), &stages);
        lasrust_engine::pipeline::read(&text)
            .err()
            .unwrap()
            .to_string()
    };
    for (key, value, why) in [
        ("output", "", "`output`, the file to write, is missing"),
        ("output", "*_a.tif", "no * and no tag"),
        ("output", "{XMIN}.tif", "no * and no tag"),
        ("output", "a.vrt", ".tif` or `.tiff"),
        ("output", "a", ".tif` or `.tiff"),
        ("resampling", "gauss", "`mode`, and is 'gauss'"),
        ("connect", "", "is missing"),
        ("connect", "x", "no stage has this `uid`"),
        ("connect", "stage-1", "no"),
    ] {
        let mut stage = cog("cog.tif");
        stage[key] = value.into();
        let refused = read(stage);
        assert!(refused.contains("write_cog"), "{refused}");
        assert!(refused.contains(why), "{refused}, not {why}");
    }
    let mut no_output = cog("");
    no_output.as_object_mut().unwrap().remove("output");
    assert!(read(no_output).contains("is missing"));
    // Known with the plan or the stages.
    let source = Dir::new();
    let loaded = source.text("w.tif");
    let stages = json!([raster(&loaded, &["max"], 5.0)]);
    made(
        &document(&tiles(), &json!({}), &stages),
        &source,
        WAYS[0],
        &|| false,
    )
    .well();
    let load = json!({"algoname": "load_raster", "file": loaded, "uid": "r"});
    for (name, maker) in [
        ("a.tif", raster(&source.text("a.tif"), &["max"], 5.0)),
        ("w.tif", load),
    ] {
        let stages = json!([maker, cog(&source.text(name))]);
        let input = Input::new(&tiles(), &json!({}), &stages);
        let refused = match input.try_plan() {
            Ok(plan) => Engine::new(&plan).err().unwrap().to_string(),
            Err(error) => error.to_string(),
        };
        assert!(refused.contains("write_cog"), "{refused}");
    }
    assert_eq!(source.names(), ["w.tif"]);
}

/// D381: as a merged raster.
#[test]
fn a_cog_ends_as_a_merged_raster() {
    let files = tiles();
    let stop = |west: f64, east: f64| {
        json!({"algoname": "stop_if", "condition": "outside_bbox", "xmin": west,
            "ymin": 2000, "xmax": east, "ymax": 2100})
    };
    // One chunk is stopped, then all.
    for (stage, is_written) in [(stop(1010.0, 1020.0), true), (stop(0.0, 1.0), false)] {
        let dir = Dir::new();
        std::fs::write(dir.0.join("cog.tif"), "old").unwrap();
        let stages = json!([
            stage,
            raster(&dir.text("a.tif"), &["max"], 5.0),
            cog(&dir.text("cog.tif"))
        ]);
        let text = document(&files, &json!({}), &stages);
        let made = made(&text, &dir, WAYS[1], &|| false).well();
        let StageResult::WriteCog(names) = results(&made)[0] else {
            panic!("no result");
        };
        assert_eq!(names.len(), usize::from(is_written));
        let bytes = &made.files["cog.tif"];
        if is_written {
            assert_same(&full(bytes), &made.image("a.tif"), "stopped");
        } else {
            assert_eq!(bytes, b"old");
        }
    }
    // No chunk at all.
    let dir = Dir::new();
    let document = json!({"pipeline": [
        {"algoname": "build_catalog", "files": files},
        {"algoname": "reader", "xcenter": [9e4], "ycenter": [9e4], "radius": [10.0]},
        raster(&dir.text("a.tif"), &["max"], 5.0), cog(&dir.text("cog.tif"))]});
    let made = made(&document.to_string(), &dir, WAYS[0], &|| false).well();
    let found = full(&made.files["cog.tif"]);
    assert_same(&found, &made.image("a.tif"), "no chunk");
    assert_eq!(values(&found), 0);
}

/// D319: chunks that fail leave no data, and when all do no file.
#[test]
fn chunks_that_fail_leave_no_data_in_a_cog() {
    // Of a `rasterize`, and of a raster file.
    for of_file in [false, true] {
        for fails in [1, 2] {
            let (dir, source) = (Dir::new(), Dir::new());
            let loaded = source.text("a.tif");
            let stages = json!([raster(&loaded, &["max"], 5.0)]);
            made(
                &document(&tiles(), &json!({}), &stages),
                &source,
                WAYS[0],
                &|| false,
            )
            .well();
            let whole = values(&image(&std::fs::read(&loaded).unwrap()));
            let files: Vec<_> = (0..2)
                .map(|i| {
                    let path = source.text(&format!("{i}.las"));
                    std::fs::copy(&tiles()[i], &path).unwrap();
                    path
                })
                .collect();
            let maker = if of_file {
                json!({"algoname": "load_raster", "file": loaded, "uid": "r"})
            } else {
                raster("", &["max"], 5.0)
            };
            // The points are read for the last stage, whatever the first is.
            let stages = json!([maker, {"algoname": "summarise"}, cog(&dir.text("cog.tif"))]);
            let input = Input::new(&files, &json!({}), &stages);
            let plan = input.plan();
            // Cut only now, so that the catalog takes them.
            for path in &files[2 - fails..] {
                let mut bytes = std::fs::read(path).unwrap();
                bytes.truncate(bytes.len() - 5);
                std::fs::write(path, bytes).unwrap();
            }
            let warnings = std::sync::Mutex::new(Vec::new());
            let tell = |message: lasrust_engine::engine::Message<'_>| {
                if let lasrust_engine::engine::Message::Warning(text) = message {
                    warnings.lock().unwrap().push(text.to_owned());
                }
            };
            let pool = super::made::pool(2);
            let none = super::made::no_files();
            let engine = Engine::new(&plan).unwrap();
            let ended = super::made::run(engine, &pool, &none, |settings| {
                settings.keep_going = true;
                settings.tell = &tell;
            });
            assert_eq!((ended.message, ended.failed.len()), (None, fails));
            let told = warnings.into_inner().unwrap();
            let told = told
                .iter()
                .filter(|w| w.contains("cog.tif was not written"));
            assert_eq!(told.count(), fails - 1);
            if fails == 2 {
                assert_eq!(dir.names(), [""; 0]);
                continue;
            }
            let found = values(&full(&std::fs::read(dir.0.join("cog.tif")).unwrap()));
            assert!(found > 0 && found < whole, "{found} of {whole}");
        }
    }
}

/// V421: what lies beside the older file goes with it.
#[test]
fn a_new_cog_takes_what_lay_beside_the_old_one_away() {
    let dir = Dir::new();
    for name in [
        "cog.tif",
        "cog.tif.ovr",
        "cog.tif.msk",
        "cog.tif.aux.xml",
        "b.tif.ovr",
    ] {
        std::fs::write(dir.0.join(name), "old").unwrap();
    }
    let stages = json!([raster("", &["max"], 5.0), cog(&dir.text("cog.tif"))]);
    let text = document(&tiles(), &json!({}), &stages);
    let made = made(&text, &dir, WAYS[0], &|| false).well();
    assert!(made.files.keys().eq(["b.tif.ovr", "cog.tif"]));
    full(&made.files["cog.tif"]);
}

/// A signal ends the run also while the file is written.
#[test]
fn an_interrupted_run_leaves_no_cog() {
    let of = |at: u32| {
        let dir = Dir::new();
        let stages = json!([
            steps(),
            raster("", &["max"], 0.05),
            cog(&dir.text("cog.tif"))
        ]);
        let text = document(&tiles(), &json!({}), &stages);
        stopped_at(at, &text, &dir, WAYS[0])
    };
    let (all, steps) = of(u32::MAX);
    assert_eq!(all.well().files.len(), 1);
    // The last are questions of the writer, one for each of the 32 tiles.
    assert!(steps > 32, "{steps}");
    for at in [0, steps / 2, steps - 30, steps - 10, steps - 1] {
        let (made, asked) = of(at);
        assert!(made.ended.message.is_some(), "{at} of {steps}");
        assert!(made.files.is_empty(), "{at} of {steps}");
        // Nothing went on after the signal.
        assert!(
            at < steps - 30 || asked == at + 1,
            "{at} of {steps}: {asked}"
        );
    }
}

/// The CRS is that where the raster was made, not one that a later stage gives, and that
/// of a raster file its own.
#[test]
fn a_cog_has_the_crs_of_its_raster() {
    let crs = |bytes: &[u8]| {
        let dir = Dir::new();
        let path = dir.0.join("cog.tif");
        std::fs::write(&path, bytes).unwrap();
        let file = GeoTiff::open(Arc::new(LocalFile::open(&path).unwrap())).unwrap();
        file.crs().and_then(|crs| crs.info().horizontal)
    };
    let set = |epsg: u32| json!({"algoname": "set_crs", "epsg": epsg});
    let dir = Dir::new();
    let stages = json!([
        set(26917),
        raster(&dir.text("a.tif"), &["max"], 5.0),
        set(32632),
        cog(&dir.text("cog.tif"))
    ]);
    let text = document(&tiles(), &json!({}), &stages);
    let made_first = made(&text, &dir, WAYS[0], &|| false).well();
    assert_eq!(crs(&made_first.files["cog.tif"]), Some(26917));
    let load = json!({"algoname": "load_raster", "file": dir.text("a.tif"), "uid": "r"});
    let out = Dir::new();
    let stages = json!([load, set(32632), cog(&out.text("cog.tif"))]);
    let text = document(&tiles(), &json!({}), &stages);
    let made = made(&text, &out, WAYS[0], &|| false).well();
    assert_eq!(crs(&made.files["cog.tif"]), Some(26917));
}

/// The stages of the table of 8.3 whose product is a raster, as the table names them.
fn that_make_rasters() -> Vec<String> {
    let text = std::fs::read_to_string(golden::path("docs/spec.md")).unwrap();
    let table = text.split("\n### 8.3 ").nth(1).unwrap();
    let table = table.split("\n### ").next().unwrap();
    let rows = table.lines().filter(|line| line.starts_with("| `"));
    let rows = rows.map(|line| line.trim_matches('|').split('|').map(str::trim).collect());
    let rows = rows.filter(|row: &Vec<&str>| row[3].starts_with("raster"));
    let names = rows.flat_map(|row| match row[0].contains(" with ") {
        true => vec![row[0].to_owned()],
        false => row[0].split(", ").map(ToOwned::to_owned).collect(),
    });
    names.map(|name| name.replace('`', "")).collect()
}

/// D377: of whatever stage makes a raster the COG is the file that it writes for the run,
/// whether it writes that, another or none, also where files do not touch (D356, D357).
/// A stage that is new in the table of 8.3 fails here until it has its case.
#[test]
fn every_stage_with_a_raster_has_a_cog() {
    let source = Dir::new();
    let mut r = Rng(7);
    let files = gaps::written(
        &source,
        &[
            gaps::tile(&mut r, [0.0, 0.0, 31.0, 40.0], 400),
            gaps::tile(&mut r, [38.5, 0.0, 70.0, 40.0], 400),
        ],
    );
    let loaded = source.text("loaded.tif");
    // Without a window it has no value between the files, where no chunk reads one of a file.
    let text = json!([raster(&loaded, &["z_mean", "max"], 2.0)]);
    let text = document(&files, &json!({}), &text);
    made(&text, &source, WAYS[0], &|| false).well();
    let first = json!({"algoname": "rasterize", "res": 2, "window": 6, "method": "z_mean",
        "uid": "first"});
    let tin = json!({"algoname": "triangulate", "uid": "tin", "max_edge": 0,
        "use_attribute": "Z"});
    let mut names = that_make_rasters();
    // The table names it with `connect` alone.
    names.push("rasterize".to_owned());
    let mut found = 0;
    for name in &names {
        let mut maker = match &name[..] {
            "rasterize" => json!({"res": 2, "window": 6, "method": ["z_mean", "count"]}),
            "spikefree" => json!({"res": 2}),
            "focal" => json!({"connect": "first", "size": 10, "fun": "mean"}),
            "pit_fill" => json!({"connect": "first"}),
            "load_raster" => json!({"file": loaded, "band": 2}),
            "rasterize with connect" => json!({"connect": "tin", "res": 2}),
            other => panic!("no case for `{other}`, whose raster a `write_cog` can take"),
        };
        found += 1;
        maker["algoname"] = name.replace(" with connect", "").into();
        maker["uid"] = "r".into();
        let is_file = name == "load_raster";
        for catalog in [json!({}), json!({"chunk": 25})] {
            let of = |output: &str, with: bool, way| {
                let dir = Dir::new();
                let mut maker = maker.clone();
                if !is_file && !output.is_empty() {
                    maker["output"] = dir.text(output).into();
                }
                let mut stages = vec![first.clone(), tin.clone(), maker];
                stages.extend(with.then(|| cog(&dir.text("cog.tif"))));
                let text = document(&files, &catalog, &stages.into());
                made(&text, &dir, way, &|| false).well()
            };
            let expected = match is_file {
                false => of("a.tif", false, WAYS[0]).image("a.tif"),
                true => {
                    let mut of_file = image(&std::fs::read(&loaded).unwrap());
                    of_file.bands = vec![(String::new(), of_file.bands[1].1.clone())];
                    of_file
                }
            };
            assert!(values(&expected) > 100, "{name}");
            let outputs = match is_file {
                true => &[""][..],
                false => &["a.tif", "*_a.tif", ""],
            };
            for output in outputs {
                for way in [WAYS[1], WAYS[2]] {
                    let what = format!("{name}, {catalog}, {output}, {way:?}");
                    let mut cog = full(&of(output, true, way).files["cog.tif"]);
                    if is_file {
                        cog.bands[0].0.clear();
                    }
                    assert_same(&cog, &expected, &what);
                }
            }
        }
    }
    assert!(found >= 6, "{names:?}");
}

/// A raster file lies where the points are at the stage: behind a matrix that is where it
/// moved them to, and no cell is lost.
#[test]
fn a_loaded_raster_behind_a_matrix_is_whole() {
    let moved = |stage: Value, dir: &Dir| {
        let turn = 0.6_f64;
        let (s, c) = (turn.sin(), turn.cos());
        // About a place among the points.
        let [x, y] = [1000.0, 2000.0];
        let matrix = [
            [c, -s, 0.0, x - c * x + s * y],
            [s, c, 0.0, y - s * x - c * y],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        let stages = json!([
            {"algoname": "load_matrix", "uid": "m", "matrix": matrix.as_flattened()},
            {"algoname": "transform_with", "connect": "m"},
            stage,
            cog(&dir.text("cog.tif"))
        ]);
        // A raster behind a matrix has one chunk.
        let text = document(&tiles()[..1], &json!({}), &stages);
        made(&text, dir, WAYS[1], &|| false).well()
    };
    let dir = Dir::new();
    let first = moved(raster(&dir.text("a.tif"), &["max"], 1.0), &dir);
    let expected = first.image("a.tif");
    assert!(values(&expected) > 100);
    let load = json!({"algoname": "load_raster", "file": dir.text("a.tif"), "uid": "r"});
    let out = Dir::new();
    let mut found = full(&moved(load, &out).files["cog.tif"]);
    found.bands[0].0.clone_from(&expected.bands[0].0);
    assert_same(&found, &expected, "behind a matrix");
}

/// IO-56: a CRS that no key holds lies beside a COG as beside another raster, and the
/// user is told of both before the run.
#[test]
fn a_crs_beside_a_cog_is_written_and_told() {
    let dir = Dir::new();
    std::fs::write(dir.0.join("cog.tif.aux.xml"), "old").unwrap();
    let stages = json!([
        odd_crs(),
        raster(&dir.text("a.tif"), &["max"], 5.0),
        cog(&dir.text("cog.tif"))
    ]);
    let text = document(&tiles(), &json!({}), &stages);
    let made = made(&text, &dir, WAYS[0], &|| false).well();
    let beside = &made.files["cog.tif.aux.xml"];
    assert!(beside.starts_with(b"<PAMDataset>") && *beside == made.files["a.tif.aux.xml"]);
    assert_eq!(made.files.len(), 4);
    for name in ["a.tif.aux.xml", "cog.tif.aux.xml"] {
        let told = made.warnings.iter();
        let told = told.filter(|w| w.contains(&format!("{name} beside it")));
        assert_eq!(told.count(), 1, "{:?}", made.warnings);
    }
}

/// V421: what cannot be taken away is told.
#[test]
fn what_stays_beside_a_new_cog_is_told() {
    let dir = Dir::new();
    std::fs::create_dir(dir.0.join("cog.tif.ovr")).unwrap();
    let stages = json!([raster("", &["max"], 5.0), cog(&dir.text("cog.tif"))]);
    let text = document(&tiles(), &json!({}), &stages);
    let made = made(&text, &dir, WAYS[0], &|| false).well();
    let told = made.warnings.iter().filter(|w| w.contains("cog.tif.ovr"));
    assert_eq!(told.count(), 1, "{:?}", made.warnings);
    full(&made.files["cog.tif"]);
}

/// The files that `write_cog` writes in runs, by the names that `cog.py` gives them:
/// rasters of points over one chunk and several, with overviews and without, of two bands
/// and with cells that hold nothing, one of a filter and one of a triangulation.
fn of_runs(way: Way) -> Vec<(String, Vec<u8>)> {
    let tin = json!({"algoname": "triangulate", "max_edge": 0, "use_attribute": "Z", "uid": "t"});
    let heights = json!({"algoname": "rasterize", "res": 0.2, "connect": "t", "uid": "r"});
    let of_points = |methods: &[&str], res, window| {
        let mut maker = raster("", methods, res);
        maker["window"] = json!(window);
        maker
    };
    let mean = json!({"algoname": "focal", "connect": "m", "size": 1.0, "uid": "r"});
    let mut before = of_points(&["max"], 0.2, 0.5);
    before["uid"] = json!("m");
    let cases = [
        (
            "bands",
            "bilinear",
            70,
            vec![of_points(&["max", "count"], 0.1, 0.25)],
        ),
        ("mode", "mode", 40, vec![of_points(&["count"], 0.2, 0.5)]),
        ("one", "cubic", 0, vec![of_points(&["z_mean"], 0.2, 3.0)]),
        ("small", "nearest", 70, vec![of_points(&["max"], 5.0, 12.0)]),
        ("focal", "average", 70, vec![before, mean]),
        ("tin", "bilinear", 70, vec![tin, heights]),
    ];
    let cases = cases
        .into_iter()
        .map(|(name, resampling, chunk, mut stages)| {
            let dir = Dir::new();
            let name = format!("run_{name}.{resampling}.tif");
            let mut last = cog(&dir.text(&name));
            last["resampling"] = json!(resampling);
            stages.push(last);
            let text = document(&tiles(), &json!({"chunk": chunk}), &json!(stages));
            let mut made = made(&text, &dir, way, &|| false).well();
            let bytes = made.files.remove(&name).unwrap();
            (name, bytes)
        });
    cases.collect()
}

#[test]
#[ignore = "writes into target/cog, for tools/reference/cog.py"]
fn write_the_cog_files_of_runs() {
    let dir = golden::path("target/cog");
    std::fs::create_dir_all(&dir).unwrap();
    for (name, bytes) in of_runs(WAYS[0]) {
        std::fs::write(dir.join(name), bytes).unwrap();
    }
}

/// The exit of phase 5: GDAL's script for Cloud Optimized GeoTIFF files, and GDAL itself,
/// found nothing to say of the files that `write_cog` writes in runs (IO-60). The files are
/// those that it saw, by their digests, however the run goes.
#[test]
fn gdal_validated_the_cog_files_of_runs() {
    let known = golden::json(&golden::path("tests/golden/cog/gdal.json"));
    let files = known["files"].as_object().unwrap();
    let count = files.keys().filter(|name| name.starts_with("run_")).count();
    for way in FAR {
        let made = of_runs(way);
        assert_eq!(made.len(), count);
        for (name, bytes) in made {
            let found = &files[&name];
            let digest = sha256::hex(&sha256::sha256(&bytes));
            assert_eq!(found["sha256"], digest, "{name} {way:?}");
            assert_eq!(found["messages"], json!([]), "{name}");
            assert_eq!(found["layout"], "COG", "{name}");
            let image = full(&bytes);
            assert_eq!(
                found["size"],
                json!([image.size[1], image.size[0]]),
                "{name}"
            );
            for (band, (title, cells)) in
                found["bands"].as_array().unwrap().iter().zip(&image.bands)
            {
                assert_eq!(band["name"], *title, "{name}");
                let cells: Vec<u8> = cells.iter().flat_map(|v| v.to_le_bytes()).collect();
                assert_eq!(
                    band["sha256"],
                    sha256::hex(&sha256::sha256(&cells)),
                    "{name}"
                );
            }
            let overviews = found["overviews"].as_array().unwrap();
            assert_eq!(
                overviews.is_empty(),
                name.starts_with("run_small"),
                "{name}"
            );
            for overview in overviews {
                for band in overview["bands"].as_array().unwrap() {
                    assert_eq!(band["unequal"], 0, "{name}");
                    assert!(band["valid"].as_u64().unwrap() > 0, "{name}");
                }
            }
        }
    }
}
